//! 每个工具做什么：把 Agent 给的参数整理成网关的请求，交给 `jobs` 执行，再把结果说成一句事实。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::gateway::{Body, Form};
use super::jobs::{self, Generation, Kind, Status};
use super::super::{places, upstream};
use super::Media;

type Outcome = Result<(String, Value), String>;

/// 每一类工具能用的模型类型（网关 `/v1/models` 的 `modality`），第一个模型就是默认的。
const IMAGE: &[&str] = &["image"];
const VIDEO: &[&str] = &["video"];
const SPEECH: &[&str] = &["audio_speech"];
const TRANSCRIPTION: &[&str] = &["audio_transcription"];
/// 音乐两条路：`music`（如 Lyria）走对话接口的流式回复，`audio` 走音频生成接口（音乐、音效）。
const MUSIC: &[&str] = &["music", "audio"];

/// 同步生成最多陪 Agent 等这么久，再久就先回编号（各客户端的工具超时不一，Codex 默认 60 秒）。
const WAIT: Duration = Duration::from_secs(45);
/// 网关转写接口的上限。
const MAX_AUDIO: u64 = 26 * 1024 * 1024;

fn parse<T: DeserializeOwned>(args: Value) -> Result<T, String> {
    serde_json::from_value(args).map_err(|e| format!("参数不对：{e}"))
}

/// 开始一次生成，陪 Agent 等到 `ready` 或超时，再报告现在的样子。
async fn launch(media: &Arc<Media>, generation: Generation, body: Body, ready: fn(&Generation) -> bool, wait: Duration) -> Outcome {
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

pub async fn image(media: &Arc<Media>, args: Value) -> Outcome {
    let params = args.clone();
    let a: ImageArgs = parse(args)?;
    let dir = output_dir(media, a.output_dir.as_deref())?;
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
    launch(media, generation, Body::Json(Value::Object(body)), finished, WAIT).await
}

#[derive(Deserialize)]
struct VideoArgs {
    prompt: String,
    model: Option<String>,
    duration: Option<f64>,
    resolution: Option<String>,
    aspect_ratio: Option<String>,
    audio: Option<bool>,
    first_frame: Option<String>,
    output_dir: Option<String>,
    #[serde(default)]
    options: Map<String, Value>,
}

pub async fn video(media: &Arc<Media>, args: Value) -> Outcome {
    let params = args.clone();
    let a: VideoArgs = parse(args)?;
    let dir = output_dir(media, a.output_dir.as_deref())?;
    let (model, _) = pick(media, a.model, VIDEO).await?;
    let mut body = a.options;
    body.insert("model".into(), json!(model));
    body.insert("prompt".into(), json!(a.prompt));
    // 网关要求时长和分辨率都写明（按它们计价），不替我们套默认值。
    body.insert("duration".into(), json!(a.duration.unwrap_or(5.0)));
    body.insert("resolution".into(), json!(a.resolution.unwrap_or_else(|| "720p".into())));
    put(&mut body, "aspect_ratio", a.aspect_ratio);
    put(&mut body, "generate_audio", a.audio);
    if let Some(frame) = a.first_frame {
        let url = image_input(media, &frame)?;
        body.insert(
            "frame_images".into(),
            json!([{ "type": "image_url", "image_url": { "url": url }, "frame_type": "first_frame" }]),
        );
    }
    let generation = Generation::new(Kind::Video, "/v1/videos", model, a.prompt, params, &dir);
    // 等到网关接下任务（几秒）就回，不等成片。
    let accepted: fn(&Generation) -> bool = |g| g.job.is_some() || g.status != Status::Running;
    launch(media, generation, Body::Json(Value::Object(body)), accepted, Duration::from_secs(30)).await
}

// ---------- 音频 ----------

#[derive(Deserialize)]
struct SpeechArgs {
    text: String,
    model: Option<String>,
    voice: Option<String>,
    format: Option<String>,
    speed: Option<f64>,
    output_dir: Option<String>,
    #[serde(default)]
    options: Map<String, Value>,
}

pub async fn speech(media: &Arc<Media>, args: Value) -> Outcome {
    let params = args.clone();
    let a: SpeechArgs = parse(args)?;
    let dir = output_dir(media, a.output_dir.as_deref())?;
    let (model, _) = pick(media, a.model, SPEECH).await?;
    let mut body = a.options;
    body.insert("model".into(), json!(model));
    body.insert("input".into(), json!(a.text));
    put(&mut body, "voice", a.voice);
    put(&mut body, "response_format", a.format);
    put(&mut body, "speed", a.speed);
    let generation = Generation::new(Kind::Speech, "/v1/audio/speech", model, a.text, params, &dir);
    launch(media, generation, Body::Json(Value::Object(body)), finished, WAIT).await
}

#[derive(Deserialize)]
struct MusicArgs {
    prompt: String,
    model: Option<String>,
    lyrics: Option<String>,
    instrumental: Option<bool>,
    duration: Option<f64>,
    output_dir: Option<String>,
    #[serde(default)]
    options: Map<String, Value>,
}

pub async fn music(media: &Arc<Media>, args: Value) -> Outcome {
    let params = args.clone();
    let a: MusicArgs = parse(args)?;
    let dir = output_dir(media, a.output_dir.as_deref())?;
    let (model, modality) = pick(media, a.model, MUSIC).await?;
    let mut body = a.options;
    body.insert("model".into(), json!(model));
    let endpoint = if modality == "music" {
        // 这类模型只有一段对话输入，也只能流式输出：歌词和「纯音乐」写进描述里。
        let mut content = a.prompt.clone();
        if let Some(lyrics) = &a.lyrics {
            content.push_str(&format!("\n\n歌词：\n{lyrics}"));
        }
        if a.instrumental == Some(true) {
            content.push_str("\n\n纯音乐，不要人声。");
        }
        body.insert("messages".into(), json!([{ "role": "user", "content": content }]));
        body.insert("stream".into(), json!(true));
        "/v1/chat/completions"
    } else {
        body.insert("prompt".into(), json!(a.prompt));
        put(&mut body, "lyrics", a.lyrics);
        put(&mut body, "instrumental", a.instrumental);
        put(&mut body, "duration", a.duration);
        body.insert("response_format".into(), json!("b64_json"));
        "/v1/audio/generations"
    };
    let generation = Generation::new(Kind::Music, endpoint, model, a.prompt, params, &dir);
    launch(media, generation, Body::Json(Value::Object(body)), finished, WAIT).await
}

#[derive(Deserialize)]
struct TranscribeArgs {
    file: String,
    model: Option<String>,
    language: Option<String>,
    format: Option<String>,
    prompt: Option<String>,
    output_dir: Option<String>,
    #[serde(default)]
    options: Map<String, Value>,
}

pub async fn transcribe(media: &Arc<Media>, args: Value) -> Outcome {
    let params = args.clone();
    let a: TranscribeArgs = parse(args)?;
    let dir = output_dir(media, a.output_dir.as_deref())?;
    let path = local_file(media, &a.file)?;
    let size = std::fs::metadata(&path).map_err(|e| format!("读不了「{}」：{e}", path.display()))?.len();
    if size > MAX_AUDIO {
        return Err(format!("「{}」超过 26 MB，先切成几段再分别转写。", path.display()));
    }
    let (model, _) = pick(media, a.model, TRANSCRIPTION).await?;
    let bytes = std::fs::read(&path).map_err(|e| format!("读不了「{}」：{e}", path.display()))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "audio".into());
    let mut form = Form::new().text("model", &model).file("file", &name, audio_mime(&path), &bytes);
    for (key, value) in [("language", a.language), ("prompt", a.prompt), ("response_format", a.format)] {
        if let Some(value) = value {
            form = form.text(key, &value);
        }
    }
    for (key, value) in &a.options {
        form = form.text(key, &value.as_str().map(str::to_string).unwrap_or_else(|| value.to_string()));
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let generation = Generation::new(Kind::Transcript, "/v1/audio/transcriptions", model, stem, params, &dir);
    launch(media, generation, form.finish(), finished, WAIT).await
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
    let gw = media.gateway()?;
    let list = gw.models().await?;
    // 音色列表拿不到不影响别的。
    let voices: Vec<Value> = gw
        .voices()
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|(_, _, status)| status == "ready")
        .map(|(id, name, _)| json!({ "id": id, "name": name }))
        .collect();
    let of = |kinds: &[&str]| list.iter().filter(|(_, m)| kinds.contains(&m.as_str())).map(|(id, _)| id.clone()).collect::<Vec<_>>();
    let groups = [
        ("图片", "image", of(IMAGE)),
        ("视频", "video", of(VIDEO)),
        ("配音", "speech", of(SPEECH)),
        ("音乐和音效", "music", of(MUSIC)),
        ("语音转文字", "transcription", of(TRANSCRIPTION)),
    ];
    let mut text: Vec<String> = groups
        .iter()
        .map(|(label, _, ids)| format!("{label}：{}", if ids.is_empty() { "无".into() } else { ids.join("、") }))
        .collect();
    text.push("（每类第一个是默认模型）".into());
    if !voices.is_empty() {
        let names = voices.iter().map(|v| format!("{}（{}）", v["id"].as_str().unwrap_or_default(), v["name"].as_str().unwrap_or_default()));
        text.push(format!("企业的自定义音色，配音时传 voice：{}", names.collect::<Vec<_>>().join("、")));
    }
    let mut data: Map<String, Value> = groups.into_iter().map(|(_, key, ids)| (key.to_string(), json!(ids))).collect();
    data.insert("voices".into(), Value::Array(voices));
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
            if let Some(text) = &g.text {
                // 转写的文字直接给 Agent；太长的只给开头，全文在文件里。
                let shown: String = text.chars().take(20_000).collect();
                let more = if shown.len() < text.len() { "\n……（全文见文件）" } else { "" };
                out.push_str(&format!("\n内容：\n{shown}{more}"));
            }
            out
        }
        Status::Failed => format!("{} {what}没有成功：{}", g.id, g.error.as_deref().unwrap_or_default()),
        Status::Running if g.kind == Kind::Video => {
            format!("{} 视频正在生成（{}），通常 1 到 5 分钟，完成后自动保存到 {}。", g.id, g.model, g.output_dir)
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

fn output_dir(media: &Media, chosen: Option<&str>) -> Result<PathBuf, String> {
    match chosen.map(str::trim).filter(|s| !s.is_empty()) {
        Some(dir) if Path::new(dir).is_absolute() => Ok(PathBuf::from(dir)),
        Some(dir) => Err(format!("output_dir 要传绝对路径，「{dir}」不是。")),
        None => Ok(places::default_dir(media.core.prefs().folders_dir.as_deref()).join("pontex-output")),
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

/// 本地文件：之前生成结果的编号、绝对路径；只给了文件名时，在下载、桌面、图片、音乐、影片这几个常见位置找。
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
        ["Downloads", "Desktop", "Pictures", "Music", "Movies", "Videos"]
            .iter()
            .map(|dir| home.join(dir).join(&path))
            .find(|candidate| candidate.is_file())
    };
    found.ok_or_else(|| format!("找不到「{value}」：请传文件的绝对路径。"))
}

fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

fn audio_mime(path: &Path) -> &'static str {
    match extension(path).as_str() {
        "mp3" | "mpga" | "mpeg" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" | "mp4" | "aac" => "audio/mp4",
        "flac" => "audio/flac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "webm" => "audio/webm",
        "mov" => "video/quicktime",
        _ => "application/octet-stream",
    }
}
