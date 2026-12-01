//! 每次生成一条记录（`~/.pontex-one/media.json`），后台做完并把成品存到本地。
//!
//! 记录先落盘再请求网关：One 被关掉、重启后接着查、接着下载。Agent 不再回来问，成品也会存好。
//!
//! 两种做法：
//! - 图片：一问一答。结果不确定时凭请求号到网关取件，只在确定网关没收到时重发；
//! - 视频：提交任务、轮询、下载。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Notify;

use super::gateway::{self, Gateway, Payload, Pickup, Sent};
use super::super::upstream;
use super::Media;

/// 记录只留最近这么多条。
const KEEP: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Image,
    Video,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Image => "图片",
            Kind::Video => "视频",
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

/// 视频要不要声音。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Audio {
    /// 这次请求网关时写的 generate_audio。
    pub on: bool,
    /// Agent 明确指定过（用户的要求）；没指定的是默认带声音，模型不出声音时可以改成无声。
    pub chosen: bool,
}

/// 认出这次要不要声音：Agent 给的 audio，或者 options 里的 generate_audio / audio（照网关的认法：给了非否定值就算要），
/// 都没给就带声音。options 里的这两个字段拿掉，由调用方统一写 generate_audio，免得和网关的别名规则冲突。
pub fn video_audio(audio: Option<bool>, options: &mut serde_json::Map<String, Value>) -> Audio {
    let truthy = |v: &Value| match v {
        Value::Null => None,
        Value::Bool(b) => Some(*b),
        Value::String(s) => Some(!matches!(s.trim().to_ascii_lowercase().as_str(), "" | "false" | "off" | "none" | "no")),
        Value::Number(n) => Some(n.as_f64() != Some(0.0)),
        _ => Some(true),
    };
    let given: Vec<Value> = ["generate_audio", "audio"].into_iter().filter_map(|k| options.remove(k)).collect();
    match audio.or_else(|| given.iter().find_map(truthy)) {
        Some(on) => Audio { on, chosen: true },
        None => Audio { on: true, chosen: false },
    }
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
    /// 请求的网关接口：出图和改图走的接口不同。
    #[serde(default)]
    pub endpoint: String,
    /// 最近一次发给网关的请求号。
    pub request_id: String,
    /// 网关的视频任务号。
    #[serde(default)]
    pub job: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    /// 视频的声音：要没要、是不是 Agent 指定的。图片没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<Audio>,
    /// 要告诉 Agent 的事实（比如模型不出声音、已改成无声）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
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
            audio: None,
            note: None,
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
    /// 一条一条读：认不出的（比如以前版本里已经下线的生成类型）跳过，其余照旧。
    pub fn load() -> Self {
        let list = std::fs::read(path())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Vec<Value>>(&bytes).ok())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|record| serde_json::from_value(record).ok())
            .collect();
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

    fn finish(&self, id: &str, files: Vec<String>) {
        self.update(id, |g| {
            g.status = Status::Done;
            g.files = files;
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

/// 开始一次生成：记录先落盘，再在后台请求网关。`body` 是完整的请求体，只留在内存里（可能带着参考图）。
pub fn start(media: &Arc<Media>, generation: Generation, body: Value) -> String {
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

async fn run(media: &Arc<Media>, gw: &Gateway, id: &str, body: &Value) -> Result<(), String> {
    let generation = media.jobs.get(id).ok_or("记录不见了")?;
    match generation.kind {
        Kind::Video => video(media, gw, id, body).await,
        Kind::Image => image(media, gw, id, &generation.endpoint, body).await,
    }
}

/// 接着做上次 One 关掉时还没做完的。没把握的不重发：图片凭请求号取件，视频凭任务号接着查。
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
                    (Kind::Image, _) => match gw.pickup(&request_id).await {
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

async fn image(media: &Arc<Media>, gw: &Gateway, id: &str, endpoint: &str, body: &Value) -> Result<(), String> {
    // 只在确定网关没收到时重发一次。
    for _ in 0..2 {
        let request_id = begin_attempt(media, id);
        let result = match gw.post(endpoint, body, &request_id, 130).await {
            // 回复读到一半断了：网关已经扣费、暂存了结果，凭请求号取，绝不重发。
            Sent::Reply(response) if response.status().is_success() => match Payload::read(response).await {
                Ok(payload) => Pickup::Ready(payload),
                Err(_) => gw.pickup(&request_id).await,
            },
            // 出图超过网关的等待时间：网关继续生成，凭请求号取件。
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

/// 从出图的回复里取出成品存好：JSON，`data` 里每一项是一张图（b64_json 或链接）。
async fn deliver(media: &Media, gw: &Gateway, id: &str, payload: Payload) -> Result<(), String> {
    const EMPTY: &str = "没有拿到图片，失败的不收费，可以直接重试。";
    let generation = media.jobs.get(id).ok_or("记录不见了")?;
    let body = payload.json().ok_or(EMPTY)?;
    let mut files = Vec::new();
    for item in body["data"].as_array().into_iter().flatten() {
        let bytes = if let Some(data) = item["b64_json"].as_str() {
            base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| EMPTY)?
        } else if let Some(url) = item["url"].as_str() {
            download(gw, url).await?
        } else {
            continue;
        };
        files.push(write_new(&generation, image_ext(&bytes), &bytes)?.display().to_string());
    }
    if files.is_empty() {
        return Err(EMPTY.into());
    }
    media.jobs.finish(id, files);
    Ok(())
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

const SILENT: &str = "这个模型不出声音，已改成无声视频（按无声收费）。";
const NO_TRACK: &str = "成片里没有声音：这个模型这次没有出声音。";
const NEEDS_OTHER_MODEL: &str = "这个模型不出声音，这次没有生成、不收费。告诉用户：要声音就换一个能出声的模型（pontex_list_models 能看到可用的），\
不在意声音就做成无声的（audio=false）。";
const AUDIO_ONLY: &str = "这个模型只能出带声音的视频，这次没有生成、不收费。告诉用户：要无声就换一个模型（pontex_list_models 能看到可用的），\
或者就用带声音的。";

/// 视频：提交、等成片、下载。默认带声音；模型不出声音时，Agent 没指定声音的改成无声重做，指定了的照实说。
async fn video(media: &Arc<Media>, gw: &Gateway, id: &str, body: &Value) -> Result<(), String> {
    let mut body = body.clone();
    loop {
        let job = submit(media, gw, id, &mut body).await?;
        let recorded = job.clone();
        media.jobs.update(id, |g| g.job = Some(recorded));
        match outcome(gw, &job).await {
            Ended::Succeeded => return save_video(media, gw, id, &job).await,
            // 有的线路扣费前查不出模型出不出声音，要等上游拒绝（网关全额退回）才知道：默认带声音的改成无声再交一次。
            Ended::Failed(view) if refused_audio(&view) && go_silent(media, id) => {
                body["generate_audio"] = Value::Bool(false);
            }
            Ended::Failed(view) if refused_audio(&view) && wants_audio(media, id) => return Err(NEEDS_OTHER_MODEL.into()),
            Ended::Failed(view) => return Err(failure(&view)),
        }
    }
}

fn wants_audio(media: &Media, id: &str) -> bool {
    media.jobs.get(id).and_then(|g| g.audio).is_some_and(|a| a.on)
}

/// 交给网关，拿到任务号。
async fn submit(media: &Arc<Media>, gw: &Gateway, id: &str, body: &mut Value) -> Result<String, String> {
    let started = Instant::now();
    loop {
        let request_id = begin_attempt(media, id);
        match gw.post("/v1/videos", body, &request_id, 120).await {
            Sent::Reply(response) if response.status().is_success() => {
                let view: Value = response.json().await.map_err(|_| gateway::lost(&request_id))?;
                return view["id"].as_str().map(str::to_string).ok_or_else(|| gateway::lost(&request_id));
            }
            // 同时在做的视频太多：网关已退回、没扣费。排队等一会儿再交，不打扰用户。
            Sent::Reply(response)
                if gateway::reason(&response).as_deref() == Some("TOO_MANY_ACTIVE_JOBS")
                    && started.elapsed() < Duration::from_secs(60 * 60) =>
            {
                tokio::time::sleep(Duration::from_secs(20)).await;
            }
            // 扣费前的预检拒绝都没扣费：声音对不上的按上面的规则处理，其余照实说。
            Sent::Reply(response) => {
                let rejection = gateway::Rejection::read(response).await;
                if rejection.no_audio() && wants_audio(media, id) {
                    if !go_silent(media, id) {
                        return Err(NEEDS_OTHER_MODEL.into());
                    }
                    body["generate_audio"] = Value::Bool(false);
                    continue;
                }
                if rejection.audio_only() && !wants_audio(media, id) {
                    return Err(AUDIO_ONLY.into());
                }
                return Err(rejection.explain());
            }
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
    }
}

/// 默认带声音、而模型不出声音：改成无声，记下原因。Agent 指定了要声音的不改（返回 false）。
fn go_silent(media: &Media, id: &str) -> bool {
    let default_on = media.jobs.get(id).and_then(|g| g.audio).is_some_and(|a| a.on && !a.chosen);
    if default_on {
        media.jobs.update(id, |g| {
            g.audio = Some(Audio { on: false, chosen: false });
            g.note = Some(SILENT.into());
            g.job = None;
        });
    }
    default_on
}

/// 上游因为声音拒绝了这个任务，而且已经全额退回（没退的不重做，免得多收）。
fn refused_audio(view: &Value) -> bool {
    view["usage"]["refunded"].as_bool() == Some(true)
        && view["error"]["message"].as_str().is_some_and(|m| m.to_ascii_lowercase().contains("audio"))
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

enum Ended {
    Succeeded,
    Failed(Value),
}

/// 等视频任务结束。网关找不到任务时当作失败（给出要联系客服的说法）。
async fn outcome(gw: &Gateway, job: &str) -> Ended {
    loop {
        tokio::time::sleep(Duration::from_secs(8)).await;
        let Ok(response) = gw.get(&format!("/v1/videos/{job}"), 30).await else { continue };
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            let lost = format!("网关找不到视频任务 {job}，请用户联系 PonteX 客服");
            return Ended::Failed(serde_json::json!({ "error": { "message": lost } }));
        }
        let Ok(view) = response.json::<Value>().await else { continue };
        match view["status"].as_str().unwrap_or_default() {
            "succeeded" => return Ended::Succeeded,
            "failed" | "expired" => return Ended::Failed(view),
            _ => {}
        }
    }
}

fn failure(view: &Value) -> String {
    let why = view["error"]["message"].as_str().unwrap_or("视频没有生成成功");
    let free = if view["usage"]["refunded"].as_bool() == Some(true) { "，这次不收费" } else { "" };
    format!("{why}{free}。可以调整描述后重试。")
}

/// One 重开后接着等之前交上去的视频。
async fn poll(media: &Media, gw: &Gateway, id: &str, job: &str) -> Result<(), String> {
    match outcome(gw, job).await {
        Ended::Succeeded => save_video(media, gw, id, job).await,
        Ended::Failed(view) => Err(failure(&view)),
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
    // 先写成 .part，下完再改名：Agent 看到的文件一定是完整的。边写边看有没有音轨。
    let partial = path.with_extension(format!("{ext}.part"));
    let mut file = std::fs::File::create(&partial).map_err(|e| format!("存不进 {}：{e}", partial.display()))?;
    let mut sound = SoundTrack::default();
    while let Some(chunk) = response.chunk().await.map_err(|_| format!("视频下载中断，请凭任务号 {job} 稍后再取。"))? {
        sound.feed(&chunk);
        std::io::Write::write_all(&mut file, &chunk).map_err(|e| format!("存不进 {}：{e}", partial.display()))?;
    }
    drop(file);
    std::fs::rename(&partial, &path).map_err(|e| e.to_string())?;
    // 要了声音、成片里却没有音轨：照实告诉 Agent，不当作有声的交付。
    if generation.audio.is_some_and(|a| a.on) && !sound.found {
        media.jobs.update(id, |g| g.note = Some(NO_TRACK.into()));
    }
    media.jobs.finish(id, vec![path.display().to_string()]);
    Ok(())
}

/// 成片里有没有音轨：MP4 / MOV 看 `hdlr` 盒子的类型是不是 `soun`，WebM 看有没有音频编码（`A_OPUS` 等）。
/// 边下载边看，块与块之间留一小段，跨块的标记也认得出。
#[derive(Default)]
struct SoundTrack {
    tail: Vec<u8>,
    found: bool,
}

impl SoundTrack {
    const KEEP: usize = 16;

    fn feed(&mut self, chunk: &[u8]) {
        if self.found {
            return;
        }
        let mut window = std::mem::take(&mut self.tail);
        window.extend_from_slice(chunk);
        let mp4 = window.windows(16).any(|w| &w[..4] == b"hdlr" && &w[12..] == b"soun");
        let webm = [b"A_OPUS".as_slice(), b"A_VORBIS", b"A_AAC"].iter().any(|codec| window.windows(codec.len()).any(|w| w == *codec));
        self.found = mp4 || webm;
        self.tail = window[window.len().saturating_sub(Self::KEEP)..].to_vec();
    }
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
    fn image_types_follow_the_bytes() {
        assert_eq!(image_ext(&[0xFF, 0xD8, 0xFF]), "jpg");
        assert_eq!(image_ext(b"RIFF\0\0\0\0WEBPVP8"), "webp");
        assert_eq!(image_ext(b"\x89PNG"), "png");
    }

    #[test]
    fn a_sound_track_is_found_even_across_download_chunks() {
        let mp4 = b"....ftypisom....\0\0\0\x21hdlr\0\0\0\0\0\0\0\0soun\0\0\0\0SoundHandler....";
        for split in 0..mp4.len() {
            let mut track = SoundTrack::default();
            track.feed(&mp4[..split]);
            track.feed(&mp4[split..]);
            assert!(track.found, "切在第 {split} 个字节");
        }
        let mut video_only = SoundTrack::default();
        video_only.feed(b"....hdlr\0\0\0\0\0\0\0\0vide\0\0\0\0VideoHandler");
        assert!(!video_only.found);
        let mut webm = SoundTrack::default();
        webm.feed(b"\x1aE\xdf\xa3...\x86\x85A_OPUS...");
        assert!(webm.found);
    }

    #[test]
    fn sound_is_on_unless_the_agent_says_otherwise() {
        let mut none = serde_json::Map::new();
        assert_eq!(video_audio(None, &mut none), Audio { on: true, chosen: false });
        assert_eq!(video_audio(Some(false), &mut none), Audio { on: false, chosen: true });
        // options 里照网关的名字写的也认，并且拿掉，由调用方统一写 generate_audio。
        let mut options = serde_json::json!({ "generate_audio": "off", "size": "1280x720" }).as_object().unwrap().clone();
        assert_eq!(video_audio(None, &mut options), Audio { on: false, chosen: true });
        assert_eq!(options.keys().collect::<Vec<_>>(), ["size"]);
        let mut alias = serde_json::json!({ "audio": true }).as_object().unwrap().clone();
        assert_eq!(video_audio(None, &mut alias), Audio { on: true, chosen: true });
        assert!(alias.is_empty());
    }

    #[test]
    fn history_survives_records_of_kinds_that_no_longer_exist() {
        let dir = tempfile::tempdir().unwrap();
        let ok = serde_json::to_value(Generation::new(Kind::Image, "", "m".into(), "p".into(), Value::Null, dir.path())).unwrap();
        let mut gone = ok.clone();
        gone["kind"] = "speech".into();
        let parsed: Vec<Generation> = [gone, ok].into_iter().filter_map(|r| serde_json::from_value(r).ok()).collect();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, Kind::Image);
    }
}
