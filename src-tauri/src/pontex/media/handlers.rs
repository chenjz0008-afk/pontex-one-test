//! 每个工具做什么：把 Agent 给的参数整理成网关的请求，交给 `jobs` 执行，再把结果说成一句事实。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::jobs::{self, Generation, Kind, Status};
use super::super::{places, upstream};
use super::Media;

type Outcome = Result<(String, Value), String>;

/// 每一类工具能用的模型类型（网关 `/v1/models` 的 `modality`），第一个模型就是默认的。
const IMAGE: &[&str] = &["image"];
const VIDEO: &[&str] = &["video"];

/// 出图最多陪 Agent 等这么久，再久就先回编号（各客户端的工具超时不一，Codex 默认 60 秒）。
const WAIT: Duration = Duration::from_secs(45);

fn parse<T: DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|e| format!("参数不对：{e}"))
}

/// 开始一次生成，陪 Agent 等到 `ready` 或超时，再报告现在的样子。
async fn launch(media: &Arc<Media>, generation: Generation, body: Value, ready: fn(&Generation) -> bool, wait: Duration) -> Outcome {
    let id = jobs::start(media, generation, body);
    media.jobs.wait(std::slice::from_ref(&id), ready, wait).await;
    report(media, &id)
}

fn finished(g: &Generation) -> bool {
    g.status != Status::Running
}

// ---------- 图片、视频 ----------

#[derive(Deserialize)]
struct ImageArgs {
    prompt: String,
    model: Option<String>,
    n: Option<u32>,
    size: Option<String>,
    quality: Option<String>,
    #[serde(default)]
    reference_images: Vec<String>,
    output_dir: Option<String>,
    #[serde(default)]
    options: Map<String, Value>,
}

pub async fn image(media: &Arc<Media>, args: Value, workdir: Option<&Path>) -> Outcome {
    let params = args.clone();
    let a: ImageArgs = parse(args)?;
    let dir = output_dir(media, a.output_dir.as_deref(), workdir)?;
    let (model, _) = pick(media, a.model, IMAGE).await?;
    let mut body = a.options;
    body.insert("model".into(), json!(model));
    body.insert("prompt".into(), json!(a.prompt));
    body.insert("n".into(), json!(a.n.unwrap_or(1)));
    put(&mut body, "size", a.size);
    put(&mut body, "quality", a.quality);
    // 带参考图走改图接口：网关在那里统一收 `images`。
    let endpoint = if a.reference_images.is_empty() {
        "/v1/images/generations"
    } else {
        let images = a.reference_images.iter().map(|v| Ok(json!({ "image_url": image_input(media, v)? }))).collect::<Result<Vec<_>, String>>()?;
        body.insert("images".into(), Value::Array(images));
        "/v1/images/edits"
    };
    let generation = Generation::new(Kind::Image, endpoint, model, a.prompt, params, &dir);
    launch(media, generation, Value::Object(body), finished, WAIT).await
}

#[derive(Deserialize)]
struct VideoArgs {
    prompt: String,
    model: Option<String>,
    duration: Option<f64>,
    resolution: Option<String>,
    aspect_ratio: Option<String>,
    /// 要不要声音。不传就带（见 `jobs::video_audio`）；有的 Agent 照网关的名字写成 generate_audio，也收。
    #[serde(alias = "generate_audio")]
    audio: Option<bool>,
    first_frame: Option<String>,
    output_dir: Option<String>,
    #[serde(default)]
    options: Map<String, Value>,
}

pub async fn video(media: &Arc<Media>, args: Value, workdir: Option<&Path>) -> Outcome {
    let params = args.clone();
    let a: VideoArgs = parse(args)?;
    let dir = output_dir(media, a.output_dir.as_deref(), workdir)?;
    let (model, _) = pick(media, a.model, VIDEO).await?;
    let mut body = a.options;
    body.insert("model".into(), json!(model));
    body.insert("prompt".into(), json!(a.prompt));
    // 网关要求时长和分辨率都写明（按它们计价），不替我们套默认值。
    body.insert("duration".into(), json!(a.duration.unwrap_or(5.0)));
    body.insert("resolution".into(), json!(a.resolution.unwrap_or_else(|| "720p".into())));
    put(&mut body, "aspect_ratio", a.aspect_ratio);
    // 声音一律写明：网关不写就按无声做（也按无声收费），那样能出声的模型也只出无声片。
    let audio = jobs::video_audio(a.audio, &mut body);
    body.insert("generate_audio".into(), json!(audio.on));
    if let Some(frame) = a.first_frame {
        let url = image_input(media, &frame)?;
        body.insert(
            "frame_images".into(),
            json!([{ "type": "image_url", "image_url": { "url": url }, "frame_type": "first_frame" }]),
        );
    }
    let mut generation = Generation::new(Kind::Video, "/v1/videos", model, a.prompt, params, &dir);
    generation.audio = Some(audio);
    // 等到网关接下任务（几秒）就回，不等成片。
    let accepted: fn(&Generation) -> bool = |g| g.job.is_some() || g.status != Status::Running;
    launch(media, generation, Value::Object(body), accepted, Duration::from_secs(30)).await
}

// ---------- 查询 ----------

#[derive(Deserialize)]
struct GetArgs {
    #[serde(default)]
    ids: Vec<String>,
    wait_seconds: Option<u64>,
}

pub async fn get(media: &Arc<Media>, args: Value) -> Outcome {
    // 有的 Agent 只传一个编号字符串：也收。
    let args = match args.get("ids") {
        Some(Value::String(one)) => json!({ "ids": [one], "wait_seconds": args.get("wait_seconds") }),
        _ => args,
    };
    let a: GetArgs = parse(args)?;
    if a.ids.is_empty() {
        let recent = media.jobs.recent(10);
        if recent.is_empty() {
            return Ok(("还没有生成过东西。".into(), json!({ "generations": [] })));
        }
        let text = recent.iter().map(line).collect::<Vec<_>>().join("\n");
        return Ok((format!("最近的生成（新的在前）：\n{text}"), json!({ "generations": recent })));
    }
    let wait = Duration::from_secs(a.wait_seconds.unwrap_or(0).min(45));
    media.jobs.wait(&a.ids, finished, wait).await;
    let mut found = Vec::new();
    let mut lines = Vec::new();
    for id in &a.ids {
        match media.jobs.get(id) {
            Some(g) => {
                lines.push(line(&g));
                found.push(g);
            }
            None => lines.push(format!("{id}：没有这个编号。不传 ids 可以列出最近的生成。")),
        }
    }
    Ok((lines.join("\n"), json!({ "generations": found })))
}

pub async fn models(media: &Arc<Media>) -> Outcome {
    let list = media.gateway()?.models().await?;
    let of = |kinds: &[&str]| list.iter().filter(|(_, m)| kinds.contains(&m.as_str())).map(|(id, _)| id.clone()).collect::<Vec<_>>();
    let groups = [
        ("图片", "image", of(IMAGE)),
        ("视频", "video", of(VIDEO)),
    ];
    let mut text: Vec<String> = groups
        .iter()
        .map(|(label, _, ids)| format!("{label}：{}", if ids.is_empty() { "无".into() } else { ids.join("、") }))
        .collect();
    text.push("（每类第一个是默认模型）".into());
    let data: Map<String, Value> = groups.into_iter().map(|(_, key, ids)| (key.to_string(), json!(ids))).collect();
    Ok((text.join("\n"), Value::Object(data)))
}

// ---------- 结果 ----------

fn report(media: &Media, id: &str) -> Outcome {
    let g = media.jobs.get(id).ok_or("记录不见了")?;
    match g.status {
        Status::Failed => Err(g.error.clone().unwrap_or_default()),
        _ => Ok((line(&g), json!(g))),
    }
}

/// 一次生成的一句话：给 Agent 看的事实，不是给用户的台词。
fn line(g: &Generation) -> String {
    let what = g.kind.label();
    match g.status {
        Status::Done => {
            let mut out = format!("{} {what}已完成，保存在：\n{}", g.id, g.files.join("\n"));
            if let Some(note) = &g.note {
                out.push_str(&format!("\n注意：{note}"));
            }
            out
        }
        Status::Failed => format!("{} {what}没有成功：{}", g.id, g.error.as_deref().unwrap_or_default()),
        Status::Running if g.kind == Kind::Video => {
            let sound = if g.audio.is_some_and(|a| a.on) { "带声音" } else { "无声" };
            let note = g.note.as_deref().map(|n| format!("（{n}）")).unwrap_or_default();
            format!("{} 视频正在生成（{}，{sound}），通常 1 到 5 分钟，完成后自动保存到 {}。{note}", g.id, g.model, g.output_dir)
        }
        Status::Running => format!("{} {what}还在进行（{}），完成后自动保存到 {}。", g.id, g.model, g.output_dir),
    }
}

// ---------- 参数 ----------

fn put<T: serde::Serialize>(body: &mut Map<String, Value>, key: &str, value: Option<T>) {
    if let Some(value) = value {
        body.insert(key.into(), json!(value));
    }
}

/// 选模型：给了就用给的（按目录认出它的类型），没给用这一类的第一个。返回（模型名，类型）。
async fn pick(media: &Media, chosen: Option<String>, kinds: &[&str]) -> Result<(String, String), String> {
    let list = media.gateway()?.models().await?;
    let usable = |(_, modality): &&(String, String)| kinds.contains(&modality.as_str());
    match chosen.map(|m| m.trim().to_string()).filter(|m| !m.is_empty()) {
        // 目录里查不到（可能写的是别名）：照传，由网关认；类型按这一类的第一种算。
        Some(model) => Ok(list
            .iter()
            .filter(usable)
            .find(|(id, _)| *id == model)
            .cloned()
            .unwrap_or_else(|| (model, kinds[0].to_string()))),
        None => list.iter().find(usable).cloned().ok_or_else(|| "当前账号没有这一类可用的模型。".to_string()),
    }
}

/// Agent 传了就用它传的；没传按 [`places::output_dir`]：存进 Agent 所在的项目，不在项目里就按日期放。
fn output_dir(media: &Media, chosen: Option<&str>, workdir: Option<&Path>) -> Result<PathBuf, String> {
    match chosen.map(str::trim).filter(|s| !s.is_empty()) {
        Some(dir) if Path::new(dir).is_absolute() => Ok(PathBuf::from(dir)),
        Some(dir) => Err(format!("output_dir 要传绝对路径，「{dir}」不是。")),
        None => {
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            Ok(places::output_dir(media.core.prefs().folders_dir.as_deref(), workdir, &today))
        }
    }
}

/// 参考图 / 首帧：链接原样交给网关；本地图片和之前的生成结果读出来内联。
fn image_input(media: &Media, value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.starts_with("https://") || value.starts_with("http://") || value.starts_with("data:image/") {
        return Ok(value.to_string());
    }
    let path = local_file(media, value)?;
    let mime = match extension(&path).as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return Err(format!("「{}」不是 png、jpg、webp 或 gif 图片。", path.display())),
    };
    let bytes = std::fs::read(&path).map_err(|e| format!("读不了「{}」：{e}", path.display()))?;
    Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// 本地图片：之前生成结果的编号、绝对路径；只给了文件名时，在下载、桌面、图片这几个常见位置找。
fn local_file(media: &Media, value: &str) -> Result<PathBuf, String> {
    let value = value.trim();
    if let Some(g) = media.jobs.get(value) {
        return g.files.first().map(PathBuf::from).ok_or_else(|| format!("{value} 还没有成品，等它完成后再用。"));
    }
    let path = PathBuf::from(value);
    let found = if path.is_absolute() {
        path.is_file().then_some(path)
    } else {
        let home = upstream::home();
        ["Downloads", "Desktop", "Pictures"]
            .iter()
            .map(|dir| home.join(dir).join(&path))
            .find(|candidate| candidate.is_file())
    };
    found.ok_or_else(|| format!("找不到「{value}」：请传文件的绝对路径。"))
}

fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}
