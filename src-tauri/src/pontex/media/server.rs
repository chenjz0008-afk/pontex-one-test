//! One 进程里执行工具的本机端点：Streamable HTTP 的 JSON 形式（每个请求一问一答，不开 SSE，不存会话）。
//! Agent 不直接连它，而是经过 `bridge`（标准输入输出）；按协议它也能被 MCP 客户端直接连。
//!
//! 只听 127.0.0.1；要带本机令牌；Host 必须是本机、网页来源一律拒（防 DNS 重绑定和跨站请求）。

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;

use super::{tools, Media, CONTRACT};

/// 桥接放进 `tools/call` 的 `_meta` 里的键：Agent 所在的文件夹（协议留给实现方的扩展位，按域名加前缀）。
pub const WORKDIR: &str = "com.ponte-x/workdir";

/// 支持的协议版本，新的在前。客户端要的在里面就用它，否则给最新的、由客户端决定。
const VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];

pub async fn serve(media: Arc<Media>, listener: TcpListener) {
    let app = Router::new()
        // 不开服务器推送的流；结束会话没有要清理的。
        .route(
            "/mcp",
            post(handle).get(|| async { StatusCode::METHOD_NOT_ALLOWED }).delete(|| async { StatusCode::OK }),
        )
        .with_state(media);
    if let Err(error) = axum::serve(listener, app).await {
        log::error!("[PONTEX] 媒体 MCP 停了: {error}");
    }
}

async fn handle(State(media): State<Arc<Media>>, headers: HeaderMap, body: Bytes) -> Response {
    if let Err(status) = admit(&media, &headers) {
        return status.into_response();
    }
    let Ok(message) = serde_json::from_slice::<Value>(&body) else {
        return Json(error(Value::Null, -32700, "parse error")).into_response();
    };
    let initializing = message["method"] == "initialize";
    match reply(&media, message).await {
        // 有的客户端一定要会话号才肯继续：给一个。我们不存会话，之后带什么号都照常处理。
        Some(answer) if initializing => {
            let session = uuid::Uuid::new_v4().simple().to_string();
            ([("mcp-session-id", session)], Json(answer)).into_response()
        }
        Some(answer) => Json(answer).into_response(),
        // 通知和客户端的回执不用回内容。
        None => StatusCode::ACCEPTED.into_response(),
    }
}

fn admit(media: &Media, headers: &HeaderMap) -> Result<(), StatusCode> {
    let text = |name| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default();
    let port = media.endpoint.port;
    if !loopback(text(header::HOST), port) {
        return Err(StatusCode::FORBIDDEN);
    }
    let origin = text(header::ORIGIN);
    if (origin.starts_with("http://") || origin.starts_with("https://")) && !loopback(host_of(origin), port) {
        return Err(StatusCode::FORBIDDEN);
    }
    let expected = format!("Bearer {}", media.endpoint.token);
    if !bool::from(text(header::AUTHORIZATION).as_bytes().ct_eq(expected.as_bytes())) {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(())
}

fn loopback(host: &str, port: u16) -> bool {
    [format!("127.0.0.1:{port}"), format!("localhost:{port}")].iter().any(|h| h == host)
}

fn host_of(origin: &str) -> &str {
    origin.split_once("://").map_or("", |(_, rest)| rest.split('/').next().unwrap_or_default())
}

/// 正在处理的工具调用（后台安静更新要等它们做完，见 `Media::busy`）。
static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn calls_in_flight() -> bool {
    CALLS.load(std::sync::atomic::Ordering::SeqCst) > 0
}

struct InFlight;

impl InFlight {
    fn new() -> Self {
        CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        CALLS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

async fn reply(media: &Arc<Media>, message: Value) -> Option<Value> {
    let id = message.get("id")?.clone();
    let method = message["method"].as_str()?;
    let params = &message["params"];
    if method != "tools/call" {
        return Some(local(id, method, params));
    }
    let _in_flight = InFlight::new();
    Some(match tools::call(media, params).await {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(message) => error(id, -32602, &message),
    })
}

/// 不需要 One 在运行就能回答的请求：握手、工具清单、ping。桥接进程直接用它，Agent 启动时不用等 One。
pub fn local(id: Value, method: &str, params: &Value) -> Value {
    let result = match method {
        "initialize" => initialize(params),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools::list() }),
        _ => return error(id, -32601, "method not found"),
    };
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn initialize(params: &Value) -> Value {
    let asked = params["protocolVersion"].as_str();
    let version = VERSIONS.into_iter().find(|v| Some(*v) == asked).unwrap_or(VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": { "tools": {} },
        "serverInfo": { "name": "pontex", "title": "PonteX 媒体生成", "version": CONTRACT },
        "instructions": tools::INSTRUCTIONS,
    })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_hosts_and_origins_get_in() {
        assert!(loopback("127.0.0.1:47321", 47321));
        assert!(loopback("localhost:47321", 47321));
        assert!(!loopback("evil.example:47321", 47321));
        assert!(!loopback("127.0.0.1:1", 47321));
        assert_eq!(host_of("http://127.0.0.1:47321/x"), "127.0.0.1:47321");
        assert_eq!(host_of("https://evil.example"), "evil.example");
    }

    #[test]
    fn negotiates_the_protocol_version() {
        assert_eq!(initialize(&json!({ "protocolVersion": "2025-06-18" }))["protocolVersion"], "2025-06-18");
        assert_eq!(initialize(&json!({ "protocolVersion": "1999-01-01" }))["protocolVersion"], VERSIONS[0]);
    }

    #[test]
    fn every_tool_has_a_schema_and_annotations() {
        let tools = tools::list();
        let names: Vec<&str> = tools.as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "pontex_generate_image",
                "pontex_generate_video",
                "pontex_transcribe_audio",
                "pontex_generate_speech",
                "pontex_generate_music",
                "pontex_get_generation",
                "pontex_list_models",
            ]
        );
        for tool in tools.as_array().unwrap() {
            assert_eq!(tool["inputSchema"]["type"], "object");
            assert!(tool["annotations"]["readOnlyHint"].is_boolean());
        }
    }
}
