//! 每次生成一条记录（`~/.pontex-one/media.json`），后台做完并把成品存到本地。
//!
//! 记录先落盘再请求网关：One 被关掉、重启后接着查、接着下载。Agent 不再回来问，成品也会存好。
//!
//! 两种做法：
//! - 同步（图片、配音、音乐、转写）：一问一答。结果不确定时凭请求号到网关取件，只在确定网关没收到时重发；
//! - 视频：提交任务、轮询、下载。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Notify;

use super::gateway::{self, Body, Gateway, Payload, Pickup, Sent};
use super::super::upstream;
use super::Media;

/// 记录只留最近这么多条。
const KEEP: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Image,
    Video,
    Speech,
    Music,
    Transcript,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Image => "图片",
            Kind::Video => "视频",
            Kind::Speech => "配音",
            Kind::Music => "音频",
            Kind::Transcript => "转写",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Generation {
    pub id: String,
    pub kind: Kind,
    pub status: Status,
    pub model: String,
    pub prompt: String,
    /// 调用时的参数（Agent 给的原样），改一项就能再来一版。
    pub params: Value,
    pub output_dir: String,
    /// 请求的网关接口：同一种生成可能走不同接口（音乐），取件时按它读回复。
    #[serde(default)]
    pub endpoint: String,
    /// 最近一次发给网关的请求号。
    pub request_id: String,
    /// 网关的视频任务号。
    #[serde(default)]
    pub job: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    /// 转写出来的文字。
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    pub created_at: i64,
}

impl Generation {
    pub fn new(kind: Kind, endpoint: &str, model: String, prompt: String, params: Value, output_dir: &Path) -> Self {
        Self {
            id: format!("g_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
            kind,
            status: Status::Running,
            model,
            prompt,
            params,
            output_dir: output_dir.display().to_string(),
            endpoint: endpoint.to_string(),
            request_id: String::new(),
            job: None,
            files: Vec::new(),
            text: None,
            error: None,
            created_at: chrono::Utc::now().timestamp(),
        }
    }
}

pub struct Jobs {
    list: Mutex<Vec<Generation>>,
    changed: Notify,
}

fn path() -> PathBuf {
    upstream::device_dir().join("media.json")
}

impl Jobs {
    pub fn load() -> Self {
        let list = std::fs::read(path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Self { list: Mutex::new(list), changed: Notify::new() }
    }

    fn locked(&self) -> std::sync::MutexGuard<'_, Vec<Generation>> {
        self.list.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save(list: &[Generation]) {
        let saved = serde_json::to_vec_pretty(list)
            .map_err(|e| e.to_string())
            .and_then(|bytes| upstream::write_private(&path(), &bytes));
        if let Err(error) = saved {
            log::warn!("[PONTEX] 生成记录没存下: {error}");
        }
    }

    pub fn add(&self, generation: Generation) {
        let mut list = self.locked();
        list.push(generation);
        let excess = list.len().saturating_sub(KEEP);
        list.drain(..excess);
        Self::save(&list);
    }

    pub fn get(&self, id: &str) -> Option<Generation> {
        self.locked().iter().find(|g| g.id == id).cloned()
    }

    /// 最近的几条，新的在前。
    pub fn recent(&self, count: usize) -> Vec<Generation> {
        self.locked().iter().rev().take(count).cloned().collect()
    }

    fn update(&self, id: &str, change: impl FnOnce(&mut Generation)) {
        let mut list = self.locked();
        if let Some(generation) = list.iter_mut().find(|g| g.id == id) {
            change(generation);
            Self::save(&list);
        }
        drop(list);
        self.changed.notify_waiters();
    }

    fn finish(&self, id: &str, files: Vec<String>, text: Option<String>) {
        self.update(id, |g| {
            g.status = Status::Done;
            g.files = files;
            g.text = text;
        });
    }

    fn fail(&self, id: &str, error: String) {
        log::warn!("[PONTEX] 生成 {id} 没成: {error}");
        self.update(id, |g| {
            g.status = Status::Failed;
            g.error = Some(error);
        });
    }

    /// 等到这几条都满足 `ready`，最多等 `timeout`。
    pub async fn wait(&self, ids: &[String], ready: impl Fn(&Generation) -> bool, timeout: Duration) {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if ids.iter().all(|id| self.get(id).is_none_or(|g| ready(&g))) {
                return;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return;
            }
        }
    }
}

const NOT_SENT: &str = "上次没有发出去，没有扣费，可以重新生成。";
const NETWORK: &str = "连不上 PonteX，这次没有扣费。请检查网络后再试。";

/// 开始一次生成：记录先落盘，再在后台请求网关。`body` 是完整的请求体，只留在内存里（可能带着图片和音频）。
pub fn start(media: &Arc<Media>, generation: Generation, body: Body) -> String {
    let id = generation.id.clone();
    media.jobs.add(generation);
    let (media, job) = (media.clone(), id.clone());
    tauri::async_runtime::spawn(async move {
        let result = match media.gateway() {
            Ok(gw) => run(&media, &gw, &job, &body).await,
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            media.jobs.fail(&job, error);
        }
    });
    id
}

async fn run(media: &Arc<Media>, gw: &Gateway, id: &str, body: &Body) -> Result<(), String> {
    let generation = media.jobs.get(id).ok_or("记录不见了")?;
    match generation.kind {
        Kind::Video => video(media, gw, id, body).await,
        _ => sync(media, gw, id, &generation.endpoint, body).await,
    }
}

/// 接着做上次 One 关掉时还没做完的。没把握的不重发：同步的凭请求号取件，视频凭任务号接着查。
pub fn resume(media: &Arc<Media>) {
    let running: Vec<Generation> =
        media.jobs.locked().iter().filter(|g| g.status == Status::Running).cloned().collect();
    for generation in running {
        let media = media.clone();
        tauri::async_runtime::spawn(async move {
            let id = generation.id.clone();
            let request_id = generation.request_id.clone();
            let result = match media.gateway() {
                Ok(_) if request_id.is_empty() => Err(NOT_SENT.into()),
                Ok(gw) => match (generation.kind, generation.job.clone()) {
                    (Kind::Video, Some(job)) => poll(&media, &gw, &id, &job).await,
                    (Kind::Video, None) if charged(&gw, &request_id).await => Err(gateway::lost(&request_id)),
                    (Kind::Video, None) => Err(NOT_SENT.into()),
                    _ => match gw.pickup(&request_id).await {
                        Pickup::Ready(payload) => deliver(&media, &gw, &id, payload).await,
                        Pickup::NotReceived => Err(NOT_SENT.into()),
                        Pickup::Failed(error) => Err(error),
                    },
                },
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                media.jobs.fail(&id, error);
            }
        });
    }
}

fn begin_attempt(media: &Media, id: &str) -> String {
    let request_id = gateway::new_request_id();
    let recorded = request_id.clone();
    media.jobs.update(id, |g| g.request_id = recorded);
    request_id
}

async fn sync(media: &Arc<Media>, gw: &Gateway, id: &str, endpoint: &str, body: &Body) -> Result<(), String> {
    // 只在确定网关没收到时重发一次。
    for _ in 0..2 {
        let request_id = begin_attempt(media, id);
        let result = match gw.post(endpoint, body, &request_id, 130).await {
            // 回复读到一半断了：网关已经扣费、暂存了结果，凭请求号取，绝不重发。
            Sent::Reply(response) if response.status().is_success() => match Payload::read(response).await {
                Ok(payload) => Pickup::Ready(payload),
                Err(_) => gw.pickup(&request_id).await,
            },
            // 超过网关的等待时间：网关继续生成，凭请求号取件。
            Sent::Reply(response) if gateway::reason(&response).as_deref() == Some("RESULT_PENDING") => {
                gw.pickup(&request_id).await
            }
            Sent::Reply(response) => return Err(gateway::explain(response).await),
            Sent::Unreached => Pickup::NotReceived,
            Sent::Unknown => gw.pickup(&request_id).await,
        };
        match result {
            Pickup::Ready(payload) => return deliver(media, gw, id, payload).await,
            Pickup::NotReceived => continue,
            Pickup::Failed(error) => return Err(error),
        }
    }
    Err(NETWORK.into())
}

/// 从网关的回复里取出成品存好。回复的形状按这次走的接口定。
async fn deliver(media: &Media, gw: &Gateway, id: &str, payload: Payload) -> Result<(), String> {
    let generation = media.jobs.get(id).ok_or("记录不见了")?;
    let what = generation.kind.label();
    let empty = || format!("没有拿到{what}，失败的不收费，可以直接重试。");
    let mut files = Vec::new();
    let mut text = None;
    match (generation.kind, generation.endpoint.as_str()) {
        // 配音：回复本身就是音频。
        (Kind::Speech, _) => {
            if payload.bytes.is_empty() {
                return Err(empty());
            }
            files.push(write_new(&generation, audio_ext(&payload.content_type, &payload.bytes), &payload.bytes)?);
        }
        // 音乐模型：流式回复，音频按顺序分片在 choices[0].delta.audio.data 里。
        (Kind::Music, "/v1/chat/completions") => {
            let audio = stream_audio(&payload.bytes).ok_or_else(empty)?;
            files.push(write_new(&generation, audio_ext("", &audio), &audio)?);
        }
        (Kind::Transcript, _) => {
            let (body, ext) = transcript(&payload, &generation.params);
            files.push(write_new(&generation, ext, body.as_bytes())?);
            text = Some(body);
        }
        // 出图、音频生成：JSON，`data` 里每一项是一个成品（b64_json 或链接）。
        (kind, _) => {
            let body = payload.json().ok_or_else(empty)?;
            for item in body["data"].as_array().into_iter().flatten() {
                let bytes = if let Some(data) = item["b64_json"].as_str() {
                    base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| empty())?
                } else if let Some(url) = item["url"].as_str() {
                    download(gw, url).await?
                } else {
                    continue;
                };
                let ext = match kind {
                    Kind::Image => image_ext(&bytes),
                    _ => item["format"].as_str().and_then(known_audio).unwrap_or_else(|| audio_ext("", &bytes)),
                };
                files.push(write_new(&generation, ext, &bytes)?);
            }
        }
    }
    if files.is_empty() {
        return Err(empty());
    }
    media.jobs.finish(id, files.iter().map(|p| p.display().to_string()).collect(), text);
    Ok(())
}

fn stream_audio(sse: &[u8]) -> Option<Vec<u8>> {
    let text = String::from_utf8_lossy(sse);
    let mut encoded = String::new();
    for line in text.lines() {
        let Some(data) = line.strip_prefix("data: ").filter(|d| *d != "[DONE]") else { continue };
        if let Ok(event) = serde_json::from_str::<Value>(data) {
            encoded.push_str(event["choices"][0]["delta"]["audio"]["data"].as_str().unwrap_or_default());
        }
    }
    base64::engine::general_purpose::STANDARD.decode(encoded).ok().filter(|b| !b.is_empty())
}

/// 转写的文字和存成什么文件：要了字幕格式就存字幕，否则存纯文字。
fn transcript(payload: &Payload, params: &Value) -> (String, &'static str) {
    let ext = match params["format"].as_str() {
        Some("srt") => "srt",
        Some("vtt") => "vtt",
        _ => "txt",
    };
    let text = match payload.json() {
        Some(body) => body["text"].as_str().map(str::to_string).unwrap_or_else(|| body.to_string()),
        None => String::from_utf8_lossy(&payload.bytes).into_owned(),
    };
    (text, ext)
}

async fn download(gw: &Gateway, url: &str) -> Result<Vec<u8>, String> {
    const FAILED: &str = "成品已生成，但下载失败，稍后再试。";
    let response = match url.strip_prefix(&super::super::consts::api_origin()) {
        Some(path) => gw.get(path, 300).await?,
        None => upstream::https()?.get(url).send().await.map_err(|_| FAILED)?,
    };
    if !response.status().is_success() {
        return Err(FAILED.into());
    }
    Ok(response.bytes().await.map_err(|_| FAILED)?.to_vec())
}

async fn video(media: &Arc<Media>, gw: &Gateway, id: &str, body: &Body) -> Result<(), String> {
    let started = Instant::now();
    let job = loop {
        let request_id = begin_attempt(media, id);
        match gw.post("/v1/videos", body, &request_id, 120).await {
            Sent::Reply(response) if response.status().is_success() => {
                let view: Value = response.json().await.map_err(|_| gateway::lost(&request_id))?;
                break view["id"].as_str().ok_or_else(|| gateway::lost(&request_id))?.to_string();
            }
            // 同时在做的视频太多：网关已退回、没扣费。排队等一会儿再交，不打扰用户。
            Sent::Reply(response)
                if gateway::reason(&response).as_deref() == Some("TOO_MANY_ACTIVE_JOBS")
                    && started.elapsed() < Duration::from_secs(60 * 60) =>
            {
                tokio::time::sleep(Duration::from_secs(20)).await;
            }
            Sent::Reply(response) => return Err(gateway::explain(response).await),
            Sent::Unreached if started.elapsed() < Duration::from_secs(60) => {
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            Sent::Unreached => return Err(NETWORK.into()),
            // 不知道网关收到没有：问到确切答案为止。没收到或已退回才重交，收到了绝不重交。
            Sent::Unknown => {
                if charged(gw, &request_id).await {
                    return Err(gateway::lost(&request_id));
                }
            }
        }
    };
    let recorded = job.clone();
    media.jobs.update(id, |g| g.job = Some(recorded));
    poll(media, gw, id, &job).await
}

/// 这个请求号有没有扣着费（已退回的不算）。问不到就接着问；半小时还问不到，按扣了处理（宁可请客服核实，也不重复扣）。
async fn charged(gw: &Gateway, request_id: &str) -> bool {
    for _ in 0..180 {
        tokio::time::sleep(Duration::from_secs(10)).await;
        if let Ok(status) = gw.usage(request_id).await {
            return status.is_some_and(|s| s != "refunded");
        }
    }
    true
}

async fn poll(media: &Media, gw: &Gateway, id: &str, job: &str) -> Result<(), String> {
    loop {
        tokio::time::sleep(Duration::from_secs(8)).await;
        let Ok(response) = gw.get(&format!("/v1/videos/{job}"), 30).await else { continue };
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(format!("网关找不到视频任务 {job}，请用户联系 PonteX 客服。"));
        }
        let Ok(view) = response.json::<Value>().await else { continue };
        match view["status"].as_str().unwrap_or_default() {
            "succeeded" => return save_video(media, gw, id, job).await,
            "failed" | "expired" => {
                let why = view["error"]["message"].as_str().unwrap_or("视频没有生成成功");
                let free = if view["usage"]["refunded"].as_bool() == Some(true) { "，这次不收费" } else { "" };
                return Err(format!("{why}{free}。可以调整描述后重试。"));
            }
            _ => {}
        }
    }
}

async fn save_video(media: &Media, gw: &Gateway, id: &str, job: &str) -> Result<(), String> {
    let generation = media.jobs.get(id).ok_or("记录不见了")?;
    let mut response = gw.get(&format!("/v1/videos/{job}/content"), 30 * 60).await?;
    if !response.status().is_success() {
        return Err(format!("视频已生成，但下载失败。请凭任务号 {job} 稍后再取，或联系 PonteX 客服。"));
    }
    let ext = match response.headers().get("content-type").and_then(|v| v.to_str().ok()) {
        Some(t) if t.contains("webm") => "webm",
        Some(t) if t.contains("quicktime") => "mov",
        _ => "mp4",
    };
    let path = reserve(&generation, ext)?;
    // 先写成 .part，下完再改名：Agent 看到的文件一定是完整的。
    let partial = path.with_extension(format!("{ext}.part"));
    let mut file = std::fs::File::create(&partial).map_err(|e| format!("存不进 {}：{e}", partial.display()))?;
    while let Some(chunk) = response.chunk().await.map_err(|_| format!("视频下载中断，请凭任务号 {job} 稍后再取。"))? {
        std::io::Write::write_all(&mut file, &chunk).map_err(|e| format!("存不进 {}：{e}", partial.display()))?;
    }
    drop(file);
    std::fs::rename(&partial, &path).map_err(|e| e.to_string())?;
    media.jobs.finish(id, vec![path.display().to_string()], None);
    Ok(())
}

// ---------- 文件 ----------

fn image_ext(bytes: &[u8]) -> &'static str {
    match bytes {
        [0xFF, 0xD8, ..] => "jpg",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        [b'G', b'I', b'F', ..] => "gif",
        _ => "png",
    }
}

fn known_audio(format: &str) -> Option<&'static str> {
    ["mp3", "wav", "ogg", "opus", "flac", "aac", "m4a", "pcm"].into_iter().find(|f| format.eq_ignore_ascii_case(f))
}

/// 音频的扩展名：先看网关给的类型，认不出再看文件头。
fn audio_ext(content_type: &str, bytes: &[u8]) -> &'static str {
    let by_type = match content_type.split(';').next().unwrap_or_default().trim() {
        "audio/mpeg" | "audio/mp3" => Some("mp3"),
        "audio/wav" | "audio/x-wav" | "audio/wave" => Some("wav"),
        "audio/ogg" => Some("ogg"),
        "audio/opus" => Some("opus"),
        "audio/flac" => Some("flac"),
        "audio/aac" => Some("aac"),
        "audio/mp4" | "audio/x-m4a" => Some("m4a"),
        "audio/pcm" | "audio/l16" => Some("pcm"),
        _ => None,
    };
    by_type.unwrap_or(match bytes {
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..] => "wav",
        [b'O', b'g', b'g', b'S', ..] => "ogg",
        [b'f', b'L', b'a', b'C', ..] => "flac",
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "m4a",
        _ => "mp3",
    })
}

fn write_new(generation: &Generation, ext: &str, bytes: &[u8]) -> Result<PathBuf, String> {
    let path = reserve(generation, ext)?;
    std::fs::write(&path, bytes).map_err(|e| format!("存不进 {}：{e}", path.display()))?;
    Ok(path)
}

/// 「时间-提示词摘要.扩展名」，重名加序号，从不覆盖。
fn reserve(generation: &Generation, ext: &str) -> Result<PathBuf, String> {
    let dir = PathBuf::from(&generation.output_dir);
    std::fs::create_dir_all(&dir).map_err(|e| format!("建不了文件夹 {}：{e}", dir.display()))?;
    let stem = format!("{}-{}", chrono::Local::now().format("%Y%m%d-%H%M%S"), slug(&generation.prompt));
    (1..)
        .map(|n| match n {
            1 => dir.join(format!("{stem}.{ext}")),
            n => dir.join(format!("{stem}-{n}.{ext}")),
        })
        .find(|p| !p.exists() && !p.with_extension(format!("{ext}.part")).exists())
        .ok_or_else(|| "找不到可用的文件名".to_string())
}

fn slug(prompt: &str) -> String {
    let mut out = String::new();
    for c in prompt.chars() {
        if out.chars().count() >= 24 {
            break;
        }
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() { "pontex".into() } else { out.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_readable_and_never_overwrite() {
        assert_eq!(slug("桌面上缓缓打开白色礼盒, soft light!"), "桌面上缓缓打开白色礼盒-soft-light");
        assert_eq!(slug("!!!"), "pontex");
        assert_eq!(slug(&"a".repeat(100)).len(), 24);

        let dir = tempfile::tempdir().unwrap();
        let generation = Generation::new(Kind::Image, "", "m".into(), "红色气球".into(), Value::Null, dir.path());
        let first = write_new(&generation, "png", b"1").unwrap();
        let second = write_new(&generation, "png", b"2").unwrap();
        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).unwrap(), b"1");
        assert!(first.file_name().unwrap().to_string_lossy().contains("红色气球"));
    }

    #[test]
    fn file_types_follow_the_reply() {
        assert_eq!(image_ext(&[0xFF, 0xD8, 0xFF]), "jpg");
        assert_eq!(image_ext(b"RIFF\0\0\0\0WEBPVP8"), "webp");
        assert_eq!(image_ext(b"\x89PNG"), "png");
        assert_eq!(audio_ext("audio/mpeg", b""), "mp3");
        assert_eq!(audio_ext("audio/wav; codecs=1", b""), "wav");
        assert_eq!(audio_ext("application/octet-stream", b"OggS...."), "ogg");
        assert_eq!(audio_ext("", b"RIFF\0\0\0\0WAVEfmt "), "wav");
        assert_eq!(known_audio("WAV"), Some("wav"));
    }

    #[test]
    fn music_streams_are_reassembled() {
        let encode = |b: &[u8]| base64::engine::general_purpose::STANDARD.encode(b);
        let whole = encode(b"ID3 fake song");
        let (a, b) = whole.split_at(8);
        let sse = format!(
            "data: {}\n\ndata: {}\n\ndata: {}\n\ndata: [DONE]\n",
            serde_json::json!({ "choices": [{ "delta": { "audio": { "data": a } } }] }),
            serde_json::json!({ "choices": [{ "delta": { "content": "" } }] }),
            serde_json::json!({ "choices": [{ "delta": { "audio": { "data": b } } }] }),
        );
        assert_eq!(stream_audio(sse.as_bytes()).unwrap(), b"ID3 fake song");
        assert!(stream_audio(b"data: [DONE]\n").is_none());
    }

    #[test]
    fn transcripts_keep_the_requested_format() {
        let json = Payload { bytes: r#"{"text":"你好"}"#.as_bytes().to_vec(), content_type: "application/json".into() };
        assert_eq!(transcript(&json, &Value::Null), ("你好".to_string(), "txt"));
        let srt = Payload { bytes: b"1\n00:00:00,000 --> 00:00:01,000\nhi\n".to_vec(), content_type: "text/plain".into() };
        let (text, ext) = transcript(&srt, &serde_json::json!({ "format": "srt" }));
        assert_eq!(ext, "srt");
        assert!(text.starts_with("1\n00:00"));
    }
}
