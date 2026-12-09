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

pub const NOT_CONNECTED: &str = "PonteX One 还没有连接 Key：请用户打开 PonteX One 连接后再试。";
const NETWORK: &str = "连不上 PonteX，这次没有扣费。请检查网络后再试。";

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
    /// 网关没收到这个请求，也没扣费。
    NotReceived,
    Failed(String),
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

pub fn new_request_id() -> String {
    format!("one-{}", uuid::Uuid::new_v4().simple())
}

impl Gateway {
    pub fn new(key: Secret) -> Result<Self, String> {
        let origin = api_origin();
        let client = upstream::http(&origin).map_err(|_| NETWORK.to_string())?;
        Ok(Self { client, origin, key })
    }

    pub async fn get(&self, path: &str, timeout: u64) -> Result<Response, String> {
        self.client
            .get(format!("{}{path}", self.origin))
            .bearer_auth(self.key.expose())
            .timeout(Duration::from_secs(timeout))
            .send()
            .await
            .map_err(|_| NETWORK.to_string())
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
        let sent = request.send().await;
        match sent {
            Ok(response) => Sent::Reply(response),
            Err(error) if error.is_connect() => Sent::Unreached,
            Err(_) => Sent::Unknown,
        }
    }

    /// 这把 Key 能用的模型：（模型名，`modality`）。
    pub async fn models(&self) -> Result<Vec<(String, String)>, String> {
        let response = self.get("/v1/models", 20).await?;
        if !response.status().is_success() {
            return Err(explain(response).await);
        }
        let body: Value = response.json().await.map_err(|_| NETWORK.to_string())?;
        Ok(body["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| {
                Some((m["id"].as_str()?.to_string(), m["modality"].as_str()?.to_string()))
            })
            .collect())
    }

    /// 目录里这个配音型号的默认音色（文档：必须写音色的型号带 `default_voice`）；没有时 `None`。
    pub async fn default_voice(&self, model: &str) -> Option<String> {
        let response = self.get(&format!("/v1/models/{model}"), 20).await.ok()?;
        let body: Value = response.json().await.ok()?;
        body["default_voice"].as_str().filter(|v| !v.is_empty()).map(str::to_string)
    }

    /// 网关对这个请求号记的扣费状态：`None` 是没有这个请求。
    pub async fn usage(&self, request_id: &str) -> Result<Option<String>, String> {
        let response = self.get(&format!("/v1/usage/{request_id}"), 20).await?;
        match response.status() {
            StatusCode::NOT_FOUND => Ok(None),
            status if status.is_success() => {
                let body: Value = response.json().await.map_err(|_| NETWORK.to_string())?;
                Ok(Some(body["status"].as_str().unwrap_or_default().to_string()))
            }
            _ => Err(explain(response).await),
        }
    }

    /// 这个请求实际扣了多少（◆，和控制台里的数一样，含折扣和按次计费的工具费）。已退回、还查不到时没有。
    /// 图片、语音、音乐、视频在转发给模型之前就扣定了，所以拿到成品时一定查得到。
    pub async fn cost(&self, request_id: &str) -> Option<f64> {
        let response = self.get(&format!("/v1/usage/{request_id}"), 20).await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let body: Value = response.json().await.ok()?;
        if body["status"].as_str() == Some("refunded") {
            return None;
        }
        let amount = |key: &str| body[key].as_f64().or_else(|| body[key].as_str().and_then(|s| s.parse().ok()));
        Some(amount("charged_amount")? + amount("tool_charged_amount").unwrap_or(0.0))
    }

    /// 同步生成（图片、配音、音乐、转写）结果不确定时凭请求号取回（网关在客户端断开后照常生成并暂存 24 小时）。
    pub async fn pickup(&self, request_id: &str) -> Pickup {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(30 * 60) {
            if let Ok(response) = self.get(&format!("/v1/results/{request_id}"), 60).await {
                match response.status() {
                    StatusCode::OK => {
                        if let Ok(payload) = Payload::read(response).await {
                            return Pickup::Ready(payload);
                        }
                    }
                    StatusCode::NOT_FOUND if started.elapsed() > Duration::from_secs(30) => {
                        match self.usage(request_id).await {
                            Ok(None) => return Pickup::NotReceived,
                            Ok(Some(status)) if status == "refunded" => return Pickup::Failed(NOT_CHARGED_FAILURE.into()),
                            Ok(Some(_)) if started.elapsed() > Duration::from_secs(5 * 60) => {
                                return Pickup::Failed(lost(request_id));
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        Pickup::Failed(lost(request_id))
    }
}

pub const NOT_CHARGED_FAILURE: &str = "这次没有生成成功，不收费，可以直接重试。";

pub fn lost(request_id: &str) -> String {
    format!("PonteX 已经受理，但结果没能取回。请用户凭请求号 {request_id} 联系 PonteX 客服处理。")
}

pub fn reason(response: &Response) -> Option<String> {
    super::super::key::header(response, "x-pontex-reason")
}

/// 网关的一次拒绝：状态码、原因（`X-Pontex-Reason`）、原话。
pub struct Rejection {
    pub status: u16,
    pub reason: String,
    pub message: String,
}

impl Rejection {
    pub async fn read(response: Response) -> Self {
        let status = response.status().as_u16();
        let reason = reason(&response).unwrap_or_default();
        let message = response
            .json::<Value>()
            .await
            .ok()
            .and_then(|body| body["error"]["message"].as_str().map(str::to_string))
            .unwrap_or_default();
        Self { status, reason, message }
    }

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

    /// 把拒绝说成 Agent 能照着做的话。
    pub fn explain(&self) -> String {
        let message = &self.message;
        match (self.status, self.reason.as_str()) {
            (_, "CONTENT_BLOCKED") => "内容审核没有通过，这次不收费。换一种描述再试，不要原样重试。".into(),
            (_, "INSUFFICIENT_BALANCE" | "WALLET_FROZEN" | "MEMBER_QUOTA_EXCEEDED" | "PERIOD_LIMIT_EXCEEDED") => {
                "账户额度不足，这次没有生成。请用户在 PonteX 控制台充值或调整额度后再试。".into()
            }
            (401, _) => "PonteX One 里的 Key 已失效：请用户在 PonteX One 里重新连接。".into(),
            (_, "MODEL_NOT_FOUND" | "MODEL_NOT_AVAILABLE" | "MODEL_AMBIGUOUS") => {
                "这个模型现在不能用：用 pontex_list_models 看可用的模型，换一个再试。".into()
            }
            (_, "AUDIO_UNSUPPORTED_MEDIA" | "AUDIO_DURATION_MISMATCH") => {
                "音频文件读不出来，这次不收费。转成 wav、mp3、m4a 或 flac 的标准文件再试。".into()
            }
            (_, "AUDIO_TOO_LONG") => format!("音频太长，这次不收费：{message}。切成几段再分别转写。"),
            (413, _) => "文件太大，这次不收费：参考图、首帧建议 1 MB 以内；要转写的音频切成几段再传。".into(),
            (429, _) => "现在请求太多，稍等一会儿再试。".into(),
            (400..=499, _) => format!("网关没有接受这些参数，这次不收费：{message}。按提示调整后再试。"),
            _ => "PonteX 暂时不可用，这次不收费，稍后再试。".into(),
        }
    }
}

/// 把网关的拒绝说成 Agent 能照着做的话。
pub async fn explain(response: Response) -> String {
    Rejection::read(response).await.explain()
}
