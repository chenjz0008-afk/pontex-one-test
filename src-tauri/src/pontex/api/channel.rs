//! 本机通道：用户的程序连 `http://127.0.0.1:<端口>`、带项目口令，One 换成真实 Key 转给 PonteX。
//! 真实 Key 不写进项目，也就不会被 Agent 读到；One 换了 Key，所有项目自动跟着换。
//!
//! 边界：
//! - 只听 127.0.0.1（和媒体 MCP 同一个监听）；Host 必须是本机，网页来的（带 Origin）一律拒，不开 CORS；
//! - 每个项目一个口令，没有口令一律拒；
//! - 只转发调用模型的那几个接口，查 Key、管 Key、查全部账单的一律拒；
//! - 请求和回复原样流过去，不解析、不缓存；只有出错的回复会看一眼，留给 `pontex_api_check`；
//! - 没连上 PonteX 会再连几次（一定还没发出去）；连上以后不替用户重发。

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::StreamExt;
use serde_json::{json, Value};
use subtle::ConstantTimeEq;

use super::super::consts::api_origin;
use super::super::key::reconnecting;
use super::super::media::server::{loopback, InFlight};
use super::super::media::Media;
use super::super::upstream;
use super::registry::is_token;
use super::Project;

/// 一次请求最长多久（长回答的流式输出、下载视频也够）。
const LONGEST: Duration = Duration::from_secs(2 * 60 * 60);
const REQUEST_ID: &str = "x-pontex-request-id";
/// 出错的回复最多看这么多；真实的错误都很小。
const ERROR_BODY: usize = 256 * 1024;
const KEPT_ERRORS: usize = 20;

#[derive(Debug, Clone)]
pub struct Failure {
    pub at: chrono::DateTime<chrono::Local>,
    pub request_id: String,
    pub status: u16,
    pub reason: String,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct Usage {
    pub calls: u64,
    /// 最近的错误，新的在前。
    pub errors: VecDeque<Failure>,
}

/// 每个项目（编号）这次打开 One 以来的调用。
#[derive(Default)]
pub struct Traffic(Mutex<HashMap<String, Usage>>);

impl Traffic {
    pub fn of(&self, project: &str) -> Usage {
        self.lock().get(project).cloned().unwrap_or_default()
    }

    /// 某个请求号出过的错。
    pub fn failure(&self, request_id: &str) -> Option<Failure> {
        self.lock().values().flat_map(|u| u.errors.iter()).find(|f| f.request_id == request_id).cloned()
    }

    fn count(&self, project: &str) {
        self.lock().entry(project.to_string()).or_default().calls += 1;
    }

    fn fail(&self, project: &str, failure: Failure) {
        let mut all = self.lock();
        let usage = all.entry(project.to_string()).or_default();
        usage.errors.push_front(failure);
        usage.errors.truncate(KEPT_ERRORS);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Usage>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// 这个路径能不能转发。带不带 `/v1` 都认（平台两种写法等价）；Gemini 原生的只认带版本段的。
fn allowed(method: &Method, path: &str) -> bool {
    // 先还原一层编码再看：`..`、反斜杠、双斜杠这类能绕出去的写法一律不收。
    let Ok(plain) = percent_decode(path) else { return false };
    let segments: Vec<&str> = plain.trim_start_matches('/').split('/').collect();
    if plain.contains(['\\', '%', '?', '#']) || plain.chars().any(char::is_control) || segments.iter().any(|s| s.is_empty() || matches!(*s, "." | "..")) {
        return false;
    }
    let versioned = matches!(segments[0], "v1" | "v1beta");
    let beta = segments[0] == "v1beta";
    let rest = if versioned { &segments[1..] } else { &segments[..] };
    if method == Method::POST {
        if versioned && rest.len() > 1 && rest[0] == "models" {
            let action = rest.last().and_then(|s| s.rsplit_once(':')).map(|(_, action)| action);
            return matches!(action, Some("generateContent" | "streamGenerateContent" | "countTokens"));
        }
        return !beta
            && matches!(
                rest,
                ["chat", "completions"]
                    | ["responses" | "messages" | "embeddings" | "videos" | "moderations"]
                    | ["audio", "speech" | "transcriptions"]
                    | ["images", "generations" | "edits"]
            );
    }
    if method == Method::GET {
        return match rest {
            ["models"] => true,
            _ if beta => false,
            ["models", ..] => true,
            ["usage" | "results" | "videos", _] | ["videos", _, "content"] => true,
            _ => false,
        };
    }
    false
}

fn percent_decode(path: &str) -> Result<String, ()> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = path.get(at + 1..at + 3).ok_or(())?;
            out.push(u8::from_str_radix(hex, 16).map_err(|_| ())?);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

/// 请求里带的口令：三家 SDK 各放各的头，Gemini 还可能放在 `?key=`。
fn presented(headers: &HeaderMap, query: Option<&str>) -> Vec<String> {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::trim);
    let bearer = text("authorization").map(|v| v.split_once(' ').filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer")).map_or(v, |(_, t)| t.trim()));
    let in_query = query.into_iter().flat_map(|q| q.split('&')).filter_map(|pair| pair.strip_prefix("key="));
    [bearer, text("x-api-key"), text("x-goog-api-key")]
        .into_iter()
        .flatten()
        .chain(in_query)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

fn owner(projects: Vec<Project>, tokens: &[String]) -> Option<Project> {
    projects.into_iter().find(|p| is_token(&p.token) && tokens.iter().any(|t| bool::from(t.as_bytes().ct_eq(p.token.as_bytes()))))
}

/// 不转发的请求头：凭据（换成真实 Key）、只对这一段连接有意义的、和网页有关的。
fn drop_request(name: &HeaderName) -> bool {
    hop(name) || matches!(name.as_str(), "authorization" | "x-api-key" | "x-goog-api-key" | "host" | "cookie" | "origin" | "referer" | "expect")
}

fn hop(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection" | "keep-alive" | "proxy-connection" | "proxy-authenticate" | "proxy-authorization" | "te" | "trailer" | "transfer-encoding" | "upgrade"
    )
}

/// One 自己拒绝时的回复：和 PonteX 的错误同一个样子，三家 SDK 都读得出 `error.message`。
fn refuse(status: StatusCode, reason: &'static str, message: &str) -> Response {
    let body = json!({ "type": "error", "error": { "type": "pontex_one", "code": reason, "message": message } });
    (status, [("x-pontex-reason", reason), ("x-should-retry", "false")], axum::Json(body)).into_response()
}

pub async fn forward(State(media): State<Arc<Media>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let (headers, uri) = (&parts.headers, &parts.uri);
    let text = |name: HeaderName| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or_default();
    if !loopback(text(header::HOST), media.port()) {
        return refuse(StatusCode::FORBIDDEN, "LOCAL_ONLY", "PonteX One 的本机地址只给这台电脑上直接运行的程序用。在 Docker 或别的机器上运行时，请让 Agent 用「在别处运行」重新接入。");
    }
    if headers.contains_key(header::ORIGIN) {
        return refuse(StatusCode::FORBIDDEN, "BROWSER_NOT_ALLOWED", "网页里不能直接调用 PonteX：会把凭据暴露给访问者。请放到自己的服务端调用。");
    }
    let tokens = presented(headers, uri.query());
    let Some(project) = owner(media.core().api_state().projects, &tokens) else {
        let message = if tokens.iter().any(|t| t.starts_with("px-")) {
            "PONTEX_BASE_URL 指着本机，但 PONTEX_API_KEY 是真实 Key。用真实 Key 时把 PONTEX_BASE_URL 删掉就能直连。"
        } else {
            "这个项目的本机口令不对或已经移除。请让 Agent 用 PonteX AI API 接入重新接一次。"
        };
        return refuse(StatusCode::UNAUTHORIZED, "LOCAL_TOKEN_INVALID", message);
    };
    let path = uri.path();
    if !allowed(&parts.method, path) {
        return refuse(StatusCode::NOT_FOUND, "ENDPOINT_NOT_ALLOWED", &format!("本机地址只转发调用模型的接口，{} {path} 不在里面。", parts.method));
    }
    let Some(key) = media.core().stored_key() else {
        return refuse(StatusCode::UNAUTHORIZED, "ONE_NOT_CONNECTED", "PonteX One 还没有连接 Key：请打开 PonteX One 连接后再试。");
    };

    let query: Vec<&str> = uri.query().into_iter().flat_map(|q| q.split('&')).filter(|pair| !pair.starts_with("key=") && !pair.is_empty()).collect();
    let query = if query.is_empty() { String::new() } else { format!("?{}", query.join("&")) };
    let origin = api_origin();
    let Ok(client) = upstream::http(&origin) else {
        return refuse(StatusCode::BAD_GATEWAY, "ONE_NETWORK", "PonteX One 连不上网络，请求没有发出去，没有扣费。");
    };

    let mut forwarded = HeaderMap::new();
    for (name, value) in headers.iter().filter(|(name, _)| !drop_request(name)) {
        forwarded.append(name.clone(), value.clone());
    }
    let request_id = match headers.get(REQUEST_ID).and_then(|v| v.to_str().ok()) {
        Some(own) => own.to_string(),
        None => {
            let id = format!("one-api-{}-{}", project.id, uuid::Uuid::new_v4().simple());
            if let Ok(value) = HeaderValue::from_str(&id) {
                forwarded.insert(REQUEST_ID, value);
            }
            id
        }
    };
    let paid = parts.method == Method::POST;
    if paid {
        media.traffic.count(&project.id);
    }
    let in_flight = InFlight::new();
    let url = format!("{origin}{path}{query}");
    let mut body = paid.then(|| replayable(body));
    let outgoing = || {
        let request = client.request(parts.method.clone(), &url).headers(forwarded.clone()).bearer_auth(key.expose()).timeout(LONGEST);
        match &mut body {
            Some(body) => request.body(body()),
            None => request,
        }
    };
    let failed = |status: u16, reason: &str, message: &str| {
        let failure = Failure { at: chrono::Local::now(), request_id: request_id.clone(), status, reason: reason.into(), message: message.into() };
        media.traffic.fail(&project.id, failure);
    };
    let response = match reconnecting(outgoing).await {
        Ok(response) => response,
        // 没连上：一定没发出去。其余的不知道对面收没收到：都不替用户重发。
        Err(error) if error.is_connect() => {
            let message = "PonteX One 连不上 PonteX：请检查网络。请求没有发出去，没有扣费。";
            failed(502, "ONE_NETWORK", message);
            return refuse(StatusCode::BAD_GATEWAY, "ONE_NETWORK", message);
        }
        Err(_) => {
            let message = format!("请求发出去了，但没等到回复。先凭请求号 {request_id} 查有没有扣费，再决定要不要重发。");
            failed(502, "ONE_NO_REPLY", &message);
            return refuse(StatusCode::BAD_GATEWAY, "ONE_NO_REPLY", &message);
        }
    };

    let status = StatusCode::from_u16(response.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut builder = Response::builder().status(status);
    if let Some(out) = builder.headers_mut() {
        for (name, value) in response.headers().iter().filter(|(name, _)| !hop(name)) {
            // 不把跨域放行带给网页。
            if !name.as_str().starts_with("access-control-") && name != header::SET_COOKIE {
                out.append(name.clone(), value.clone());
            }
        }
        if let (false, Ok(value)) = (out.contains_key(REQUEST_ID), HeaderValue::from_str(&request_id)) {
            out.insert(REQUEST_ID, value);
        }
    }
    let small = response.content_length().is_none_or(|n| n <= ERROR_BODY as u64);
    if status.as_u16() >= 400 && small {
        let reason = super::super::media::gateway::reason(&response).unwrap_or_default();
        let bytes = response.bytes().await.unwrap_or_default();
        let said: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        let message: String = said["error"]["message"].as_str().unwrap_or_default().chars().take(400).collect();
        let reason = if reason.is_empty() { said["error"]["code"].as_str().unwrap_or_default().to_string() } else { reason };
        failed(status.as_u16(), &reason, &message);
        // 收全了再发：长度以实际为准。
        if let Some(out) = builder.headers_mut() {
            out.remove(header::CONTENT_LENGTH);
        }
        return builder.body(Body::from(bytes)).unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response());
    }
    // 流完（或客户端断开）之前都算在处理：这时不在后台重启 One 装更新。
    let stream = response.bytes_stream().map(move |chunk| {
        let _ = &in_flight;
        chunk
    });
    builder.body(Body::from_stream(stream)).unwrap_or_else(|_| StatusCode::BAD_GATEWAY.into_response())
}

/// 同一份内容供几次连接用：连上以后才会读第一个字节，没连上就一点没读，换条连接接着用。
fn replayable(body: Body) -> impl FnMut() -> reqwest::Body {
    let source = Arc::new(Mutex::new(body.into_data_stream()));
    move || {
        let source = source.clone();
        reqwest::Body::wrap_stream(futures::stream::poll_fn(move |cx| source.lock().unwrap_or_else(|e| e.into_inner()).poll_next_unpin(cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_model_calls_go_through() {
        for path in [
            "/v1/chat/completions", "/chat/completions", "/v1/responses", "/responses", "/v1/messages", "/v1/embeddings", "/embeddings",
            "/v1/audio/speech", "/audio/transcriptions", "/v1/images/generations", "/images/edits", "/v1/videos", "/v1/moderations",
            "/v1beta/models/gemini-3.5-flash-lite:generateContent", "/v1/models/google/gemini-3.5-flash-lite:streamGenerateContent",
            "/v1beta/models/google%2Fgemini-3.5-flash-lite:countTokens",
        ] {
            assert!(allowed(&Method::POST, path), "{path}");
        }
        for path in [
            "/v1/models", "/models", "/v1beta/models", "/v1/models/openai/gpt-6-luna", "/v1/usage/px-1", "/usage/px-1", "/v1/results/x",
            "/v1/videos/vid_1", "/videos/vid_1/content",
        ] {
            assert!(allowed(&Method::GET, path), "{path}");
        }
        for (method, path) in [
            // 管 Key、看全部账单。
            (Method::GET, "/v1/keys"), (Method::POST, "/v1/keys"), (Method::GET, "/v1/key"), (Method::GET, "/v1/credits"), (Method::GET, "/v1/ledger"),
            (Method::GET, "/v1/usage"), (Method::GET, "/usage"), (Method::DELETE, "/v1/videos/x"), (Method::PATCH, "/v1/keys/1"),
            // 想绕出去的。
            (Method::GET, "/v1/models/../keys"), (Method::GET, "/v1/models/%2e%2e/keys"), (Method::GET, "/v1/models/..%2Fkeys"),
            (Method::GET, "/v1/models/%252e%252e/keys"), (Method::GET, "/v1/models/..\\keys"), (Method::GET, "/v1/models/%5c..%5ckeys"),
            (Method::GET, "/v1//models"), (Method::GET, "/v1/models/a%3Fb"), (Method::GET, "/v1/videos/a%0d%0ab"), (Method::GET, "/v1/usage/%zz"),
            (Method::GET, "/v1/usage/%"), (Method::GET, "/"), (Method::GET, "/v1"), (Method::POST, "/v1beta/chat/completions"),
            (Method::POST, "/models/x:generateContent"), (Method::POST, "/v1/models/x:delete"), (Method::OPTIONS, "/v1/models"), (Method::POST, "/v1/one/config"),
        ] {
            assert!(!allowed(&method, path), "{method} {path}");
        }
    }

    #[test]
    fn a_token_counts_wherever_the_sdk_puts_it() {
        let with = |name: &'static str, value: &str| HeaderMap::from_iter([(HeaderName::from_static(name), HeaderValue::from_str(value).unwrap())]);
        for headers in [with("authorization", "Bearer pxl_a"), with("authorization", "bearer  pxl_a"), with("x-api-key", "pxl_a"), with("x-goog-api-key", "pxl_a")] {
            assert_eq!(presented(&headers, None), ["pxl_a"]);
        }
        assert_eq!(presented(&HeaderMap::new(), Some("alt=sse&key=pxl_a")), ["pxl_a"]);
        let project = Project { token: "pxl_a".into(), ..Project::default() };
        assert!(owner(vec![project.clone()], &["pxl_a".into()]).is_some());
        assert!(owner(vec![project], &["pxl_b".into(), String::new()]).is_none());
        // 状态文件里口令空着（不该发生）也不能放行。
        assert!(owner(vec![Project::default()], &[String::new()]).is_none());
    }

    #[test]
    fn errors_are_remembered_per_project_and_bounded() {
        let traffic = Traffic::default();
        for n in 0..30 {
            traffic.count("p");
            traffic.fail("p", Failure { at: chrono::Local::now(), request_id: format!("r{n}"), status: 400, reason: String::new(), message: String::new() });
        }
        let usage = traffic.of("p");
        assert_eq!((usage.calls, usage.errors.len()), (30, KEPT_ERRORS));
        assert_eq!(usage.errors[0].request_id, "r29");
        assert!(traffic.failure("r29").is_some() && traffic.failure("r0").is_none());
        assert_eq!(traffic.of("other").calls, 0);
    }

    /// 收一个请求，读完内容才回；返回收到的全文。
    async fn serve_one(listener: tokio::net::TcpListener) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut got = Vec::new();
        while !String::from_utf8_lossy(&got).contains("\r\n0\r\n\r\n") {
            assert!(socket.read_buf(&mut got).await.unwrap() > 0);
        }
        socket.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok").await.unwrap();
        String::from_utf8_lossy(&got).into_owned()
    }

    #[tokio::test]
    async fn a_dropped_connection_is_retried_with_the_whole_body() {
        let free = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = free.local_addr().unwrap();
        drop(free);
        let server = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            serve_one(tokio::net::TcpListener::bind(at).await.unwrap()).await
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut body = replayable(Body::from("整段内容"));
        let sent = reconnecting(|| client.post(format!("http://{at}/")).body(body())).await.unwrap();
        assert_eq!(sent.status().as_u16(), 200);
        assert_eq!(server.await.unwrap().matches("整段内容").count(), 1);
    }

    #[tokio::test]
    async fn once_connected_nothing_is_sent_twice() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let times = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = times.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = socket.read(&mut [0; 4096]).await;
            }
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut body = replayable(Body::from("付费请求"));
        let error = reconnecting(|| client.post(format!("http://{at}/")).body(body())).await.unwrap_err();
        assert!(!error.is_connect());
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(times.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
