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
/// 音乐两条路：`music`（如 Lyria）走对话接口的流式回复，`audio` 走音频生成接口。
const MUSIC: &[&str] = &["music", "audio"];

/// 没指定模型时先挑这些（在真实网关上测过）；这把 Key 都没有时用这一类的第一个。
const PREFERRED_SPEECH: &[&str] = &["qwen/qwen-audio-3.0-tts-flash", "qwen/qwen-audio-3.0-tts-plus", "minimax/speech-2.8-turbo", "minimax/speech-2.8-hd"];
const PREFERRED_TRANSCRIPTION: &[&str] = &["qwen/qwen3-asr-1.7b", "qwen/qwen3-asr-0.6b", "openai/whisper-large-v3-turbo", "openai/whisper-large-v3"];
const PREFERRED_MUSIC: &[&str] = &["google/lyria-3-clip-preview", "google/lyria-3-pro-preview"];
/// 要逐字时间（字幕、按文字剪）时先挑这些：whisper 的 verbose_json 带逐字时间；qwen3-asr 只有一整段（排在后面兜底）。
const TIMED_TRANSCRIPTION: &[&str] = &["openai/whisper-large-v3-turbo", "openai/whisper-large-v3", "qwen/qwen3-asr-1.7b", "qwen/qwen3-asr-0.6b"];
/// 真的给逐字时间的（在真实网关上测过）。
const WORD_TIMED: &[&str] = &["openai/whisper-large-v3-turbo", "openai/whisper-large-v3"];
/// 长于这个秒数的配乐改用能做整首的型号（Lyria 3 Clip 固定约 30 秒，Pro 最长约 3 分钟，长度写在描述里引导）。
const CLIP_SECONDS: f64 = 32.0;
const LONG_MUSIC: &[&str] = &["google/lyria-3-pro-preview"];
const LONGEST_MUSIC: f64 = 180.0;

/// 通义 Qwen-Audio 3.0 配音的音色（官方基础音色表里挑出适合做视频的）：（短名，说明）。
/// 合成时用「型号名-短名」，flash 和 plus 同一个短名是同一个声音。第一个是默认的。
pub const QWEN_VOICES: &[(&str, &str)] = &[
    ("longlanqinluan", "知性女声，25 岁，沉稳清楚，适合讲解、知识分享"),
    ("longluliuche", "播报男声，34 岁，标准播报，适合产品介绍"),
    ("longhesongrui", "讲述男声，44 岁，沉浸叙事，适合宣传片、纪录片旁白"),
    ("longcanzhuyue", "亲切女声，26 岁，朴实真诚，适合 Vlog、日常分享"),
    ("longshuojizhu", "年轻男声，26 岁，清爽标准"),
    ("longliuxulan", "播报女声，25 岁，标准播报"),
    ("longchexini", "科普女声，23 岁，轻快，适合科普"),
    ("longyushuangmu", "带货女声，28 岁，直播口吻，适合电商"),
];

/// 这把 Key 没开通某一类时的说法（开头固定，`tools` 凭它给出 NOT_ENABLED）。
pub const NOT_ENABLED_HEAD: &str = "这把 PonteX Key 还没开通";

fn not_enabled(what: &str) -> String {
    format!("{NOT_ENABLED_HEAD}{what}。告诉用户：请企业的所有者或管理员在 PonteX 控制台「开发 → API 密钥」里编辑这把 Key，\
在「可用资源渠道」里勾上提供{what}的渠道（或者一个都不勾，表示不限制），保存后马上能用，不用重开 Agent；\
已经不限制还是没有，说明平台暂时没上架这一类。\
同时给出不用开通的做法（比如请用户提供现成的音频、字幕或有授权的音乐）。不要改用别的服务，也不要向用户要别的 Key。")
}

/// 出图最多陪 Agent 等这么久，再久就先回编号（各客户端的工具超时不一，Codex 默认 60 秒）。
const WAIT: Duration = Duration::from_secs(45);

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

pub async fn image(media: &Arc<Media>, args: Value, workdir: Option<&Path>) -> Outcome {
    let params = args.clone();
    let a: ImageArgs = parse(args)?;
    let dir = output_dir(media, a.output_dir.as_deref(), workdir)?;
    let (model, _) = pick(media, a.model, IMAGE, &[], "出图").await?;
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
    let (model, _) = pick(media, a.model, VIDEO, &[], "出视频").await?;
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
    launch(media, generation, Body::Json(Value::Object(body)), accepted, Duration::from_secs(30)).await
}

// ---------- 音频 ----------

#[derive(Deserialize)]
struct SpeechArgs {
    text: String,
    model: Option<String>,
    voice: Option<String>,
    speed: Option<f64>,
    format: Option<String>,
    output_dir: Option<String>,
    #[serde(default)]
    options: Map<String, Value>,
}

/// 音色：Qwen-Audio 的短名补成「型号名-短名」；没给时用这个型号的默认音色（有的型号必须写）。
pub fn voice_for(model: &str, chosen: Option<&str>) -> Option<String> {
    let short = model.rsplit('/').next().unwrap_or(model);
    let qwen = short.starts_with("qwen-audio-3.0-tts-");
    match chosen.map(str::trim).filter(|v| !v.is_empty()) {
        Some(voice) if qwen && QWEN_VOICES.iter().any(|(name, _)| *name == voice) => Some(format!("{short}-{voice}")),
        Some(voice) => Some(voice.to_string()),
        None if qwen => Some(format!("{short}-{}", QWEN_VOICES[0].0)),
        None if short.starts_with("speech-") => Some("Chinese (Mandarin)_Lyrical_Voice".into()),
        None => None,
    }
}

pub async fn speech(media: &Arc<Media>, args: Value, workdir: Option<&Path>) -> Outcome {
    let params = args.clone();
    let a: SpeechArgs = parse(args)?;
    if a.text.trim().is_empty() {
        return Err("text 是空的：传要读出来的文字。".into());
    }
    let dir = output_dir(media, a.output_dir.as_deref(), workdir)?;
    let (model, _) = pick(media, a.model, SPEECH, PREFERRED_SPEECH, "配音").await?;
    let mut body = a.options;
    body.insert("model".into(), json!(model));
    body.insert("input".into(), json!(a.text));
    // 我们不认识的型号：用目录给的默认音色（有的型号不写音色会被拒）。
    let voice = match voice_for(&model, a.voice.as_deref()) {
        None => media.gateway()?.default_voice(&model).await,
        known => known,
    };
    put(&mut body, "voice", voice);
    put(&mut body, "speed", a.speed);
    // 格式写明，否则有的型号出没有文件头的原始采样；型号不认 mp3 时 `jobs` 会去掉它再交一次。
    body.insert("response_format".into(), json!(a.format.unwrap_or_else(|| "mp3".into())));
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

pub async fn music(media: &Arc<Media>, args: Value, workdir: Option<&Path>) -> Outcome {
    let params = args.clone();
    let a: MusicArgs = parse(args)?;
    let dir = output_dir(media, a.output_dir.as_deref(), workdir)?;
    let long = a.duration.is_some_and(|d| d > CLIP_SECONDS) && a.model.is_none();
    let preferred: Vec<&str> = if long { LONG_MUSIC.iter().chain(PREFERRED_MUSIC).copied().collect() } else { PREFERRED_MUSIC.to_vec() };
    let (model, modality) = pick(media, a.model, MUSIC, &preferred, "音乐生成").await?;
    let mut body = a.options;
    body.insert("model".into(), json!(model));
    let mut note = None;
    let endpoint = if modality == "music" {
        // 这类模型只收一段对话、只能流式输出：长度、歌词和「纯音乐」都写进描述里。
        let mut content = String::new();
        if let Some(seconds) = a.duration.filter(|d| *d > CLIP_SECONDS) {
            if model.contains("clip") {
                note = Some("这把 Key 只有约 30 秒一首的音乐模型：要更长就截一段循环，或者生成几段接上。".to_string());
            } else {
                let seconds = seconds.min(LONGEST_MUSIC).round();
                if a.duration.is_some_and(|d| d > LONGEST_MUSIC) {
                    note = Some("一首最长约 3 分钟：更长的片子用两首接上，或者截一段循环。".to_string());
                }
                content.push_str(&format!("Make the track about {seconds} seconds long. "));
            }
        }
        content.push_str(&a.prompt);
        if let Some(lyrics) = &a.lyrics {
            content.push_str(&format!("\n\nLyrics:\n{lyrics}"));
        }
        if a.instrumental != Some(false) && a.lyrics.is_none() {
            content.push_str("\n\nInstrumental only, no vocals.");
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
    let mut generation = Generation::new(Kind::Music, endpoint, model, a.prompt, params, &dir);
    generation.note = note;
    launch(media, generation, Body::Json(Value::Object(body)), finished, Duration::from_secs(90)).await
}

#[derive(Deserialize)]
struct TranscribeArgs {
    file: Option<String>,
    #[serde(default)]
    files: Vec<String>,
    model: Option<String>,
    language: Option<String>,
    prompt: Option<String>,
    /// 要逐字时间（字幕、按文字剪）：先挑带时间的模型。
    timestamps: Option<bool>,
    output_dir: Option<String>,
}

/// 网关转写接口的上限（文档：整个请求体 26 MiB）。
const MAX_AUDIO: u64 = 25 * 1024 * 1024;
/// 一次最多交这么多段。
const MAX_FILES: usize = 200;

pub async fn transcribe(media: &Arc<Media>, args: Value, workdir: Option<&Path>) -> Outcome {
    let a: TranscribeArgs = parse(args)?;
    let mut files = a.files.clone();
    if let Some(file) = &a.file {
        files.insert(0, file.clone());
    }
    if files.is_empty() {
        return Err("要传 file（一个文件）或 files（多段）。".into());
    }
    if files.len() > MAX_FILES {
        return Err(format!("一次最多 {MAX_FILES} 段，分几次交。"));
    }
    let dir = output_dir(media, a.output_dir.as_deref(), workdir)?;
    // 先把每个文件都核对一遍，有一个不对就都不交（不会只扣了一半）。
    let mut found = Vec::new();
    for file in &files {
        let path = local_file(media, file)?;
        let size = std::fs::metadata(&path).map_err(|e| format!("读不了「{}」：{e}", path.display()))?.len();
        if size > MAX_AUDIO {
            return Err(format!("「{}」超过 25 MB：先切成几段再转写。", path.display()));
        }
        if audio_mime(&path).is_none() {
            return Err(format!("「{}」不是常见的音频文件：先转成 wav、mp3、m4a 或 flac。", path.display()));
        }
        found.push(path);
    }
    let timed = a.timestamps == Some(true) && a.model.is_none();
    let preferred = if timed { TIMED_TRANSCRIPTION } else { PREFERRED_TRANSCRIPTION };
    let (model, _) = pick(media, a.model, TRANSCRIPTION, preferred, "语音转写").await?;
    let untimed = (timed && !WORD_TIMED.contains(&model.as_str())).then(|| "这把 Key 没有带逐字时间的转写模型：这次只有文字，没有每个字的时间。".to_string());
    let mut ids = Vec::new();
    for path in found {
        let bytes = std::fs::read(&path).map_err(|e| format!("读不了「{}」：{e}", path.display()))?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "audio".into());
        let mut form = Form::new().text("model", &model).text("response_format", "verbose_json");
        for granularity in ["segment", "word"] {
            form = form.text("timestamp_granularities[]", granularity);
        }
        for (key, value) in [("language", &a.language), ("prompt", &a.prompt)] {
            if let Some(value) = value.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
                form = form.text(key, value);
            }
        }
        let form = form.file("file", &name, audio_mime(&path).unwrap_or("application/octet-stream"), &bytes);
        let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let params = json!({ "file": path.display().to_string(), "language": a.language, "prompt": a.prompt, "timestamps": a.timestamps });
        let mut generation = Generation::new(Kind::Transcript, "/v1/audio/transcriptions", model.clone(), stem, params, &dir);
        generation.note = untimed.clone();
        ids.push(jobs::start(media, generation, form.finish()));
    }
    if ids.len() == 1 && a.files.is_empty() {
        media.jobs.wait(&ids, finished, WAIT).await;
        return report(media, &ids[0]);
    }
    media.jobs.wait(&ids, finished, WAIT).await;
    let all: Vec<Generation> = ids.iter().filter_map(|id| media.jobs.get(id)).collect();
    let done = all.iter().filter(|g| g.status == Status::Done).count();
    let failed: Vec<String> = all.iter().filter(|g| g.status == Status::Failed).map(line).collect();
    let mut text = format!("{} 段里 {done} 段已转写完。", all.len());
    if done < all.len() - failed.len() {
        text.push_str("其余还在进行：用 pontex_get_generation 传这些编号、wait_seconds=45 取结果。");
    }
    if !failed.is_empty() {
        text.push_str(&format!("\n没成的：\n{}", failed.join("\n")));
    }
    Ok((text, json!({ "generations": all })))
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

/// 这一类能用的模型，默认的排第一。
fn ordered(list: &[(String, String)], kinds: &[&str], preferred: &[&str]) -> Vec<String> {
    let mut ids: Vec<String> = list.iter().filter(|(_, m)| kinds.contains(&m.as_str())).map(|(id, _)| id.clone()).collect();
    if let Some(first) = preferred.iter().find_map(|p| ids.iter().position(|id| id == p)) {
        let id = ids.remove(first);
        ids.insert(0, id);
    }
    ids
}

/// 这把 Key 的转写型号里有没有给逐字时间的。
fn groups_timed(list: &[(String, String)]) -> bool {
    list.iter().any(|(id, m)| TRANSCRIPTION.contains(&m.as_str()) && WORD_TIMED.contains(&id.as_str()))
}

/// 这把 Key 能做哪几类（给 One 的界面和技能用）：键和 `pontex_list_models` 返回的一致。
pub fn abilities(list: &[(String, String)]) -> Map<String, Value> {
    [("image", IMAGE), ("video", VIDEO), ("transcription", TRANSCRIPTION), ("speech", SPEECH), ("music", MUSIC)]
        .into_iter()
        .map(|(key, kinds)| (key.to_string(), json!(list.iter().any(|(_, m)| kinds.contains(&m.as_str())))))
        .collect()
}

pub async fn models(media: &Arc<Media>) -> Outcome {
    let list = media.gateway()?.models().await?;
    let groups = [
        ("图片", "image", ordered(&list, IMAGE, &[])),
        ("视频", "video", ordered(&list, VIDEO, &[])),
        ("语音转写", "transcription", ordered(&list, TRANSCRIPTION, PREFERRED_TRANSCRIPTION)),
        ("配音", "speech", ordered(&list, SPEECH, PREFERRED_SPEECH)),
        ("音乐", "music", ordered(&list, MUSIC, PREFERRED_MUSIC)),
    ];
    let mut text: Vec<String> = groups
        .iter()
        .map(|(label, _, ids)| format!("{label}：{}", if ids.is_empty() { "这把 Key 还没开通".into() } else { ids.join("、") }))
        .collect();
    text.push("（每类第一个是默认模型）".into());
    // 默认配音模型的音色：给用户挑声音时，从这里选两三个并排试听，不要把整张表念给用户。
    let speech = groups[3].2.first().cloned().unwrap_or_default();
    let voices: Vec<Value> = if speech.contains("qwen-audio-3.0-tts-") {
        QWEN_VOICES.iter().map(|(name, about)| json!({ "voice": name, "about": about })).collect()
    } else {
        Vec::new()
    };
    if !voices.is_empty() {
        let names = QWEN_VOICES.iter().map(|(name, about)| format!("{name}（{about}）"));
        text.push(format!("配音的音色（voice 传短名，第一个是默认）：{}", names.collect::<Vec<_>>().join("；")));
    }
    let mut data: Map<String, Value> = groups.into_iter().map(|(_, key, ids)| (key.to_string(), json!(ids))).collect();
    data.insert("voices".into(), Value::Array(voices));
    data.insert("abilities".into(), Value::Object(abilities(&list)));
    // 能不能拿到每个字的时间（字幕、按文字剪要）：有 whisper 这类型号才行。
    let timed = groups_timed(&list);
    data.insert("timed_transcription".into(), json!(timed));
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
                // 转写的文字、歌曲的歌词直接给 Agent；太长的只给开头，全文在文件里。
                let shown: String = text.chars().take(4000).collect();
                let more = if shown.chars().count() < text.chars().count() { "……（全文见文件）" } else { "" };
                out.push_str(&format!("\n内容：{shown}{more}"));
            }
            if let Some(note) = &g.note {
                out.push_str(&format!("\n注意：{note}"));
            }
            if let Some(cost) = g.cost {
                out.push_str(&format!("\n这次扣了 ◆{}（和控制台的数一样）。", money(cost)));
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

/// 金额照控制台的写法：4 位小数；不足 ◆0.0001 的小额多显示几位，不显示成 0。
pub(super) fn money(amount: f64) -> String {
    if amount > 0.0 && amount < 0.0001 {
        let text = format!("{amount:.8}");
        text.trim_end_matches('0').to_string()
    } else {
        format!("{amount:.4}")
    }
}

// ---------- 参数 ----------

fn put<T: serde::Serialize>(body: &mut Map<String, Value>, key: &str, value: Option<T>) {
    if let Some(value) = value {
        body.insert(key.into(), json!(value));
    }
}

/// 选模型：给了就用给的（按目录认出它的类型）；没给按 `preferred` 的顺序挑，都没有用这一类的第一个。
/// 这一类一个都没有：这把 Key 没开通（`what` 是给用户的叫法）。目录每次现查，刚开通就能用。返回（模型名，类型）。
async fn pick(media: &Media, chosen: Option<String>, kinds: &[&str], preferred: &[&str], what: &str) -> Result<(String, String), String> {
    let list = media.gateway()?.models().await?;
    let usable: Vec<&(String, String)> = list.iter().filter(|(_, m)| kinds.contains(&m.as_str())).collect();
    match chosen.map(|m| m.trim().to_string()).filter(|m| !m.is_empty()) {
        // 目录里查不到（可能写的是别名）：照传，由网关认；类型按这一类的第一种算。
        Some(model) => Ok(usable.iter().find(|(id, _)| *id == model).map(|m| (*m).clone()).unwrap_or_else(|| (model, kinds[0].to_string()))),
        None => preferred
            .iter()
            .find_map(|p| usable.iter().find(|(id, _)| id == p))
            .or_else(|| usable.first())
            .map(|m| (*m).clone())
            .ok_or_else(|| not_enabled(what)),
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

/// 转写能交的音频类型（网关文档：wav、flac、mp3、mp4/m4a、ogg、webm 能按文件头算时长）。
fn audio_mime(path: &Path) -> Option<&'static str> {
    Some(match extension(path).as_str() {
        "mp3" | "mpga" | "mpeg" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" | "mp4" | "aac" => "audio/mp4",
        "flac" => "audio/flac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "webm" => "audio/webm",
        _ => return None,
    })
}

fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items.iter().map(|(id, m)| (id.to_string(), m.to_string())).collect()
    }

    #[test]
    fn abilities_follow_what_the_key_can_use() {
        let only_media = catalog(&[("img", "image"), ("vid", "video"), ("t", "text")]);
        let got = abilities(&only_media);
        assert_eq!(got["image"], true);
        assert_eq!(got["transcription"], false);
        assert_eq!(got["speech"], false);
        assert_eq!(got["music"], false);
        // 音乐两种类型都算。
        assert_eq!(abilities(&catalog(&[("sfx", "audio")]))["music"], true);
        assert!(not_enabled("配音").starts_with(NOT_ENABLED_HEAD));
    }

    #[test]
    fn small_amounts_are_not_shown_as_zero() {
        assert_eq!(money(0.35), "0.3500");
        assert_eq!(money(0.0000123), "0.0000123");
        assert_eq!(money(0.0), "0.0000");
    }

    #[test]
    fn word_timings_only_when_whisper_is_on_the_key() {
        assert!(!groups_timed(&catalog(&[("qwen/qwen3-asr-1.7b", "audio_transcription")])));
        assert!(groups_timed(&catalog(&[("qwen/qwen3-asr-1.7b", "audio_transcription"), ("openai/whisper-large-v3-turbo", "audio_transcription")])));
        // 同名但不是转写类型的不算。
        assert!(!groups_timed(&catalog(&[("openai/whisper-large-v3", "text")])));
    }

    #[test]
    fn tested_models_come_first() {
        let list = catalog(&[("a/asr", "audio_transcription"), ("qwen/qwen3-asr-1.7b", "audio_transcription")]);
        assert_eq!(ordered(&list, TRANSCRIPTION, PREFERRED_TRANSCRIPTION), ["qwen/qwen3-asr-1.7b", "a/asr"]);
        assert_eq!(ordered(&list, SPEECH, PREFERRED_SPEECH), Vec::<String>::new());
    }

    #[test]
    fn voices_are_filled_in_for_models_that_need_them() {
        let flash = "qwen/qwen-audio-3.0-tts-flash";
        assert_eq!(voice_for(flash, None).unwrap(), "qwen-audio-3.0-tts-flash-longlanqinluan");
        assert_eq!(voice_for(flash, Some("longluliuche")).unwrap(), "qwen-audio-3.0-tts-flash-longluliuche");
        assert_eq!(voice_for("qwen/qwen-audio-3.0-tts-plus", Some("longluliuche")).unwrap(), "qwen-audio-3.0-tts-plus-longluliuche");
        // 完整的音色号、别的型号的音色照传。
        assert_eq!(voice_for(flash, Some("longanhuan_v3.6")).unwrap(), "longanhuan_v3.6");
        assert!(voice_for("minimax/speech-2.8-turbo", None).is_some());
        assert_eq!(voice_for("other/tts", None), None);
    }
}
