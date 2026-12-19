//! 每次生成一条记录（`~/.pontex-one/media.json`），后台做完并把成品存到本地。
//!
//! 记录先落盘再请求网关：One 被关掉、重启后接着查、接着下载。Agent 不再回来问，成品也会存好。
//!
//! 两种做法：
//! - 图片、配音、音乐、转写：一问一答。结果不确定时凭请求号到网关取件，只在确定网关没收到时重发；
//! - 视频：提交任务、轮询、下载。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Notify;

use super::gateway::{self, Body, Charge, Gateway, Payload, Pickup, Rejection, Sent};
use super::policy::Seconds;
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
            Kind::Music => "音乐",
            Kind::Transcript => "转写",
        }
    }
}

/// 同时在做的音频请求最多这么多（转写一次会交几十段）：多了排队，免得撞上限流。
const AUDIO_SLOTS: usize = 6;
static AUDIO: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(AUDIO_SLOTS);
/// 被限流（429，网关已退回）时最多排队这么久。
const QUEUE_LIMIT: Duration = Duration::from_secs(15 * 60);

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
    /// 这一次实际扣了多少（◆，和控制台一致）。Agent 先试一个再批量时，拿它乘数量报给用户。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
    /// 转写出来的文字；音乐带歌词时是歌词。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 扣费状态（`/v1/usage` 的 status）：charged、covered、zero、unpriced、pending。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub billing: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    pub created_at: i64,
    /// 发出这次生成的 Key 的指纹：换了 Key 时不拿新 Key 去查旧任务（查不到会被误当成丢了）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    /// 型号是 PonteX 推荐的（没点名、也不是用户固定的）：这会儿用不了时可以改用备选。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto: bool,
    /// 还能改用的备选，按顺序。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallbacks: Vec<Alternative>,
    /// One 替 Agent 填的参数（比如视频时长）：只有这些可以按网关的要求改，Agent 给的一律不动。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub defaulted: Vec<String>,
    /// 视频查询暂停了（Key 失效或换了）：连回原来的 Key 后接着查。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    /// 视频实际按几秒做（交给网关的时长）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seconds: Option<u32>,
    /// 「注意」里关于时长的那一句：时长再改时换掉它，不留前后矛盾的两句。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fitted: Option<String>,
}

/// 一个备选型号，以及改用它时 One 该替 Agent 填的参数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Alternative {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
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
            cost: None,
            text: None,
            billing: None,
            error: None,
            created_at: chrono::Utc::now().timestamp(),
            key: String::new(),
            auto: false,
            fallbacks: Vec::new(),
            defaulted: Vec::new(),
            paused: false,
            seconds: None,
            fitted: None,
        }
    }

    /// 说明这次按几秒做（替换掉之前关于时长的说明）。
    pub fn note_duration(&mut self, note: &str) {
        if let (Some(old), Some(text)) = (self.fitted.take(), self.note.as_mut()) {
            *text = text.replacen(&old, "", 1);
        }
        self.add_note(note);
        self.fitted = Some(note.to_string());
    }

    /// Agent 给的时长（没给是 `None`）。0、负数和提交时一样当没给（提交时已经按没给处理、用了默认时长）。
    fn asked_seconds(&self) -> Option<f64> {
        self.params.get("duration").and_then(Value::as_f64).filter(|s| s.is_finite() && *s > 0.0)
    }

    /// Key 连回来、接着做了：去掉「暂停」那句，免得做完的结果还叫人重新连接。
    fn resume(&mut self) {
        self.paused = false;
        if let Some(text) = self.note.as_mut() {
            *text = text.replacen(PAUSED, "", 1);
        }
        if self.note.as_deref().is_some_and(str::is_empty) {
            self.note = None;
        }
    }

    /// 往「注意」里加一句（已有的保留）。
    pub fn add_note(&mut self, note: &str) {
        self.note = Some(match self.note.take() {
            Some(old) if !old.is_empty() => format!("{old}{note}"),
            _ => note.to_string(),
        });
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
    /// 有一小时内开始、还在生成的。再早的多半卡住了，不让它一直挡着更新（重启后生成照样接着查）。
    pub fn running(&self) -> bool {
        let since = chrono::Utc::now().timestamp() - 3600;
        self.locked().iter().any(|g| g.status == Status::Running && g.created_at >= since)
    }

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
const REFUNDED: &str = "这次没有生成成功，费用已自动退回，可以重新生成。";
const NETWORK: &str = "连不上 PonteX，这次没有发出去，没有扣费。请检查网络后再试。";
const PAUSED: &str = "PonteX One 里的 Key 失效或换了一把：这次生成还在 PonteX 上，用原来的 Key 重新连接后会接着取，不要重新生成。";

pub const GENERATIONS: &str = "/v1/images/generations";
pub const EDITS: &str = "/v1/images/edits";
/// 出图接口的请求体上限（网关：16 MiB），留一点余量。
const GENERATIONS_LIMIT: usize = 16 * 1024 * 1024 - 64 * 1024;
/// 改图接口的请求体上限（网关：32 MiB），留一点余量。
pub const EDITS_LIMIT: usize = 32 * 1024 * 1024 - 64 * 1024;
/// 跟随推荐时，一次生成最多改用几次备选。
const MAX_SWITCHES_IMAGE: usize = 2;
const MAX_SWITCHES_VIDEO: usize = 1;

/// 开始一次生成：记录先落盘，再在后台请求网关。`body` 是完整的请求体，只留在内存里（可能带着参考图、音频）。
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
    match (generation.kind, body) {
        (Kind::Video, Body::Json(body)) => video(media, gw, id, body).await,
        (Kind::Video, Body::Form { .. }) => Err("视频请求体不对".into()),
        (Kind::Image, _) => sync(media, gw, id, &generation.endpoint, body.clone()).await,
        // 音频排队：一次交几十段转写时不一起涌向网关。
        (_, _) => {
            let _slot = AUDIO.acquire().await.map_err(|_| NETWORK.to_string())?;
            sync(media, gw, id, &generation.endpoint, body.clone()).await
        }
    }
}

/// 接着做上次 One 关掉时还没做完的。没把握的不重发：图片凭请求号取件，视频凭任务号接着查。
pub fn resume(media: &Arc<Media>) {
    let running: Vec<Generation> =
        media.jobs.locked().iter().filter(|g| g.status == Status::Running).cloned().collect();
    for generation in running {
        carry_on(media, generation);
    }
}

/// 暂停了的生成：Key 连回来了就接着查（查询结果时顺手调用）。
pub fn revive(media: &Arc<Media>, id: &str) {
    if let Some(generation) = media.jobs.get(id).filter(|g| g.status == Status::Running && g.paused) {
        let same_key = media.gateway().is_ok_and(|gw| generation.key.is_empty() || gw.key_id() == generation.key);
        if same_key {
            media.jobs.update(id, Generation::resume);
            carry_on(media, generation);
        }
    }
}

fn carry_on(media: &Arc<Media>, generation: Generation) {
    let media = media.clone();
    tauri::async_runtime::spawn(async move {
        let id = generation.id.clone();
        let request_id = generation.request_id.clone();
        let gw = match media.gateway() {
            Ok(gw) => gw,
            // 还没连 Key：等连上后查询时再接着做，不当作失败。
            Err(_) => return pause(&media, &id),
        };
        if !generation.key.is_empty() && gw.key_id() != generation.key {
            return pause(&media, &id);
        }
        let result = match (generation.kind, generation.job.clone()) {
            _ if request_id.is_empty() => Err(NOT_SENT.into()),
            (Kind::Video, Some(job)) => poll(&media, &gw, &id, &job).await,
            (Kind::Video, None) => match settled(&gw, &request_id).await {
                Charge::None => Err(NOT_SENT.into()),
                Charge::Refunded => Err(REFUNDED.into()),
                _ => Err(gateway::lost(&request_id)),
            },
            (_, _) => match gw.pickup(&request_id).await {
                Pickup::Ready(payload) => deliver(&media, &gw, &id, payload).await,
                Pickup::NotReceived => Err(NOT_SENT.into()),
                Pickup::Refunded => Err(REFUNDED.into()),
                Pickup::Lost => Err(gateway::lost(&request_id)),
            },
        };
        if let Err(error) = result {
            media.jobs.fail(&id, error);
        }
    });
}

fn pause(media: &Media, id: &str) {
    media.jobs.update(id, |g| {
        g.paused = true;
        if !g.note.as_deref().is_some_and(|n| n.contains(PAUSED)) {
            g.add_note(PAUSED);
        }
    });
}

fn begin_attempt(media: &Media, id: &str) -> String {
    let request_id = gateway::new_request_id();
    let recorded = request_id.clone();
    media.jobs.update(id, |g| g.request_id = recorded);
    request_id
}

/// 一问一答的生成（图片、配音、音乐、转写）。
///
/// - 只在确定网关没收到时重发（没连上，或取件和扣费记录都查不到 2 分钟）；
/// - 被限流（网关已退回）时按它说的时间排队再交；
/// - 带参考图走改图接口被拒（扣费前）时，改走出图接口一次，并记住这个型号该走哪个；
/// - 跟随推荐的型号这会儿用不了、并且确定没扣费时，改用备选。
async fn sync(media: &Arc<Media>, gw: &Gateway, id: &str, endpoint: &str, mut body: Body) -> Result<(), String> {
    let started = Instant::now();
    let mut endpoint = endpoint.to_string();
    let mut unreached = 0;
    let mut reformatted = false;
    let mut negotiated = false;
    let mut switches = 0;
    loop {
        let request_id = begin_attempt(media, id);
        let result = match gw.send(&endpoint, &body, &request_id, 130).await {
            // 回复读到一半断了：网关已经扣费、暂存了结果，凭请求号取，绝不重发。
            Sent::Reply(response) if response.status().is_success() => match Payload::read(response).await {
                Ok(payload) => Pickup::Ready(payload),
                Err(_) => gw.pickup(&request_id).await,
            },
            // 出图超过网关的等待时间：网关继续生成，凭请求号取件。
            Sent::Reply(response) if gateway::reason(&response).as_deref() == Some("RESULT_PENDING") => {
                gw.pickup(&request_id).await
            }
            // 太忙（配音这类型号全平台共用限速）：网关已全额退回。按它说的时间排队再交，不打扰用户。
            Sent::Reply(response) if response.status().as_u16() == 429 && started.elapsed() < QUEUE_LIMIT => {
                tokio::time::sleep(gateway::retry_after(&response).unwrap_or(Duration::from_secs(10))).await;
                continue;
            }
            Sent::Reply(response) => {
                let rejection = Rejection::read(response).await;
                // 配音格式这个型号不认（扣费前就拒了）：Agent 没指定格式时去掉它，用型号自己的格式再交一次。
                if !reformatted && rejection.format_unsupported() && drop_default_format(media, id, &mut body) {
                    reformatted = true;
                    continue;
                }
                // 这个型号的参考图不走改图接口（扣费前就拒了）：改走出图接口一次。
                if !negotiated && rejection.wrong_endpoint() && endpoint == EDITS {
                    negotiated = true;
                    if let Some(json) = body.json_mut() {
                        match to_generations(json) {
                            Ok(()) => {
                                endpoint = GENERATIONS.into();
                                remember_endpoint(media, gw, id, GENERATIONS);
                                continue;
                            }
                            Err(error) => return Err(error),
                        }
                    }
                }
                // 尺寸、画质这个型号不收（扣费前就拒了）：拿掉它，让模型按自己的出，再交一次。
                if let Some(field) = rejection.unsupported_image_field() {
                    if let Some(note) = relax_image(media, id, &mut body, field) {
                        if !note.is_empty() {
                            media.jobs.update(id, |g| g.add_note(&note));
                        }
                        continue;
                    }
                }
                let charge = gw.charge_after_failure(&request_id, &rejection).await;
                if rejection.model_unavailable() && charge.free() && switches < MAX_SWITCHES_IMAGE {
                    if let Some(next) = switch_model(media, id, &mut body, charge) {
                        switches += 1;
                        negotiated = false;
                        endpoint = next;
                        continue;
                    }
                }
                return Err(format!("{}{}", rejection.explain(), charge.failed_line(&request_id)));
            }
            Sent::Unreached => Pickup::NotReceived,
            Sent::Unknown => gw.pickup(&request_id).await,
        };
        match result {
            Pickup::Ready(payload) => return deliver(media, gw, id, payload).await,
            Pickup::NotReceived if unreached < 1 => unreached += 1,
            Pickup::NotReceived => return Err(NETWORK.into()),
            Pickup::Refunded => {
                if switches < MAX_SWITCHES_IMAGE {
                    if let Some(next) = switch_model(media, id, &mut body, Charge::Refunded) {
                        switches += 1;
                        negotiated = false;
                        endpoint = next;
                        continue;
                    }
                }
                return Err(REFUNDED.into());
            }
            Pickup::Lost => return Err(gateway::lost(&request_id)),
        }
    }
}

/// 参考图从改图接口的写法（`images`）改成出图接口的写法（`input_references`）。带 mask 的不改（遮罩只有改图接口认）；
/// 改完超过出图接口的上限也不改，说清楚怎么办。
fn to_generations(json: &mut Value) -> Result<(), String> {
    if json.get("mask").is_some_and(|m| !m.is_null()) {
        return Err("这个模型不支持带遮罩（mask）改图：去掉 mask，或用 pontex_list_models 换一个模型。".into());
    }
    place_refs(json, GENERATIONS);
    if serde_json::to_vec(json).map(|b| b.len()).unwrap_or(0) > GENERATIONS_LIMIT {
        return Err("参考图加起来太大（这个模型最多约 16 MB），这次没有生成，没有扣费。把参考图压缩到每张 1 MB 左右再试。".into());
    }
    Ok(())
}

/// 把请求体里的参考图（不管原来是哪种写法）改成这个接口认的写法。
pub fn place_refs(json: &mut Value, endpoint: &str) {
    let Some(object) = json.as_object_mut() else { return };
    let mut urls = Vec::new();
    for field in ["images", "input_references"] {
        for item in object.remove(field).and_then(|v| v.as_array().cloned()).unwrap_or_default() {
            let url = item["image_url"].as_str().or_else(|| item["image_url"]["url"].as_str());
            if let Some(url) = url {
                urls.push(url.to_string());
            }
        }
    }
    if urls.is_empty() {
        return;
    }
    let refs: Vec<Value> = match endpoint {
        GENERATIONS => urls.iter().map(|u| serde_json::json!({ "type": "image_url", "image_url": { "url": u } })).collect(),
        _ => urls.iter().map(|u| serde_json::json!({ "image_url": u })).collect(),
    };
    let field = if endpoint == GENERATIONS { "input_references" } else { "images" };
    object.insert(field.into(), Value::Array(refs));
}

/// 记下这个型号的参考图走出图接口，下次直接走对的。
fn remember_endpoint(media: &Media, gw: &Gateway, id: &str, endpoint: &str) {
    let Some(model) = media.jobs.get(id).map(|g| g.model) else { return };
    media.jobs.update(id, |g| g.endpoint = endpoint.into());
    let key = format!("{}|{model}", gw.key_id());
    if let Err(error) = media.core.edit_media(|m| {
        m.endpoints.insert(key, endpoint.into());
    }) {
        log::warn!("[PONTEX] 记不下 {model} 该走的接口: {error}");
    }
}

/// 带参考图时这个型号先走哪个接口：协商过的照记下的走，没协商过的先走改图接口（gpt-image 一直这样走，能用的路不动）。
pub fn image_endpoint(media: &Media, key_id: &str, model: &str, has_refs: bool) -> &'static str {
    if !has_refs {
        return GENERATIONS;
    }
    match media.core.media_state().endpoints.get(&format!("{key_id}|{model}")).map(String::as_str) {
        Some(GENERATIONS) => GENERATIONS,
        _ => EDITS,
    }
}

/// 跟随推荐的型号这会儿用不了：改用下一个备选，在「注意」里说明。返回新的接口路径；没有备选可用时 `None`。
fn switch_model(media: &Media, id: &str, body: &mut Body, charge: Charge) -> Option<String> {
    let generation = media.jobs.get(id).filter(|g| g.auto)?;
    let next = generation.fallbacks.first()?.clone();
    let json = body.json_mut()?;
    json["model"] = Value::String(next.model.clone());
    let endpoint = match generation.kind {
        Kind::Image => {
            let has_refs = json.get("images").or_else(|| json.get("input_references")).is_some();
            let endpoint = image_endpoint(media, &generation.key, &next.model, has_refs);
            place_refs(json, endpoint);
            endpoint.to_string()
        }
        Kind::Video => {
            let (seconds, _) = fit_duration(media, &generation.key, &next.model, generation.asked_seconds());
            json["duration"] = serde_json::json!(seconds);
            generation.endpoint.clone()
        }
        _ => generation.endpoint.clone(),
    };
    // 画质是 One 替 Agent 填的：换成新型号的默认档（没有就不写）。
    if generation.kind == Kind::Image && generation.defaulted.iter().any(|d| d == "quality") {
        match media.default_quality(&next.model) {
            Some(quality) => json["quality"] = Value::String(quality),
            None => {
                json.as_object_mut().map(|o| o.remove("quality"));
            }
        }
    }
    let fitted = (generation.kind == Kind::Video).then(|| fit_duration(media, &generation.key, &next.model, generation.asked_seconds()));
    let money = if charge == Charge::Refunded { "费用已自动退回" } else { "没有扣费" };
    let note = format!("{} 这会儿用不了（{money}），已改用 {}。", generation.model, next.model);
    log::info!("[PONTEX] 生成 {id}: {note}");
    media.jobs.update(id, |g| {
        g.model = next.model.clone();
        g.endpoint = endpoint.clone();
        g.fallbacks.remove(0);
        g.job = None;
        g.add_note(&note);
        if let Some((seconds, _)) = &fitted {
            g.seconds = Some(*seconds);
        }
        match fitted.as_ref().map(|(_, note)| note) {
            Some(Some(note)) => g.note_duration(note),
            // 新型号做得了要的时长：之前关于时长的说明不再成立。
            Some(None) => {
                if let (Some(old), Some(text)) = (g.fitted.take(), g.note.as_mut()) {
                    *text = text.replacen(&old, "", 1);
                }
            }
            None => {}
        }
    });
    Some(endpoint)
}

/// 出图请求里拿掉这个型号不收的字段，回要写进「注意」的话（One 替 Agent 填的不用说，回空串）；请求里没有这个字段回 `None`。
fn relax_image(media: &Media, id: &str, body: &mut Body, field: &str) -> Option<String> {
    let json = body.json_mut()?.as_object_mut()?;
    let removed = json.remove(field)?;
    if field == "size" {
        json.remove("resolution");
    }
    let generation = media.jobs.get(id)?;
    if generation.defaulted.iter().any(|d| d == field) {
        return Some(String::new());
    }
    let value = removed.as_str().unwrap_or_default();
    Some(match field {
        "size" => format!("{} 不收 {value} 这个尺寸，按它自己的尺寸出：比例不对时裁切。", generation.model),
        _ => format!("{} 不收 {value} 这个画质，按它的默认画质出。", generation.model),
    })
}

/// 一次视频提交里，按网关说的改参数（时长、分辨率、比例）最多改几次：都是扣费前被拒、不花钱。
const MAX_CORRECTIONS: u32 = 3;

/// 视频的分辨率、画面比例换成能做的里最接近的：分辨率按数值最近（一样近取低的，省钱）；比例按形状最近。
fn closest(field: &str, asked: &str, allowed: &[String]) -> Option<String> {
    // 720p → 720；1K、2K、4K 按常见的短边算。
    let resolution = |v: &str| -> Option<f64> {
        match v.trim().to_ascii_lowercase().as_str() {
            "1k" => Some(1080.0),
            "2k" => Some(1440.0),
            "4k" => Some(2160.0),
            other => other.trim_end_matches('p').parse().ok(),
        }
    };
    let ratio = |v: &str| -> Option<f64> {
        let (w, h) = v.split_once(':')?;
        let (w, h): (f64, f64) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
        (w > 0.0 && h > 0.0).then(|| (w / h).ln())
    };
    let measure = |v: &str| if field == "resolution" { resolution(v) } else { ratio(v) };
    let want = measure(asked)?;
    allowed
        .iter()
        .filter_map(|v| measure(v).map(|m| (v, (m - want).abs(), m)))
        .min_by(|a, b| a.1.total_cmp(&b.1).then(a.2.total_cmp(&b.2)))
        .map(|(v, _, _)| v.clone())
}

/// 配音请求里的格式是我们替 Agent 填的（mp3）：拿掉它，返回 true。Agent 自己指定的不动。
fn drop_default_format(media: &Media, id: &str, body: &mut Body) -> bool {
    let chosen = media.jobs.get(id).is_some_and(|g| g.kind != Kind::Speech || g.params.get("format").is_some());
    match body.json_mut() {
        Some(json) if !chosen => json.as_object_mut().and_then(|o| o.remove("response_format")).is_some(),
        _ => false,
    }
}

/// 从同步生成的回复里取出成品存好。
async fn deliver(media: &Arc<Media>, gw: &Gateway, id: &str, payload: Payload) -> Result<(), String> {
    let charge = record_cost(media, gw, id).await;
    let generation = media.jobs.get(id).ok_or("记录不见了")?;
    let result = match generation.kind {
        Kind::Speech => deliver_speech(media, id, payload),
        Kind::Music => deliver_music(media, gw, id, payload).await,
        Kind::Transcript => deliver_transcript(media, id, payload),
        _ => deliver_images(media, gw, id, payload).await,
    };
    // 网关在转给模型之前就扣了费，回复里没有成品时不一定退：照扣费记录说，不笼统说「不收费」。
    result.map_err(|error| match error.starts_with(NOTHING) {
        true => format!("{error}{}", empty_charge(charge, &generation.request_id)),
        false => error,
    })
}

/// 回复里没有成品时的说法都以它开头。
const NOTHING: &str = "没有拿到";

fn empty_charge(charge: Charge, request_id: &str) -> String {
    match charge {
        Charge::Charged(amount) if amount > 0.0 => format!(
            "这次扣了 ◆{}：请用户凭请求号 {request_id} 联系 PonteX 客服核实，不要原样重试。",
            super::handlers::money(amount)
        ),
        other => other.failed_line(request_id),
    }
}

/// 出图的回复：JSON，`data` 里每一项是一张图（b64_json 或链接）。
async fn deliver_images(media: &Media, gw: &Gateway, id: &str, payload: Payload) -> Result<(), String> {
    const EMPTY: &str = "没有拿到图片。";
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
    // 有的型号自己定尺寸（gpt-image-2 要 1024x1024 实际出 1199x1312）：比例和要的不同时提醒，免得放进固定版位才发现。
    let asked = generation.params.get("size").and_then(Value::as_str);
    if let Some(note) = asked.zip(body["size"].as_str()).and_then(|(asked, made)| size_note(asked, made)) {
        media.jobs.update(id, |g| g.add_note(&note));
    }
    media.jobs.finish(id, files);
    Ok(())
}

/// 实际出的图和要的比例差得明显（超过 3%）时的提醒。
fn size_note(asked: &str, made: &str) -> Option<String> {
    let dims = |text: &str| -> Option<(f64, f64)> {
        let (w, h) = text.trim().split_once(['x', 'X', '*', '×'])?;
        let (w, h): (f64, f64) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
        (w > 0.0 && h > 0.0).then_some((w, h))
    };
    let ((aw, ah), (mw, mh)) = (dims(asked)?, dims(made)?);
    ((aw / ah) / (mw / mh) - 1.0).abs().gt(&0.03).then(|| {
        format!("要的是 {asked}，模型实际出的是 {made}（比例不同）：放进固定尺寸的位置前先裁切。")
    })
}

/// 配音的回复就是音频本身。
fn deliver_speech(media: &Media, id: &str, payload: Payload) -> Result<(), String> {
    const EMPTY: &str = "没有拿到配音。";
    let generation = media.jobs.get(id).ok_or("记录不见了")?;
    if payload.bytes.is_empty() || payload.content_type.contains("json") {
        return Err(EMPTY.into());
    }
    let (ext, bytes) = match audio_ext(&payload.bytes, &payload.content_type) {
        // 原始采样没有文件头，播放器打不开：包成 WAV（网关文档：配音的 pcm 是 24 kHz 单声道 16 位）。
        "pcm" => ("wav", wav_from_pcm(&payload.bytes, 24_000)),
        ext => (ext, payload.bytes),
    };
    let path = write_new(&generation, ext, &bytes)?;
    media.jobs.finish(id, vec![path.display().to_string()]);
    Ok(())
}

/// 音乐：对话接口的流式回复（音频分片在 `delta.audio.data` 里，歌词在 `delta.content`），
/// 或音频生成接口的 JSON（`data` 里每项一段）。
async fn deliver_music(media: &Media, gw: &Gateway, id: &str, payload: Payload) -> Result<(), String> {
    const EMPTY: &str = "没有拿到音乐。";
    let generation = media.jobs.get(id).ok_or("记录不见了")?;
    let mut pieces: Vec<Vec<u8>> = Vec::new();
    let mut words = String::new();
    if let Some(body) = payload.json().filter(|b| b["data"].is_array()) {
        for item in body["data"].as_array().into_iter().flatten() {
            if let Some(data) = item["b64_json"].as_str() {
                pieces.push(base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| EMPTY)?);
            } else if let Some(url) = item["url"].as_str() {
                pieces.push(download(gw, url).await?);
            }
        }
    } else {
        let (audio, text) = read_stream(&payload.bytes).ok_or(EMPTY)?;
        pieces.push(audio);
        words = text;
    }
    let mut files = Vec::new();
    for bytes in pieces.into_iter().filter(|b| !b.is_empty()) {
        let ext = audio_ext(&bytes, "");
        files.push(write_new(&generation, if ext == "pcm" { "mp3" } else { ext }, &bytes)?.display().to_string());
    }
    if files.is_empty() {
        return Err(EMPTY.into());
    }
    let is_section_marker = |l: &str| l.starts_with("[[") && l.ends_with("]]");
    // 纯音乐的回复里只有段落标记（`[[A0]]`、`<instrumental>`）：那不是歌词，不记。
    let lyrics: Vec<&str> = words
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.eq_ignore_ascii_case("<instrumental>") && !is_section_marker(l))
        .collect();
    if !lyrics.is_empty() {
        let lyrics = lyrics.join("\n");
        media.jobs.update(id, |g| g.text = Some(lyrics));
    }
    media.jobs.finish(id, files);
    Ok(())
}

/// 流式回复（SSE）里的音频和文字。音频分片按顺序拼起来再解码；没有音频返回 `None`。
fn read_stream(bytes: &[u8]) -> Option<(Vec<u8>, String)> {
    let text = String::from_utf8_lossy(bytes);
    let mut audio = String::new();
    let mut words = String::new();
    for line in text.lines() {
        let Some(data) = line.strip_prefix("data:").map(str::trim) else { continue };
        if data == "[DONE]" {
            continue;
        }
        let Ok(event) = serde_json::from_str::<Value>(data) else { continue };
        let delta = &event["choices"][0]["delta"];
        if let Some(piece) = delta["audio"]["data"].as_str() {
            audio.push_str(piece);
        }
        if let Some(piece) = delta["content"].as_str() {
            words.push_str(piece);
        }
    }
    let audio = base64::engine::general_purpose::STANDARD.decode(audio.as_bytes()).ok()?;
    (!audio.is_empty()).then_some((audio, words))
}

/// 转写：存下网关的完整回复（JSON，带分段和时间，给剪辑引擎用），文字放进记录直接给 Agent。
fn deliver_transcript(media: &Media, id: &str, payload: Payload) -> Result<(), String> {
    const EMPTY: &str = "没有拿到转写结果。";
    let generation = media.jobs.get(id).ok_or("记录不见了")?;
    let body = payload.json().ok_or(EMPTY)?;
    let text = body["text"].as_str().ok_or(EMPTY)?.trim().to_string();
    let path = write_new(&generation, "json", &serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?)?;
    media.jobs.update(id, |g| g.text = Some(text));
    media.jobs.finish(id, vec![path.display().to_string()]);
    Ok(())
}

/// 音频的扩展名：先看内容的开头，认不出再看网关说的类型。
fn audio_ext(bytes: &[u8], content_type: &str) -> &'static str {
    match bytes {
        [b'I', b'D', b'3', ..] => "mp3",
        [0xFF, b, ..] if b & 0xE0 == 0xE0 && b & 0x06 != 0 => "mp3",
        [0xFF, 0xF1, ..] | [0xFF, 0xF9, ..] => "aac",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E', ..] => "wav",
        [b'f', b'L', b'a', b'C', ..] => "flac",
        [b'O', b'g', b'g', b'S', ..] => if content_type.contains("opus") { "opus" } else { "ogg" },
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "m4a",
        _ => match content_type {
            t if t.contains("mpeg") || t.contains("mp3") => "mp3",
            t if t.contains("wav") => "wav",
            t if t.contains("flac") => "flac",
            t if t.contains("ogg") || t.contains("opus") => "ogg",
            _ => "pcm",
        },
    }
}

/// 16 位单声道原始采样加上 WAV 文件头。
fn wav_from_pcm(pcm: &[u8], rate: u32) -> Vec<u8> {
    let len = pcm.len() as u32;
    let mut out = Vec::with_capacity(pcm.len() + 44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(pcm);
    out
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
            Ended::Paused => {
                pause(media, id);
                return Ok(());
            }
            // 有的线路扣费前查不出模型出不出声音，要等上游拒绝（网关全额退回）才知道：默认带声音的改成无声再交一次。
            Ended::Failed(view) if gateway::refused_audio(&view) && go_silent(media, id) => {
                body["generate_audio"] = Value::Bool(false);
            }
            Ended::Failed(view) if gateway::refused_audio(&view) && wants_audio(media, id) => return Err(NEEDS_OTHER_MODEL.into()),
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
    let mut corrections = 0;
    let mut switches = 0;
    // 中台 R7（按请求号去重）上线并在后台声明后：提交时断线、钱已经记上的，用同一个请求号再交一次，
    // 网关认出是同一单，交回原来的任务号，不会再扣一次。没声明时一律不重交（见下面 Sent::Unknown）。
    let mut same_again: Option<String> = None;
    let mut resent = false;
    loop {
        let request_id = same_again.take().unwrap_or_else(|| begin_attempt(media, id));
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
            Sent::Reply(response) if response.status().as_u16() == 429 && started.elapsed() < QUEUE_LIMIT => {
                tokio::time::sleep(gateway::retry_after(&response).unwrap_or(Duration::from_secs(10))).await;
            }
            Sent::Reply(response) => {
                let rejection = Rejection::read(response).await;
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
                let charge = gw.charge_after_failure(&request_id, &rejection).await;
                // 分辨率、画面比例这个型号做不了（扣费前就拒了，网关说了能做哪些）：换成最接近的再交，说明。
                if let Some((field, allowed)) = rejection.allowed_values().filter(|_| corrections < MAX_CORRECTIONS) {
                    let asked = body[field].as_str().unwrap_or_default().to_string();
                    if let Some(choice) = closest(field, &asked, &allowed).filter(|c| *c != asked && charge.free()) {
                        corrections += 1;
                        body[field] = serde_json::json!(choice);
                        let model = body["model"].as_str().unwrap_or_default().to_string();
                        let list = allowed.join("、");
                        let note = if field == "resolution" {
                            format!("{model} 只做 {list}，按 {choice} 生成、按 {choice} 计费。")
                        } else {
                            format!("{model} 只做 {list} 的画面，按 {choice} 生成；要 {asked} 的话裁切。")
                        };
                        media.jobs.update(id, |g| g.add_note(&note));
                        continue;
                    }
                }
                // 时长这个型号做不了（网关预检，或上游拒绝、已退回）：记住它能做的，换成最合适的再交一次。
                // Agent 给的时长也换（宁长不短），结果里说清楚按几秒做、按几秒收费。最多改两次，钱没退回不重交。
                if let Some(seconds) = rejection.seconds().filter(|_| corrections < MAX_CORRECTIONS) {
                    let model = body["model"].as_str().unwrap_or_default().to_string();
                    let key = media.jobs.get(id).map(|g| g.key).unwrap_or_default();
                    media.learn_seconds(&key, &model, seconds.clone());
                    let asked = media.jobs.get(id).and_then(|g| g.asked_seconds());
                    let fitted = seconds.fit(asked.unwrap_or_else(|| media.default_seconds(&model)));
                    if body["duration"].as_f64() != Some(f64::from(fitted)) && charge.free() {
                        corrections += 1;
                        body["duration"] = serde_json::json!(fitted);
                        let note = duration_note(&model, asked, fitted, Some(&seconds));
                        media.jobs.update(id, |g| {
                            g.seconds = Some(fitted);
                            g.note_duration(&note);
                        });
                        continue;
                    }
                }
                if rejection.model_unavailable() && charge.free() && switches < MAX_SWITCHES_VIDEO {
                    let mut wrapped = Body::Json(body.clone());
                    if switch_model(media, id, &mut wrapped, charge).is_some() {
                        if let Body::Json(json) = wrapped {
                            *body = json;
                        }
                        switches += 1;
                        corrections = 0;
                        continue;
                    }
                }
                return Err(format!("{}{}", rejection.explain(), charge.failed_line(&request_id)));
            }
            Sent::Unreached if started.elapsed() < Duration::from_secs(60) => {
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            Sent::Unreached => return Err(NETWORK.into()),
            // 不知道网关收到没有：问到确切答案为止。没收到或已退回才重交，收到了绝不重交（视频的提交结果没法凭请求号取回）。
            Sent::Unknown => match settled(gw, &request_id).await {
                Charge::None | Charge::Refunded => {}
                _ if !resent && media.feature("media_idempotent_retry") => {
                    resent = true;
                    same_again = Some(request_id);
                }
                _ => return Err(gateway::lost(&request_id)),
            },
        }
    }
}

/// 这次交给网关的时长（整秒，网关和上游都只收整秒）。返回秒数，和 Agent 给的时长被改了时要说的话。
/// - Agent 给了时长：只有这把 Key 上网关明确说过做不了，才换成最合适的（宁长不短）；否则照交，不拿配置去猜、不多收钱。
/// - One 来填：按这把 Key 学到的、没有就按配置里写的能做的时长，挑最接近默认时长的。
pub fn fit_duration(media: &Media, key: &str, model: &str, asked: Option<f64>) -> (u32, Option<String>) {
    let want = asked.unwrap_or_else(|| media.default_seconds(model));
    let spec = media.learned_seconds(key, model).or_else(|| asked.is_none().then(|| media.configured_seconds(model)).flatten());
    let fitted = match &spec {
        Some(seconds) => seconds.fit(want),
        None => want.max(1.0).ceil() as u32,
    };
    let note = asked.filter(|&a| a != f64::from(fitted)).map(|_| duration_note(model, asked, fitted, spec.as_ref()));
    (fitted, note)
}

/// 按几秒做的说明。Agent 给了时长：说清楚换成了几秒、按几秒收费、怎么补救；One 填的：只说按几秒做。
fn duration_note(model: &str, asked: Option<f64>, fitted: u32, spec: Option<&Seconds>) -> String {
    let can = spec.map(Seconds::describe).unwrap_or_else(|| "只收整秒".into());
    match asked {
        Some(a) if f64::from(fitted) > a => {
            format!("{model} {can}，按 {fitted} 秒生成、按 {fitted} 秒计费；只要 {} 秒的话，剪掉多出来的部分。", seconds_text(a))
        }
        Some(a) => format!("{model} {can}，按 {fitted} 秒生成；要 {} 秒就分几段生成再接起来。", seconds_text(a)),
        None => format!("{model} {can}，按 {fitted} 秒生成。"),
    }
}

/// 5 → "5"，5.5 → "5.5"。
fn seconds_text(seconds: f64) -> String {
    if seconds.fract() == 0.0 { format!("{}", seconds as i64) } else { format!("{seconds}") }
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

/// 记下这一次扣了多少。还在结算的，过一会儿在后台补上（不耽误交付；查不到时结果里不写费用，不说「暂未确认」）。
async fn record_cost(media: &Arc<Media>, gw: &Gateway, id: &str) -> Charge {
    let Some(request_id) = media.jobs.get(id).map(|g| g.request_id).filter(|r| !r.is_empty()) else { return Charge::Recorded };
    let charge = gw.charge(&request_id).await.unwrap_or(Charge::Pending);
    note_charge(media, id, charge);
    if matches!(charge, Charge::Pending | Charge::Recorded) {
        let (media, id) = (media.clone(), id.to_string());
        tauri::async_runtime::spawn(async move {
            for wait in [30, 120, 600] {
                tokio::time::sleep(Duration::from_secs(wait)).await;
                let Ok(gw) = media.gateway() else { return };
                match gw.charge(&request_id).await {
                    Ok(Charge::Pending | Charge::Recorded) | Err(_) => {}
                    Ok(settled) => return note_charge(&media, &id, settled),
                }
            }
        });
    }
    charge
}

fn note_charge(media: &Media, id: &str, charge: Charge) {
    let (billing, cost) = match charge {
        Charge::Charged(amount) => ("charged", Some(amount)),
        Charge::Covered => ("covered", None),
        Charge::Zero => ("zero", Some(0.0)),
        Charge::Unpriced => ("unpriced", Some(0.0)),
        Charge::Pending | Charge::Recorded => ("pending", None),
        Charge::Refunded => ("refunded", None),
        Charge::None => return,
    };
    media.jobs.update(id, |g| {
        g.billing = Some(billing.into());
        if cost.is_some() {
            g.cost = cost;
        }
    });
}

/// 结果不确定的请求号最后落到哪种扣费状态。扣费记录查不到要持续 2 分钟才算网关没收到（网关先扣费再转发，几秒内就有记录）；
/// 网络一直不通时，半小时后按「可能扣了」处理（宁可请客服核实，也不重复扣）。
async fn settled(gw: &Gateway, request_id: &str) -> Charge {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(30 * 60) {
        tokio::time::sleep(Duration::from_secs(10)).await;
        match gw.charge(request_id).await {
            Ok(Charge::None) if started.elapsed() >= gateway::UNSEEN => return Charge::None,
            Ok(Charge::None) | Err(_) => {}
            Ok(Charge::Pending) => {}
            Ok(other) => return other,
        }
    }
    Charge::Recorded
}

enum Ended {
    Succeeded,
    Failed(Value),
    /// Key 失效或换了：先停下，连回原来的 Key 后接着查。
    Paused,
}

/// 视频任务最多等这么久（网关的任务会过期，正常远用不了这么久）。
const VIDEO_LIMIT: Duration = Duration::from_secs(6 * 60 * 60);

/// 等视频任务结束。间隔从 5 秒逐步拉长到 30 秒；Key 失效（401/403）就停下；网关找不到任务、等太久都当作失败（请客服核实）。
async fn outcome(gw: &Gateway, job: &str) -> Ended {
    let started = Instant::now();
    let mut wait = Duration::from_secs(5);
    loop {
        tokio::time::sleep(wait).await;
        wait = (wait * 3 / 2).min(Duration::from_secs(30));
        if started.elapsed() > VIDEO_LIMIT {
            let lost = format!("视频任务 {job} 等了很久还没有结果，请用户凭任务号联系 PonteX 客服核实，不要重新生成");
            return Ended::Failed(serde_json::json!({ "error": { "message": lost } }));
        }
        let Ok(response) = gw.get(&format!("/v1/videos/{job}"), 30).await else { continue };
        match response.status().as_u16() {
            401 | 403 => return Ended::Paused,
            404 => {
                let lost = format!("网关找不到视频任务 {job}，请用户凭任务号联系 PonteX 客服");
                return Ended::Failed(serde_json::json!({ "error": { "message": lost } }));
            }
            _ => {}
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
    let money = match view["usage"]["refunded"].as_bool() {
        Some(true) => "费用已自动退回。",
        _ => "",
    };
    format!("{why}。{money}可以调整描述后重试。")
}

/// One 重开后接着等之前交上去的视频。
async fn poll(media: &Arc<Media>, gw: &Gateway, id: &str, job: &str) -> Result<(), String> {
    match outcome(gw, job).await {
        Ended::Succeeded => save_video(media, gw, id, job).await,
        Ended::Paused => {
            pause(media, id);
            Ok(())
        }
        Ended::Failed(view) => Err(failure(&view)),
    }
}

async fn save_video(media: &Arc<Media>, gw: &Gateway, id: &str, job: &str) -> Result<(), String> {
    record_cost(media, gw, id).await;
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

    fn video(params: Value) -> Generation {
        Generation::new(Kind::Video, "/v1/videos", "m".into(), "p".into(), params, Path::new("/tmp"))
    }

    #[test]
    fn a_resumed_generation_drops_the_paused_note() {
        let mut g = video(Value::Null);
        g.add_note("按 8 秒生成。");
        g.paused = true;
        g.add_note(PAUSED);
        g.resume();
        assert!(!g.paused);
        assert_eq!(g.note.as_deref(), Some("按 8 秒生成。"));
        // 只有暂停那一句：接着做之后就没有「注意」了。
        let mut only = video(Value::Null);
        only.paused = true;
        only.add_note(PAUSED);
        only.resume();
        assert_eq!(only.note, None);
    }

    #[test]
    fn zero_or_negative_durations_count_as_not_given() {
        for d in [0.0, -3.0] {
            assert_eq!(video(serde_json::json!({ "duration": d })).asked_seconds(), None, "{d}");
        }
        assert_eq!(video(serde_json::json!({ "duration": 6 })).asked_seconds(), Some(6.0));
        assert_eq!(video(serde_json::json!({})).asked_seconds(), None);
    }

    #[test]
    fn an_empty_result_says_what_was_really_charged() {
        assert_eq!(empty_charge(Charge::None, "r"), "没有扣费。");
        assert_eq!(empty_charge(Charge::Refunded, "r"), "费用已自动退回。");
        let charged = empty_charge(Charge::Charged(0.0571), "one-media-x");
        assert!(charged.starts_with("这次扣了 ◆0.0571") && charged.contains("one-media-x"), "{charged}");
        // 查不到、还在结算：不能说成没扣。
        assert!(!empty_charge(Charge::Pending, "r").contains("没有扣费"));
        assert!(!empty_charge(Charge::Recorded, "r").contains("没有扣费"));
    }

    #[test]
    fn reference_images_are_written_the_way_each_endpoint_reads_them() {
        let mut body = serde_json::json!({ "model": "m", "images": [{ "image_url": "data:image/png;base64,AA" }, { "image_url": "https://x/y.png" }] });
        place_refs(&mut body, GENERATIONS);
        assert!(body.get("images").is_none());
        assert_eq!(body["input_references"][1], serde_json::json!({ "type": "image_url", "image_url": { "url": "https://x/y.png" } }));
        place_refs(&mut body, EDITS);
        assert!(body.get("input_references").is_none());
        assert_eq!(body["images"][0], serde_json::json!({ "image_url": "data:image/png;base64,AA" }));
        // 没有参考图的不加字段。
        let mut plain = serde_json::json!({ "model": "m" });
        place_refs(&mut plain, GENERATIONS);
        assert_eq!(plain, serde_json::json!({ "model": "m" }));
    }

    #[test]
    fn switching_endpoints_refuses_masks_and_oversized_bodies() {
        let mut masked = serde_json::json!({ "images": [{ "image_url": "https://x" }], "mask": "https://m" });
        assert!(to_generations(&mut masked).unwrap_err().contains("mask"));
        let big = format!("data:image/png;base64,{}", "A".repeat(GENERATIONS_LIMIT));
        let mut oversized = serde_json::json!({ "images": [{ "image_url": big }] });
        assert!(to_generations(&mut oversized).unwrap_err().contains("16 MB"));
        let mut fine = serde_json::json!({ "images": [{ "image_url": "https://x" }] });
        assert!(to_generations(&mut fine).is_ok());
        assert!(fine.get("input_references").is_some());
    }

    #[test]
    fn a_different_image_shape_is_pointed_out() {
        assert!(size_note("1024x1024", "1199x1312").unwrap().contains("1199x1312"));
        assert_eq!(size_note("1024x1024", "1024x1024"), None);
        assert_eq!(size_note("1024x1024", "2048x2048"), None);
        assert_eq!(size_note("1536x1024", "1530x1020"), None);
        assert_eq!(size_note("auto", "1199x1312"), None);
    }

    #[test]
    fn a_duration_the_agent_gave_is_only_changed_when_the_gateway_said_so() {
        assert_eq!(seconds_text(5.0), "5");
        let veo = Seconds { options: vec![8], ..Seconds::default() };
        let note = duration_note("google/veo-3.1-lite", Some(5.0), 8, Some(&veo));
        assert!(note.contains("按 8 秒生成、按 8 秒计费") && note.contains("剪掉"), "{note}");
        let omni = Seconds { min: Some(3), max: Some(15), ..Seconds::default() };
        assert!(duration_note("omni", Some(20.0), 15, Some(&omni)).contains("分几段"));
    }

    #[test]
    fn notes_add_up() {
        let dir = tempfile::tempdir().unwrap();
        let mut g = Generation::new(Kind::Video, "", "m".into(), "p".into(), Value::Null, dir.path());
        g.add_note("一。");
        g.add_note("二。");
        assert_eq!(g.note.as_deref(), Some("一。二。"));
    }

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
    fn audio_types_follow_the_bytes() {
        assert_eq!(audio_ext(b"ID3\x04rest", ""), "mp3");
        assert_eq!(audio_ext(&[0xFF, 0xFB, 0x90], ""), "mp3");
        assert_eq!(audio_ext(b"RIFF\0\0\0\0WAVEfmt ", ""), "wav");
        assert_eq!(audio_ext(b"fLaC", ""), "flac");
        assert_eq!(audio_ext(b"OggS", "audio/opus"), "opus");
        assert_eq!(audio_ext(b"\0\0\0\x20ftypM4A ", ""), "m4a");
        assert_eq!(audio_ext(b"\x01\x02", "audio/mpeg"), "mp3");
        assert_eq!(audio_ext(b"\x01\x02", "audio/pcm"), "pcm");
        let wav = wav_from_pcm(&[0, 0, 1, 0], 24_000);
        assert_eq!(&wav[..4], b"RIFF");
        assert_eq!(wav.len(), 48);
        assert_eq!(audio_ext(&wav, ""), "wav");
    }

    #[test]
    fn music_streams_are_put_back_together() {
        let song = b"ID3 fake song bytes";
        // 网关把整段 base64 切成几片发，按顺序拼起来再解码；歌词或「纯音乐」标记在 content 里。
        let whole = base64::engine::general_purpose::STANDARD.encode(song);
        let (first, second) = whole.split_at(8);
        let event = |delta: String| format!("data: {{\"choices\":[{{\"delta\":{delta}}}]}}\n\n");
        let stream = [
            event("{\"content\":\"<instrumental>\"}".into()),
            event(format!("{{\"audio\":{{\"data\":\"{first}\"}}}}")),
            event(format!("{{\"audio\":{{\"data\":\"{second}\"}}}}")),
            "data: [DONE]\n\n".into(),
        ]
        .concat();
        let (audio, words) = read_stream(stream.as_bytes()).unwrap();
        assert_eq!(audio, song);
        assert_eq!(words, "<instrumental>");
        assert!(read_stream(event("{\"content\":\"hi\"}".into()).as_bytes()).is_none());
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
        gone["kind"] = "hologram".into();
        let parsed: Vec<Generation> = [gone, ok].into_iter().filter_map(|r| serde_json::from_value(r).ok()).collect();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, Kind::Image);
    }
}
