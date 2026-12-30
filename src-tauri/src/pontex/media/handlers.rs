//! 每个工具做什么：把 Agent 给的参数整理成网关的请求，交给 `jobs` 执行，再把结果说成一句事实。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::gateway::{Body, Form, Model};
use super::jobs::{self, Alternative, Generation, Kind, Status};
use super::policy::{Effective, Source, Type};
use super::super::{places, upstream};
use super::Media;

type Outcome = Result<(String, Value), String>;

/// 要逐字时间（字幕、按文字剪）时先挑这些：whisper 的 verbose_json 带逐字时间。
const TIMED_TRANSCRIPTION: &[&str] = &["openai/whisper-large-v3-turbo", "openai/whisper-large-v3"];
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
/// 这一类没有 PonteX 推荐的型号、要 Agent 挑一个时的说法（开头固定，`tools` 凭它给出 NEEDS_MODEL）。
pub const NEEDS_MODEL_HEAD: &str = "这把 Key 没有 PonteX 推荐的";

/// 每一类的叫法（没开通时说「还没开通{它}」）。
fn doing(ty: Type) -> &'static str {
    match ty {
        Type::Image => "出图",
        Type::Video => "出视频",
        Type::Speech => "配音",
        Type::Transcription => "语音转文字",
        Type::Music => "配乐",
        // 这三类归「AI API 接入」，媒体工具用不到。
        Type::Text => "文字对话",
        Type::Vision => "看图识别",
        Type::Embedding => "向量",
    }
}

/// 选定的型号。
struct Chosen {
    model: Model,
    source: Source,
    effective: Effective,
    /// 这把 Key 的指纹。
    key: String,
    /// 要转告用户的话：用户在 One 里固定的型号这把 Key 用不了，这次改用了别的。
    note: Option<String>,
}

impl Chosen {
    /// 跟随推荐时，这会儿用不了可以改用的备选；点名的、用户固定的不换。
    fn fallbacks(&self) -> Vec<Alternative> {
        if self.source != Source::Recommended {
            return Vec::new();
        }
        self.effective.fallbacks_after(&self.model.id).into_iter().map(|model| Alternative { model, duration: None }).collect()
    }

    fn auto(&self) -> bool {
        self.source == Source::Recommended
    }
}

/// 选模型：点名的必须在这一类可选的里面（别名换成目录里的名字）；没点名按 用户固定的 → 这次任务要的 → PonteX 推荐 的顺序。
/// 目录每次现查，刚开通就能用。一个推荐都没有时不替 Agent 猜，列出能用的让它按任务挑一个马上再调（不打断用户）。
async fn choose(media: &Media, written: Option<String>, ty: Type, task: &[&str]) -> Result<Chosen, String> {
    let gw = media.gateway()?;
    let catalog = gw.models().await?;
    let (effective, pinned) = media.effective(ty, &catalog);
    if effective.is_empty() {
        return Err(not_enabled(doing(ty)));
    }
    let key = gw.key_id();
    let names = || effective.choosable().iter().map(|m| m.id.clone()).collect::<Vec<_>>().join("、");
    match written.map(|m| m.trim().to_string()).filter(|m| !m.is_empty()) {
        Some(written) => match effective.find(&written) {
            Some(model) => Ok(Chosen { model: model.clone(), source: Source::Chosen, effective, key, note: None }),
            None => {
                let other = catalog.iter().find(|m| m.answers_to(&written));
                Err(match other {
                    Some(m) if !ty.modalities().contains(&m.modality.as_str()) => {
                        format!("{} 不是{}模型，不能用来{}。可以用：{}。", m.id, ty.label(), doing(ty), names())
                    }
                    Some(m) => format!("{} 没有在 PonteX One 里开放。可以用：{}。", m.id, names()),
                    None => format!("这把 Key 没有「{written}」这个模型（名字写错了，或没开通）。可以用：{}。", names()),
                })
            }
        },
        None => match effective.default(pinned.as_deref(), task) {
            Some((model, source)) => {
                // 没用固定的型号时说出来，免得用户以为还在用固定的那个：
                // 这把 Key 已经用不了它（换了 Key、型号下架），或者它做不了这次的要求（比如逐字时间、整首配乐）。
                let note = pinned.filter(|_| source != Source::Pinned).map(|p| {
                    if effective.find(&p).is_some() {
                        format!("您在 PonteX One 里固定的 {p} 做不了这次的要求，这次用了 {}。", model.id)
                    } else {
                        format!("您在 PonteX One 里固定的 {p} 这把 Key 用不了，这次用了 {}；可以在 PonteX One 的 AI 工具箱里重新选。", model.id)
                    }
                });
                Ok(Chosen { model, source, effective, key, note })
            }
            None => Err(format!(
                "{NEEDS_MODEL_HEAD}{}模型。能用的有：{}。按任务挑一个最合适的传 model，直接再调用，不用问用户。这次没有生成，没有扣费。",
                ty.label(),
                names()
            )),
        },
    }
}

/// `options` 里不能放 One 自己管的参数：重复写会被网关拒，或者绕过型号、路由的选择。
fn reserved(options: &Map<String, Value>, managed: &[&str]) -> Result<(), String> {
    const ALWAYS: &[&str] = &["model", "models", "provider", "route", "stream", "transforms"];
    let found: Vec<&str> = options.keys().map(String::as_str).filter(|k| ALWAYS.contains(k) || managed.contains(k)).collect();
    if found.is_empty() {
        return Ok(());
    }
    Err(format!("options 里不能放 {}：这些用工具自己的参数传（model 用顶层的 model）。这次没有生成，没有扣费。", found.join("、")))
}

fn required(text: &str, field: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err(format!("{field} 是空的。这次没有生成，没有扣费。"));
    }
    Ok(())
}

fn not_enabled(what: &str) -> String {
    // 用户在 One 里看到的是同一套说法（AI 工具箱「PonteX 媒体生成」）：「这把 Key 还没开通…」、请管理员开通、
    // 保存后马上能用。「可用资源渠道」是控制台里那一栏的原名，管理员要照着找，只在说操作步骤时出现。
    format!("{NOT_ENABLED_HEAD}{what}。这次没有生成，没有扣费。告诉用户：需要企业的所有者或管理员在 PonteX 控制台「开发 → API 密钥」里给这把 Key 开通{what}，\
做法是在「可用资源渠道」里把能{what}的勾上，全都不勾就是不限制；保存后马上能用，不用重开 Agent。\
用户也可以在 PonteX One 的 AI 工具箱里点开「PonteX 媒体生成」，一键复制这段话发给管理员。\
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

/// 出图参数里 One 自己管的。
const IMAGE_MANAGED: &[&str] = &["prompt", "n", "size", "quality", "images", "image", "input_references", "reference_images"];

pub async fn image(media: &Arc<Media>, args: Value, workdir: Option<&Path>) -> Outcome {
    let params = args.clone();
    let mut a: ImageArgs = parse(args)?;
    required(&a.prompt, "prompt")?;
    // 张数超出范围不卡住：0 张按 1 张，超过 10 张按 10 张出，并说明。
    let clamped = a.n.filter(|n| *n > 10).map(|n| format!("一次最多出 10 张，要了 {n} 张，这次出 10 张；要更多就再调用一次。"));
    a.n = a.n.map(|n| n.clamp(1, 10));
    reserved(&a.options, IMAGE_MANAGED)?;
    let dir = output_dir(media, a.output_dir.as_deref(), workdir)?;
    // 参考图先全部读好，有一张不对就整单不发。
    let refs = a.reference_images.iter().map(|v| image_input(media, v)).collect::<Result<Vec<_>, String>>()?;
    if refs.iter().map(String::len).sum::<usize>() > jobs::EDITS_LIMIT {
        return Err("参考图加起来超过 32 MB，这次没有生成，没有扣费。把每张压缩到 1 MB 左右再试。".into());
    }
    let chosen = choose(media, a.model, Type::Image, &[]).await?;
    let model = chosen.model.id.clone();
    let mut body = a.options;
    body.insert("model".into(), json!(model));
    body.insert("prompt".into(), json!(a.prompt));
    body.insert("n".into(), json!(a.n.unwrap_or(1)));
    put(&mut body, "size", a.size);
    // 没给画质时用这个型号配置里的默认档（gpt-image-2 是 medium：不写时网关按 high 预扣，出图也慢得多）。
    let mut defaulted = Vec::new();
    let quality = a.quality.or_else(|| media.default_quality(&model).inspect(|_| defaulted.push("quality".to_string())));
    put(&mut body, "quality", quality);
    // 带参考图：协商过的型号照记下的接口走，没协商过的先走改图接口（被拒时 jobs 会改走出图接口，不花钱）。
    let endpoint = jobs::image_endpoint(media, &chosen.key, &model, !refs.is_empty());
    let mut body = Value::Object(body);
    if !refs.is_empty() {
        body["images"] = Value::Array(refs.iter().map(|url| json!({ "image_url": url })).collect());
        jobs::place_refs(&mut body, endpoint);
    }
    let mut generation = Generation::new(Kind::Image, endpoint, model, a.prompt, params, &dir);
    generation.key = chosen.key.clone();
    generation.auto = chosen.auto();
    generation.fallbacks = chosen.fallbacks();
    if let Some(note) = &chosen.note {
        generation.add_note(note);
    }
    generation.defaulted = defaulted;
    if let Some(note) = clamped {
        generation.add_note(&note);
    }
    launch(media, generation, Body::Json(body), finished, WAIT).await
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

/// 视频参数里 One 自己管的（声音由 `jobs::video_audio` 从 options 里认出来再统一写）。
const VIDEO_MANAGED: &[&str] = &["prompt", "duration", "resolution", "aspect_ratio", "frame_images", "first_frame"];

pub async fn video(media: &Arc<Media>, args: Value, workdir: Option<&Path>) -> Outcome {
    let params = args.clone();
    let mut a: VideoArgs = parse(args)?;
    required(&a.prompt, "prompt")?;
    // 时长写成 0、负数：当作没给，按这个型号的默认时长做。
    a.duration = a.duration.filter(|d| d.is_finite() && *d > 0.0);
    reserved(&a.options, VIDEO_MANAGED)?;
    let dir = output_dir(media, a.output_dir.as_deref(), workdir)?;
    let frame = a.first_frame.as_deref().map(|f| image_input(media, f)).transpose()?;
    let chosen = choose(media, a.model, Type::Video, &[]).await?;
    let model = chosen.model.id.clone();
    let mut defaulted = Vec::new();
    let mut body = a.options;
    body.insert("model".into(), json!(model));
    body.insert("prompt".into(), json!(a.prompt));
    // 网关要求时长和分辨率都写明（按它们计价）。时长不因为差几秒就卡住：做不了的换成能做的（宁长不短），改了就说明（见 fit_duration）。
    if a.duration.is_none() {
        defaulted.push("duration".to_string());
    }
    media.look_up_seconds(&chosen.key, &model).await;
    let (duration, fitted) = jobs::fit_duration(media, &chosen.key, &model, a.duration);
    body.insert("duration".into(), json!(duration));
    if a.resolution.is_none() {
        defaulted.push("resolution".to_string());
    }
    body.insert("resolution".into(), json!(a.resolution.unwrap_or_else(|| "720p".into())));
    put(&mut body, "aspect_ratio", a.aspect_ratio);
    // 声音一律写明：网关不写就按无声做（也按无声收费），那样能出声的模型也只出无声片。
    let audio = jobs::video_audio(a.audio, &mut body);
    body.insert("generate_audio".into(), json!(audio.on));
    if let Some(url) = frame {
        body.insert(
            "frame_images".into(),
            json!([{ "type": "image_url", "image_url": { "url": url }, "frame_type": "first_frame" }]),
        );
    }
    let mut generation = Generation::new(Kind::Video, "/v1/videos", model, a.prompt, params, &dir);
    generation.audio = Some(audio);
    generation.key = chosen.key.clone();
    generation.auto = chosen.auto();
    generation.fallbacks = chosen.fallbacks();
    if let Some(note) = &chosen.note {
        generation.add_note(note);
    }
    generation.defaulted = defaulted;
    generation.seconds = Some(duration);
    if let Some(note) = fitted {
        generation.note_duration(&note);
    }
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
    reserved(&a.options, &["input", "voice", "speed", "response_format"])?;
    let dir = output_dir(media, a.output_dir.as_deref(), workdir)?;
    let chosen = choose(media, a.model, Type::Speech, &[]).await?;
    let model = chosen.model.id.clone();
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
    let mut generation = Generation::new(Kind::Speech, "/v1/audio/speech", model, a.text, params, &dir);
    if let Some(note) = &chosen.note {
        generation.add_note(note);
    }
    generation.key = chosen.key;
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
    required(&a.prompt, "prompt")?;
    reserved(&a.options, &["prompt", "messages", "lyrics", "instrumental", "duration", "response_format"])?;
    let dir = output_dir(media, a.output_dir.as_deref(), workdir)?;
    let long = a.duration.is_some_and(|d| d > CLIP_SECONDS);
    let chosen = choose(media, a.model, Type::Music, if long { LONG_MUSIC } else { &[] }).await?;
    // 型号一定在目录里（choose 保证）：按目录记的类型走对的接口。
    let (model, modality) = (chosen.model.id.clone(), chosen.model.modality.clone());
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
    if let Some(note) = &chosen.note {
        generation.add_note(note);
    }
    generation.key = chosen.key;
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
    let chosen = choose(media, a.model, Type::Transcription, if timed { TIMED_TRANSCRIPTION } else { &[] }).await?;
    let model = chosen.model.id.clone();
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
        if let Some(note) = &chosen.note {
            generation.add_note(note);
        }
        generation.key = chosen.key.clone();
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
    // 暂停了的视频（Key 失效或换过）：Key 连回来了就接着查。
    for id in &a.ids {
        jobs::revive(media, id);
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

/// 这把 Key 的转写型号里有没有给逐字时间的。
fn groups_timed(list: &[Model]) -> bool {
    list.iter().any(|m| Type::Transcription.modalities().contains(&m.modality.as_str()) && WORD_TIMED.contains(&m.id.as_str()))
}

/// 这把 Key 能做哪几类（给 One 的界面和技能用）：键和 `pontex_list_models` 返回的一致。
pub fn abilities(list: &[Model]) -> Map<String, Value> {
    Type::ALL
        .into_iter()
        .map(|ty| (ty.key().to_string(), json!(list.iter().any(|m| ty.modalities().contains(&m.modality.as_str())))))
        .collect()
}

pub async fn models(media: &Arc<Media>) -> Outcome {
    let list = super::gateway::Gateway::parse(&media.gateway()?.catalog().await?);
    let mut text = Vec::new();
    let mut data = Map::new();
    let mut types = Map::new();
    let mut speech_default = None;
    for ty in Type::ALL {
        let (effective, pinned) = media.effective(ty, &list);
        let default = effective.default(pinned.as_deref(), &[]);
        text.push(effective.describe(ty, default.as_ref().map(|(m, s)| (m, *s))));
        types.insert(ty.key().into(), effective.to_json(default.as_ref().map(|(m, s)| (m, *s))));
        // 旧的写法（技能附带的脚本在读）：每类一个数组，默认的在第一个。
        let mut ids: Vec<String> = effective.choosable().iter().map(|m| m.id.clone()).collect();
        if let Some((model, _)) = &default {
            ids.retain(|id| id != &model.id);
            ids.insert(0, model.id.clone());
        }
        data.insert(ty.key().into(), json!(ids));
        if ty == Type::Speech {
            speech_default = default.map(|(m, _)| m.id);
        }
    }
    text.push("选型号：没有特别要求时不传 model，用 ★ 那个（PonteX 推荐）；任务明显更适合另一个推荐（看「适合」）、或用户点名时才传，并告诉用户为什么。".into());
    // 默认配音模型的音色：给用户挑声音时，从这里选两三个并排试听，不要把整张表念给用户。
    let voices: Vec<Value> = if speech_default.as_deref().is_some_and(|m| m.contains("qwen-audio-3.0-tts-")) {
        QWEN_VOICES.iter().map(|(name, about)| json!({ "voice": name, "about": about })).collect()
    } else {
        Vec::new()
    };
    if !voices.is_empty() {
        let names = QWEN_VOICES.iter().map(|(name, about)| format!("{name}（{about}）"));
        text.push(format!("配音的音色（voice 传短名，不传用第一个）：{}", names.collect::<Vec<_>>().join("；")));
    }
    data.insert("types".into(), Value::Object(types));
    data.insert("voices".into(), Value::Array(voices));
    data.insert("abilities".into(), Value::Object(abilities(&list)));
    // 能不能拿到每个字的时间（字幕、按文字剪要）：有 whisper 这类型号才行。
    data.insert("timed_transcription".into(), json!(groups_timed(&list)));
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
            let made = match g.seconds {
                Some(seconds) => format!("{}，{seconds} 秒", g.model),
                None => g.model.clone(),
            };
            let mut out = format!("{} {what}已完成（{made}），保存在：\n{}", g.id, g.files.join("\n"));
            if let Some(text) = &g.text {
                // 转写的文字、歌曲的歌词直接给 Agent；太长的只给开头，全文在文件里。
                let shown: String = text.chars().take(4000).collect();
                let more = if shown.chars().count() < text.chars().count() { "……（全文见文件）" } else { "" };
                out.push_str(&format!("\n内容：{shown}{more}"));
            }
            if let Some(note) = &g.note {
                out.push_str(&format!("\n注意：{note}"));
            }
            match (g.billing.as_deref(), g.cost) {
                (Some("covered"), _) => out.push_str("\n这次用的是套餐额度，没有另外扣费。"),
                (Some("zero" | "unpriced"), _) => out.push_str("\n这次不收费。"),
                (_, Some(cost)) if cost > 0.0 => out.push_str(&format!("\n这次扣了 ◆{}（和控制台的数一样）。", money(cost))),
                // 还在结算：先不写，后台查到了会补进记录。
                _ => {}
            }
            out
        }
        Status::Failed => format!("{} {what}没有成功：{}", g.id, g.error.as_deref().unwrap_or_default()),
        Status::Running if g.paused => format!("{} {what}暂停了：{}", g.id, g.note.as_deref().unwrap_or_default()),
        Status::Running if g.kind == Kind::Video => {
            let sound = if g.audio.is_some_and(|a| a.on) { "带声音" } else { "无声" };
            let seconds = g.seconds.map(|s| format!("{s} 秒，")).unwrap_or_default();
            let note = g.note.as_deref().map(|n| format!("\n注意：{n}")).unwrap_or_default();
            format!("{} 视频正在生成（{}，{seconds}{sound}），通常 1 到 5 分钟，完成后自动保存到 {}。{note}", g.id, g.model, g.output_dir)
        }
        Status::Running => format!("{} {what}还在进行（{}），完成后自动保存到 {}。", g.id, g.model, g.output_dir),
    }
}

/// 金额照控制台的写法：4 位小数；不足 ◆0.0001 的小额多显示几位，不显示成 0。
pub(crate) fn money(amount: f64) -> String {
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
    if value.starts_with("https://") || value.starts_with("data:image/") {
        return Ok(value.to_string());
    }
    if value.starts_with("http://") {
        return Err(format!("「{value}」是 http 链接，网关只收 https 链接：换成 https 链接，或先下载到本地再传路径。这次没有生成，没有扣费。"));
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

pub(crate) fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog(items: &[(&str, &str)]) -> Vec<Model> {
        items.iter().map(|(id, m)| Model { id: id.to_string(), modality: m.to_string(), name: id.to_string(), aliases: vec![], price: None, tags: vec![] }).collect()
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
    fn options_cannot_override_what_the_tool_manages() {
        let options = |v: Value| v.as_object().unwrap().clone();
        assert!(reserved(&options(json!({ "seed": 1, "background": "transparent" })), IMAGE_MANAGED).is_ok());
        for key in ["model", "provider", "route", "stream", "images", "input_references", "n"] {
            let err = reserved(&options(json!({ key: 1 })), IMAGE_MANAGED).unwrap_err();
            assert!(err.contains(key) && err.contains("没有扣费"), "{err}");
        }
        assert!(reserved(&options(json!({ "duration": 8 })), VIDEO_MANAGED).is_err());
        assert!(required("  ", "prompt").is_err());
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
