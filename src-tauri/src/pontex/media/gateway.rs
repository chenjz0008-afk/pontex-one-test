//! 用已连接的 Key 调网关现有的媒体接口：`/v1/models`、`/v1/images/*`、`/v1/videos`、`/v1/audio/*`、
//! 音乐模型走的 `/v1/chat/completions`，以及 `/v1/results/{请求号}`（断线取件）、`/v1/usage/{请求号}`（有没有扣费）。
//!
//! 付费请求从不盲目重发：请求号由我们先定好再发；结果不确定时先查网关认不认这个请求号。

use std::time::{Duration, Instant};

use reqwest::{Response, StatusCode};
use serde_json::Value;

use super::super::consts::api_origin;
use super::super::key::Secret;
use super::super::upstream;
use super::policy::Seconds;

pub const NOT_CONNECTED: &str = "PonteX One 还没有连接 Key：请用户打开 PonteX One 连接后再试。";
const NETWORK: &str = "连不上 PonteX，这次没有发出去，没有扣费。请检查网络后再试。";

pub struct Gateway {
    client: reqwest::Client,
    origin: String,
    key: Secret,
}

/// 一次付费请求发出去之后的三种结局。
pub enum Sent {
    Reply(Response),
    /// 没连上：网关一定没收到，可以直接重发。
    Unreached,
    /// 发出去了但没等到回复：网关可能已经受理。
    Unknown,
}

/// 网关回的原样内容：同步媒体的回复，或凭请求号取回的暂存（取回的与原回复逐字节相同）。
pub struct Payload {
    pub bytes: Vec<u8>,
    pub content_type: String,
}

impl Payload {
    pub async fn read(response: Response) -> Result<Self, String> {
        let content_type = super::super::key::header(&response, "content-type").unwrap_or_default();
        let bytes = response.bytes().await.map_err(|_| NETWORK.to_string())?.to_vec();
        Ok(Self { bytes, content_type })
    }

    pub fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.bytes).ok()
    }
}

/// 凭请求号找结果。
pub enum Pickup {
    Ready(Payload),
    /// 网关没收到这个请求，也没扣费：可以重交。
    NotReceived,
    /// 没生成成功，费用已自动退回。
    Refunded,
    /// 扣着费、却取不回结果：请客服核实，绝不重交。
    Lost,
}

/// 一次请求的请求体：JSON，或上传文件用的表单（转写）。
#[derive(Clone)]
pub enum Body {
    Json(Value),
    Form { bytes: Vec<u8>, content_type: String },
}

impl Body {
    /// JSON 请求体里的某个字段（表单没有）。
    pub fn json_mut(&mut self) -> Option<&mut Value> {
        match self {
            Body::Json(value) => Some(value),
            Body::Form { .. } => None,
        }
    }
}

/// 上传文件用的 `multipart/form-data`。依赖里的 reqwest 没开 multipart，自己拼。
pub struct Form {
    boundary: String,
    bytes: Vec<u8>,
}

impl Form {
    pub fn new() -> Self {
        Self { boundary: format!("pontex-{}", uuid::Uuid::new_v4().simple()), bytes: Vec::new() }
    }

    pub fn text(mut self, name: &str, value: &str) -> Self {
        self.part(name, None, None);
        self.bytes.extend_from_slice(value.as_bytes());
        self.bytes.extend_from_slice(b"\r\n");
        self
    }

    pub fn file(mut self, name: &str, filename: &str, mime: &str, data: &[u8]) -> Self {
        self.part(name, Some(filename), Some(mime));
        self.bytes.extend_from_slice(data);
        self.bytes.extend_from_slice(b"\r\n");
        self
    }

    fn part(&mut self, name: &str, filename: Option<&str>, mime: Option<&str>) {
        // 文件名只用来让网关认格式：非 ASCII 的换掉，免得各家对编码的认法不一。
        let file = filename
            .map(|f| {
                let safe: String = f.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' }).collect();
                format!("; filename=\"{safe}\"")
            })
            .unwrap_or_default();
        let head = format!("--{}\r\nContent-Disposition: form-data; name=\"{name}\"{file}\r\n", self.boundary);
        self.bytes.extend_from_slice(head.as_bytes());
        if let Some(mime) = mime {
            self.bytes.extend_from_slice(format!("Content-Type: {mime}\r\n").as_bytes());
        }
        self.bytes.extend_from_slice(b"\r\n");
    }

    pub fn finish(mut self) -> Body {
        self.bytes.extend_from_slice(format!("--{}--\r\n", self.boundary).as_bytes());
        Body::Form { content_type: format!("multipart/form-data; boundary={}", self.boundary), bytes: self.bytes }
    }
}

/// 请求号：前缀让中台能统计 One 媒体 MCP 发出的请求（不超过网关的 64 字节）。
pub fn new_request_id() -> String {
    format!("one-media-{}", uuid::Uuid::new_v4().simple())
}

impl Gateway {
    pub fn new(key: Secret) -> Result<Self, String> {
        let origin = api_origin();
        let client = upstream::http(&origin).map_err(|_| NETWORK.to_string())?;
        Ok(Self { client, origin, key })
    }

    /// 这把 Key 的指纹（见 [`Secret::fingerprint`]）：按 Key 记东西时用。
    pub fn key_id(&self) -> String {
        self.key.fingerprint()
    }

    pub async fn get(&self, path: &str, timeout: u64) -> Result<Response, String> {
        let request = self.client.get(format!("{}{path}", self.origin)).bearer_auth(self.key.expose()).timeout(Duration::from_secs(timeout));
        super::super::key::send(request).await.map_err(|_| NETWORK.to_string())
    }

    pub async fn post(&self, path: &str, body: &Value, request_id: &str, timeout: u64) -> Sent {
        self.send(path, &Body::Json(body.clone()), request_id, timeout).await
    }

    pub async fn send(&self, path: &str, body: &Body, request_id: &str, timeout: u64) -> Sent {
        let request = self
            .client
            .post(format!("{}{path}", self.origin))
            .bearer_auth(self.key.expose())
            .header("X-Pontex-Request-Id", request_id)
            .timeout(Duration::from_secs(timeout));
        let request = match body {
            Body::Json(value) => request.json(value),
            Body::Form { bytes, content_type } => request.header("content-type", content_type).body(bytes.clone()),
        };
        let sent = super::super::key::send(request).await;
        match sent {
            Ok(response) => Sent::Reply(response),
            Err(error) if error.is_connect() => Sent::Unreached,
            Err(_) => Sent::Unknown,
        }
    }

    /// 这把 Key 能用的模型（目录原样的顺序）。不带价格和标签，生成时用（小、快）。
    pub async fn models(&self) -> Result<Vec<Model>, String> {
        let response = self.get("/v1/models", 20).await?;
        if !response.status().is_success() {
            return Err(explain(response).await);
        }
        let body: Value = response.json().await.map_err(|_| NETWORK.to_string())?;
        Ok(Self::parse(&body))
    }

    /// 带价格和能力标签的目录，原样（`include=pricing,tags`，不花钱）。给人和 Agent 挑型号时用。
    /// 网关不认 `include` 时（老环境）退回不带的那份：照样能列，只是没有价格。
    pub async fn catalog(&self) -> Result<Value, String> {
        let mut response = self.get("/v1/models?include=pricing,tags", 30).await?;
        if response.status() == StatusCode::BAD_REQUEST {
            response = self.get("/v1/models", 20).await?;
        }
        if !response.status().is_success() {
            return Err(explain(response).await);
        }
        response.json().await.map_err(|_| NETWORK.to_string())
    }

    pub fn parse(catalog: &Value) -> Vec<Model> {
        catalog["data"].as_array().into_iter().flatten().filter_map(Model::from_json).collect()
    }

    /// 目录里这个型号的详情（`/v1/models/{id}`）：查不到时 `None`。
    pub async fn model(&self, model: &str) -> Option<Value> {
        let response = self.get(&format!("/v1/models/{model}"), 20).await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        response.json().await.ok()
    }

    /// 目录里这个配音型号的默认音色（文档：必须写音色的型号带 `default_voice`）；没有时 `None`。
    pub async fn default_voice(&self, model: &str) -> Option<String> {
        let body = self.model(model).await?;
        body["default_voice"].as_str().filter(|v| !v.is_empty()).map(str::to_string)
    }

    /// 网关对这个请求号记的扣费状态（`/v1/usage/{请求号}`）。判断钱只看这里的 `status`，不看 `outcome`。
    pub async fn charge(&self, request_id: &str) -> Result<Charge, String> {
        let response = self.get(&format!("/v1/usage/{request_id}"), 20).await?;
        match response.status() {
            StatusCode::NOT_FOUND => Ok(Charge::None),
            status if status.is_success() => {
                let body: Value = response.json().await.map_err(|_| NETWORK.to_string())?;
                Ok(Charge::from_usage(&body))
            }
            _ => Err(explain(response).await),
        }
    }

    /// 一次没成的请求最后的扣费状态。上游出错时网关先扣后退：刚失败时可能还看得到「已扣」，隔一会儿再看，
    /// 最多看 4 次（约 6 秒）；扣费前就拒的（没有记录）第一次就确定。
    pub async fn charge_after_failure(&self, request_id: &str, rejection: &Rejection) -> Charge {
        if rejection.before_charge() {
            return Charge::None;
        }
        let mut last = Charge::Recorded;
        for attempt in 0..4 {
            match self.charge(request_id).await {
                Ok(charge) if charge.free() => return charge,
                Ok(charge) => last = charge,
                Err(_) => {}
            }
            if attempt < 3 {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
        last
    }

    /// 同步生成（图片、配音、音乐、转写）结果不确定时，凭请求号取回（网关在客户端断开后照常生成并暂存 24 小时）。
    ///
    /// 只有「取件 404、扣费记录也查不到」持续 [`UNSEEN`] 才算网关没收到：网关先扣费再转发，扣费记录在收到请求后几秒内就有。
    pub async fn pickup(&self, request_id: &str) -> Pickup {
        let started = Instant::now();
        while started.elapsed() < PICKUP_LIMIT {
            let mut wait = Duration::from_secs(5);
            if let Ok(response) = self.get(&format!("/v1/results/{request_id}"), 60).await {
                match response.status() {
                    StatusCode::OK => {
                        if let Ok(payload) = Payload::read(response).await {
                            return Pickup::Ready(payload);
                        }
                    }
                    StatusCode::ACCEPTED => wait = retry_after(&response).unwrap_or(wait),
                    StatusCode::NOT_FOUND => match self.charge(request_id).await {
                        Ok(Charge::None) if started.elapsed() >= UNSEEN => return Pickup::NotReceived,
                        Ok(Charge::Refunded) => return Pickup::Refunded,
                        // 扣着费、却没有暂存：等一会儿再看（还在生成）；太久了就请客服核实，绝不重发。
                        Ok(Charge::Charged(_) | Charge::Pending | Charge::Covered) if started.elapsed() > LOST_AFTER => {
                            return Pickup::Lost;
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
            tokio::time::sleep(wait).await;
        }
        Pickup::Lost
    }
}

/// 取件和扣费记录都查不到这么久，才算网关没收到。
pub const UNSEEN: Duration = Duration::from_secs(120);
/// 扣着费、取不到件这么久，就请客服核实。
const LOST_AFTER: Duration = Duration::from_secs(5 * 60);
/// 一次取件最多等这么久。
const PICKUP_LIMIT: Duration = Duration::from_secs(30 * 60);

/// 回复里 `Retry-After` 说的秒数（限制在 2 到 120 秒）。
pub fn retry_after(response: &Response) -> Option<Duration> {
    let seconds = response.headers().get("retry-after")?.to_str().ok()?.trim().parse::<u64>().ok()?;
    Some(Duration::from_secs(seconds.clamp(2, 120)))
}

/// 目录里的一个模型。
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub id: String,
    pub modality: String,
    /// 给人看的名字（目录的 `display_name`），没有时用 id。
    pub name: String,
    pub aliases: Vec<String>,
    /// 这把 Key 现在付的单价，一句话（「◆0.08/张」）。目录带了 `pricing` 才有（见 [`Gateway::catalog`]）。
    pub price: Option<String>,
    /// 能力标签（`tools`、`image`、`structured_output`……）。目录带了 `tags` 才有。
    pub tags: Vec<String>,
}

impl Model {
    pub fn from_json(m: &Value) -> Option<Self> {
        let id = m["id"].as_str()?.to_string();
        let modality = m["modality"].as_str()?.to_string();
        let name = m["display_name"].as_str().filter(|n| !n.trim().is_empty()).unwrap_or(&id).to_string();
        let aliases = m["aliases"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(str::to_string)).collect();
        let price = super::super::api::price::Offer::first(&m["pricing"]).and_then(|offer| offer.short(&modality));
        let tags = m["tags"].as_array().into_iter().flatten().filter_map(|t| t.as_str().map(str::to_string)).collect();
        Some(Self { id, modality, name, aliases, price, tags })
    }

    pub fn has(&self, tag: &str) -> bool {
        self.tags.iter().any(|t| t == tag)
    }

    /// 写的是它的 id 或别名（不分大小写）。
    pub fn answers_to(&self, written: &str) -> bool {
        let written = written.trim();
        self.id.eq_ignore_ascii_case(written) || self.aliases.iter().any(|a| a.eq_ignore_ascii_case(written))
    }
}

/// 一个请求号在网关的扣费状态（`/v1/usage` 的 `status`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Charge {
    /// 网关没有这个请求号的记录：没收到，或在扣费前就拒了。
    None,
    Charged(f64),
    Pending,
    /// 用的套餐额度。
    Covered,
    Zero,
    Refunded,
    /// 没有定价，没扣钱。
    Unpriced,
    /// 网关记了，但不是上面任何一种（比如以后新增的状态）：当作可能扣了。
    Recorded,
}

impl Charge {
    pub fn from_usage(body: &Value) -> Self {
        let amount = |key: &str| body[key].as_f64().or_else(|| body[key].as_str().and_then(|s| s.parse().ok()));
        match body["status"].as_str().unwrap_or_default() {
            "charged" => Charge::Charged(amount("charged_amount").unwrap_or(0.0) + amount("tool_charged_amount").unwrap_or(0.0)),
            "pending" => Charge::Pending,
            "covered" => Charge::Covered,
            "zero" => Charge::Zero,
            "refunded" => Charge::Refunded,
            "unpriced" => Charge::Unpriced,
            _ => Charge::Recorded,
        }
    }

    /// 确定没有花用户的钱（可以放心重交、换型号）。
    pub fn free(self) -> bool {
        matches!(self, Charge::None | Charge::Refunded | Charge::Zero | Charge::Unpriced)
    }

    /// 没成的那一次，钱怎么样了：一句话。
    pub fn failed_line(self, request_id: &str) -> String {
        match self {
            Charge::None | Charge::Zero | Charge::Unpriced => "没有扣费。".into(),
            Charge::Refunded => "费用已自动退回。".into(),
            Charge::Covered => "用的是套餐额度，没有另外扣费。".into(),
            Charge::Charged(amount) => format!(
                "这次已扣 ◆{}：请用户凭请求号 {request_id} 联系 PonteX 客服核实，不要原样重试。",
                super::handlers::money(amount)
            ),
            Charge::Pending | Charge::Recorded => {
                format!("费用正在结算：没生成成功会自动退回；有疑问凭请求号 {request_id} 联系 PonteX 客服。不要原样重试。")
            }
        }
    }
}

/// 网关的一次拒绝：状态码、原因（`X-Pontex-Reason`，没有时看 `error.code`）、原话，
/// 以及中台 R9 上线后才有的「哪个参数」（`error.param`）和「能用的值」（`error.allowed`）。
pub struct Rejection {
    pub status: u16,
    pub reason: String,
    pub message: String,
    pub param: Option<String>,
    pub allowed: Value,
}

impl Rejection {
    pub async fn read(response: Response) -> Self {
        let status = response.status().as_u16();
        let header = reason(&response);
        let body = response.json::<Value>().await.unwrap_or_default();
        Self::from_parts(status, header, &body)
    }

    pub fn from_parts(status: u16, header: Option<String>, body: &Value) -> Self {
        let error = &body["error"];
        let text = |v: &Value| v.as_str().map(str::to_string).filter(|s| !s.is_empty());
        Self {
            status,
            reason: header.filter(|r| !r.is_empty()).or_else(|| text(&error["code"])).unwrap_or_default(),
            message: text(&error["message"]).unwrap_or_default(),
            param: text(&error["param"]),
            allowed: error["allowed"].clone(),
        }
    }

    /// 网关说这个型号做不了要的时长：读出它能做的。先看原因码和 `allowed`（R9），没有就看英文原话。
    pub fn seconds(&self) -> Option<Seconds> {
        if self.status != 400 {
            return None;
        }
        if self.reason == "DURATION_UNSUPPORTED" {
            if let Some(seconds) = Seconds::from_spec(&self.allowed) {
                return Some(seconds);
            }
        }
        Seconds::from_rejection(&self.message)
    }

    /// 这个型号不走这个接口（参考图该走出图接口）。
    pub fn wrong_endpoint(&self) -> bool {
        self.reason == "ENDPOINT_NOT_SUPPORTED_FOR_MODEL"
    }

    /// 「这个型号这会儿用不了」：跟随推荐时可以改用备选。
    pub fn model_unavailable(&self) -> bool {
        matches!(self.reason.as_str(), "MODEL_NOT_AVAILABLE" | "ENDPOINT_NOT_SUPPORTED_FOR_MODEL" | "IMAGE_INPUT_UNSUPPORTED")
            || self.status >= 500
    }

    /// Key 不对、没权限、余额不够：认 Key、扣费之前就拒了，一定没扣钱，也不用拿这把 Key 去查。
    pub fn before_charge(&self) -> bool {
        matches!(self.status, 401..=403)
    }

    /// 网关这边的故障（上游出错、暂时不可用）：钱要另外查。
    pub fn server_side(&self) -> bool {
        self.status >= 500
    }

    // 下面几个还得看英文原话：网关暂时没有专用的原因码（已提给中台，需求 R9）。都集中在这里，有了原因码就改这里。

    /// 扣费前的预检说这个模型不出声音（只出无声）。
    pub fn no_audio(&self) -> bool {
        self.status == 400 && self.message.contains("does not generate audio")
    }

    /// 扣费前的预检说这个模型只出带声音的。
    pub fn audio_only(&self) -> bool {
        self.status == 400 && self.message.contains("always generates audio")
    }

    /// 这个型号不认请求里的音频格式（扣费前就拒了）。
    pub fn format_unsupported(&self) -> bool {
        self.reason == "AUDIO_FORMAT_UNSUPPORTED" || (self.status == 400 && self.message.contains("response_format"))
    }

    /// 出图的尺寸、画质这个型号不收（扣费前就拒了）：回请求里该拿掉的字段。
    pub fn unsupported_image_field(&self) -> Option<&'static str> {
        match self.reason.as_str() {
            "IMAGE_SIZE_UNSUPPORTED" => Some("size"),
            "QUALITY_UNSUPPORTED" => Some("quality"),
            _ => None,
        }
    }

    /// 网关说这个视频型号的某个参数只收哪几个值（`field "resolution" must be one of 720p, 1080p for this model`、
    /// `field "aspect_ratio" must be 16:9 or 9:16`，线上原文）：回字段名和能用的值。
    pub fn allowed_values(&self) -> Option<(&'static str, Vec<String>)> {
        if self.status != 400 {
            return None;
        }
        // 中台 R9：原因码 + 能用的值，不靠英文原话。
        let coded = match self.reason.as_str() {
            "RESOLUTION_UNSUPPORTED" => Some("resolution"),
            "ASPECT_RATIO_UNSUPPORTED" => Some("aspect_ratio"),
            _ => None,
        };
        if let Some(field) = coded {
            let values: Vec<String> = self.allowed.as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
            if !values.is_empty() {
                return Some((field, values));
            }
        }
        let pattern = regex::Regex::new(r#"field "(resolution|aspect_ratio)" must be (?:one of )?(.+?)(?: for this model)?$"#).ok()?;
        let found = pattern.captures(self.message.trim())?;
        let field = if &found[1] == "resolution" { "resolution" } else { "aspect_ratio" };
        let values: Vec<String> = found[2].split([',']).flat_map(|p| p.split(" or ")).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()).collect();
        (!values.is_empty()).then_some((field, values))
    }

    /// 把拒绝说成 Agent 能照着做的话。钱的事不在这里说：调用方按 [`Charge`] 另说。
    pub fn explain(&self) -> String {
        let message = &self.message;
        match (self.status, self.reason.as_str()) {
            (_, "CONTENT_BLOCKED") => "内容审核没有通过。换一种描述再试，不要原样重试。".into(),
            (_, "INSUFFICIENT_BALANCE" | "WALLET_FROZEN" | "MEMBER_QUOTA_EXCEEDED" | "PERIOD_LIMIT_EXCEEDED") => {
                "账户额度不足，这次没有生成。请用户在 PonteX 控制台充值或调整额度后再试。".into()
            }
            (401, _) => "PonteX One 里的 Key 已失效：请用户在 PonteX One 里重新连接。".into(),
            (403, _) => "这把 Key 没有权限用这个模型：用 pontex_list_models 看能用的，或请管理员在控制台调整这把 Key。".into(),
            (_, "MODEL_NOT_FOUND" | "MODEL_NOT_AVAILABLE" | "MODEL_AMBIGUOUS") => {
                "这个模型现在不能用：用 pontex_list_models 看可用的模型，换一个再试。".into()
            }
            (_, "ENDPOINT_NOT_SUPPORTED_FOR_MODEL" | "IMAGE_INPUT_UNSUPPORTED") => {
                format!("这个模型不支持这样用（{message}）：用 pontex_list_models 换一个模型再试。")
            }
            (_, "AUDIO_UNSUPPORTED_MEDIA" | "AUDIO_DURATION_MISMATCH") => {
                "音频文件读不出来。转成 wav、mp3、m4a 或 flac 的标准文件再试。".into()
            }
            (_, "AUDIO_TOO_LONG") => format!("音频太长：{message}。切成几段再分别转写。"),
            (413, _) => "文件太大：参考图、首帧建议 1 MB 以内；要转写的音频切成几段再传。".into(),
            (429, _) => "现在请求太多，稍等一会儿再试。".into(),
            (400..=499, _) => format!("网关没有接受这些参数：{message}。按提示调整后再试。"),
            _ => "PonteX 这会儿没能生成，稍后再试。".into(),
        }
    }
}

/// 上游因为声音拒绝了这个视频任务，而且已经全额退回（没退的不重做，免得多收）。还得看英文原话，理由同 [`Rejection::no_audio`]。
pub fn refused_audio(view: &Value) -> bool {
    view["usage"]["refunded"].as_bool() == Some(true)
        && view["error"]["message"].as_str().is_some_and(|m| m.to_ascii_lowercase().contains("audio"))
}

pub fn lost(request_id: &str) -> String {
    format!("PonteX 已经受理，但结果没能取回。请用户凭请求号 {request_id} 联系 PonteX 客服处理，不要重新生成。")
}

pub fn reason(response: &Response) -> Option<String> {
    super::super::key::header(response, "x-pontex-reason")
}

/// 把网关的拒绝说成 Agent 能照着做的话。
pub async fn explain(response: Response) -> String {
    Rejection::read(response).await.explain()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rejection(status: u16, reason: &str, message: &str) -> Rejection {
        Rejection { status, reason: reason.into(), message: message.into(), param: None, allowed: Value::Null }
    }

    #[test]
    fn reason_codes_are_read_first_and_english_is_the_fallback() {
        // 中台 R9 上线后：原因码 + 能用的值，不看英文原话。
        let coded = Rejection::from_parts(400, None, &json!({ "error": { "code": "DURATION_UNSUPPORTED", "param": "duration", "allowed": { "options": [4, 6, 8] }, "message": "随便怎么写" } }));
        assert_eq!(coded.reason, "DURATION_UNSUPPORTED");
        assert_eq!(coded.param.as_deref(), Some("duration"));
        assert_eq!(coded.seconds().unwrap().options, [4, 6, 8]);
        let range = Rejection::from_parts(400, None, &json!({ "error": { "code": "DURATION_UNSUPPORTED", "allowed": { "min": 3, "max": 15 } } }));
        assert_eq!((range.seconds().unwrap().min, range.seconds().unwrap().max), (Some(3), Some(15)));
        let res = Rejection::from_parts(400, None, &json!({ "error": { "code": "RESOLUTION_UNSUPPORTED", "allowed": ["720p", "1080p"], "message": "改过的文案" } }));
        assert_eq!(res.allowed_values(), Some(("resolution", vec!["720p".to_string(), "1080p".to_string()])));
        // 头里的原因优先于 body 里的 code。
        let header = Rejection::from_parts(400, Some("QUALITY_UNSUPPORTED".into()), &json!({ "error": { "code": "OTHER" } }));
        assert_eq!(header.unsupported_image_field(), Some("quality"));
        // 现在线上的样子：没有原因码，照旧读英文原话。
        let today = Rejection::from_parts(400, Some("INVALID_REQUEST".into()), &json!({ "error": { "message": "field \"duration\" must be 8 seconds for this model" } }));
        assert_eq!(today.seconds().unwrap().options, [8]);
        let aspect = Rejection::from_parts(400, None, &json!({ "error": { "message": "field \"aspect_ratio\" must be 16:9 or 9:16" } }));
        assert_eq!(aspect.allowed_values(), Some(("aspect_ratio", vec!["16:9".to_string(), "9:16".to_string()])));
        // 原因码对、但没给能用的值：退回英文原话，不瞎猜。
        let bare = Rejection::from_parts(400, None, &json!({ "error": { "code": "DURATION_UNSUPPORTED", "message": "Supported durations: 4, 6, 8s" } }));
        assert_eq!(bare.seconds().unwrap().options, [4, 6, 8]);
        // 不是 400：不当参数问题处理。
        assert!(Rejection::from_parts(503, None, &json!({ "error": { "code": "DURATION_UNSUPPORTED", "allowed": [8] } })).seconds().is_none());
    }

    #[test]
    fn money_is_read_only_from_the_status() {
        // 已退回的记录 outcome 仍是 success：只看 status。
        let refunded = json!({ "status": "refunded", "outcome": "success", "charged_amount": "0.12" });
        assert_eq!(Charge::from_usage(&refunded), Charge::Refunded);
        assert_eq!(Charge::from_usage(&json!({ "status": "charged", "charged_amount": "0.12", "tool_charged_amount": 0.01 })), Charge::Charged(0.13));
        assert_eq!(Charge::from_usage(&json!({ "status": "something-new" })), Charge::Recorded);
        assert!(Charge::None.free() && Charge::Refunded.free());
        assert!(!Charge::Pending.free() && !Charge::Recorded.free() && !Charge::Charged(0.1).free() && !Charge::Covered.free());
        assert!(Charge::Charged(0.1).failed_line("one-x").contains("one-x"));
        assert!(!Charge::Pending.failed_line("one-x").contains("没有扣费"));
    }

    #[test]
    fn key_and_balance_rejections_are_known_to_be_free() {
        // Key 不对、没权限、余额不够：扣费前就拒了。不拿这把 Key 去查（查也查不到），直接说没扣费。
        for status in [401, 402, 403] {
            assert!(Rejection::from_parts(status, None, &json!({})).before_charge(), "{status}");
        }
        for status in [400, 404, 413, 422, 429, 500, 503] {
            assert!(!Rejection::from_parts(status, None, &json!({})).before_charge(), "{status}");
        }
        let gateway = Gateway::new(super::super::super::key::parse("px-test-key-0000").unwrap()).unwrap();
        let rejection = Rejection::from_parts(401, None, &json!({}));
        let charge = tokio::runtime::Runtime::new().unwrap().block_on(gateway.charge_after_failure("one-x", &rejection));
        assert_eq!(charge, Charge::None);
        assert_eq!(charge.failed_line("one-x"), "没有扣费。");
    }

    #[test]
    fn rejections_never_promise_anything_about_money() {
        for (status, reason) in [(400, ""), (500, "UPSTREAM_ERROR"), (503, ""), (413, ""), (400, "CONTENT_BLOCKED")] {
            let text = rejection(status, reason, "x").explain();
            assert!(!text.contains("不收费") && !text.contains("没有扣费"), "{text}");
        }
    }

    #[test]
    fn which_rejections_mean_the_model_is_out_right_now() {
        assert!(rejection(400, "ENDPOINT_NOT_SUPPORTED_FOR_MODEL", "").wrong_endpoint());
        assert!(rejection(400, "MODEL_NOT_AVAILABLE", "").model_unavailable());
        assert!(rejection(502, "UPSTREAM_ERROR", "").model_unavailable());
        assert!(!rejection(400, "CONTENT_BLOCKED", "").model_unavailable());
        assert!(!rejection(400, "INVALID_REQUEST", "").model_unavailable());
        assert!(!rejection(429, "RATE_LIMITED", "").model_unavailable());
    }

    #[test]
    fn models_answer_to_their_aliases() {
        let omni = Model::from_json(&json!({ "id": "google/gemini-omni-1.2-flash", "modality": "video", "aliases": ["omni-1.2-flash"], "display_name": "Omni" })).unwrap();
        assert!(omni.answers_to("omni-1.2-flash") && omni.answers_to("Google/Gemini-Omni-1.2-Flash"));
        assert!(!omni.answers_to("omni"));
        assert_eq!(omni.name, "Omni");
        let bare = Model::from_json(&json!({ "id": "a/b", "modality": "image" })).unwrap();
        assert_eq!(bare.name, "a/b");
        assert_eq!(bare.price, None);
        let priced = Model::from_json(&json!({ "id": "a/c", "modality": "image", "tags": ["image"], "pricing": [{ "metering": "image", "multiplier": "1.000000", "price": { "unit": "0.005" } }] })).unwrap();
        assert_eq!(priced.price.as_deref(), Some("◆0.005/张"));
        assert!(priced.has("image") && !priced.has("file"));
        assert!(Model::from_json(&json!({ "id": "a/b" })).is_none());
    }
}
