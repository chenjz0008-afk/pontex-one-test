//! 和 Codex 的调试端口说话（Chrome DevTools Protocol），把 `inject.js` 放进 Codex 的每个页面，并一直连着到 Codex 退出。
//!
//! 做法（2026-12-21 在 Codex 26.1215 上实测过）：
//! - 连浏览器级会话，`Target.setAutoAttach` 带 `waitForDebuggerOnStart`：每个新页面在跑任何脚本前停住，
//!   这时放进脚本再放行，界面第一屏就是中文，不用刷新。
//! - 停住的页面上，`Page.enable`、放脚本、放行三条**一起发、不等回答**：先等放脚本的回答再放行会互相等住，
//!   Codex 永远打不开（原型踩过）。不先 `Page.enable`，放进去的脚本不会执行（也踩过）。
//! - 连接断了脚本就失效：所以一直连着，窗口重开、页面重载也还是中文。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

use super::ws;

/// 刚由我们打开的 Codex：连上时页面要是已经加载好了（极少见，我们连晚了），在这段时间内整页重载一次。
const LATE_RELOAD_WITHIN: Duration = Duration::from_secs(20);
/// 自检：等多久看开关有没有被读到。断网时 Codex 自己的首屏可能要几十秒。
const CHECK_FOR: Duration = Duration::from_secs(120);
const CHECK_EVERY: Duration = Duration::from_secs(2);
const ANSWER: Duration = Duration::from_secs(5);

/// 自检的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Report {
    /// 开关已经按中文读到了。
    Working,
    /// 这一版 Codex 里找不到要改的地方（开关改名、换了实验系统……）。
    Unsupported,
}

/// 一次 HTTP GET（只对本机调试端口）：不走系统代理、不需要 HTTP 库。
/// Chromium 的调试服务回完**不关连接**（不管请求里写没写 `Connection: close`），所以按 `Content-Length` 读，不能等对面关。
pub async fn get(port: u16, path: &str) -> Result<Value, String> {
    let work = async {
        let stream = TcpStream::connect(("127.0.0.1", port)).await.map_err(|e| e.to_string())?;
        let mut stream = tokio::io::BufReader::new(stream);
        let request = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
        stream.get_mut().write_all(request.as_bytes()).await.map_err(|e| e.to_string())?;
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            if head.len() > 16 * 1024 {
                return Err("http head too long".into());
            }
            head.push(stream.read_u8().await.map_err(|e| e.to_string())?);
        }
        let head = String::from_utf8_lossy(&head);
        if !head.starts_with("HTTP/1.1 200") {
            return Err(format!("http {}", head.lines().next().unwrap_or_default()));
        }
        let length = head
            .lines()
            .find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("content-length")).map(|(_, v)| v.trim().to_string()))
            .and_then(|v| v.parse::<usize>().ok())
            .ok_or("http without content-length")?;
        if length > 4 << 20 {
            return Err("http body too large".into());
        }
        let mut body = vec![0u8; length];
        stream.read_exact(&mut body).await.map_err(|e| e.to_string())?;
        serde_json::from_slice::<Value>(&body).map_err(|e| e.to_string())
    };
    tokio::time::timeout(Duration::from_secs(3), work).await.map_err(|_| "http timeout".to_string())?
}

/// 调试端口上是不是 Codex：浏览器级的 WebSocket 地址，外加确有 Codex 自己的页面（`app://-/`）。
pub async fn codex_at(port: u16) -> Option<String> {
    let version = get(port, "/json/version").await.ok()?;
    let path = browser_path(&version, port)?;
    let pages = get(port, "/json/list").await.ok()?;
    let ours = pages.as_array()?.iter().any(|t| t["url"].as_str().is_some_and(|u| u.starts_with("app://-/")));
    ours.then_some(path)
}

/// `/json/version` 里浏览器级的 WebSocket 路径；地址不是这个端口上的本机就不认。
pub fn browser_path(version: &Value, port: u16) -> Option<String> {
    let url = version["webSocketDebuggerUrl"].as_str()?;
    let rest = url.strip_prefix(&format!("ws://127.0.0.1:{port}")).or_else(|| url.strip_prefix(&format!("ws://localhost:{port}")))?;
    rest.starts_with("/devtools/browser/").then(|| rest.to_string())
}

enum Out {
    Text(String),
    Pong(Vec<u8>),
}

#[derive(Clone)]
struct Link {
    out: mpsc::UnboundedSender<Out>,
    next: Arc<AtomicU64>,
    waiting: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
}

impl Link {
    /// 只发不等。
    fn tell(&self, method: &str, params: Value, session: Option<&str>) {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let _ = self.out.send(Out::Text(message(id, method, params, session)));
    }

    /// 发了等回答（`error` 也算回答，原样给出）。
    async fn ask(&self, method: &str, params: Value, session: Option<&str>) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.waiting.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        self.out.send(Out::Text(message(id, method, params, session))).map_err(|_| "closed".to_string())?;
        let answer = tokio::time::timeout(ANSWER, rx).await;
        self.waiting.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        answer.map_err(|_| "no answer".to_string())?.map_err(|_| "closed".to_string())
    }
}

fn message(id: u64, method: &str, params: Value, session: Option<&str>) -> String {
    let mut m = json!({ "id": id, "method": method, "params": params });
    if let Some(s) = session {
        m["sessionId"] = json!(s);
    }
    m.to_string()
}

/// 页面会话的现状。
#[derive(Default)]
struct Pages {
    /// 会话 → 页面地址（附加时常常还是空的，之后由 `targetInfoChanged` 补上）。
    sessions: HashMap<String, String>,
    target_of: HashMap<String, String>,
    reloaded: HashSet<String>,
}

/// 连上 `port` 上的 Codex，放好脚本，一直守到 Codex 退出（连接断开）才返回。
/// `fresh`：刚由我们带端口打开的；`check`：自检做完时回报一次（只在 `fresh` 时做）。
pub async fn guard(port: u16, fresh: bool, script: &'static str, check: impl FnOnce(Report) + Send + 'static) -> Result<(), String> {
    let started = Instant::now();
    let version = get(port, "/json/version").await?;
    let path = browser_path(&version, port).ok_or("not a local devtools endpoint")?;
    let (mut reader, mut writer) = ws::connect(port, &path).await?;
    let (out, mut outbox) = mpsc::unbounded_channel::<Out>();
    tokio::spawn(async move {
        while let Some(item) = outbox.recv().await {
            let sent = match item {
                Out::Text(text) => writer.send_text(&text).await,
                Out::Pong(payload) => writer.pong(&payload).await,
            };
            if sent.is_err() {
                break;
            }
        }
    });
    let link = Link { out, next: Arc::new(AtomicU64::new(1)), waiting: Arc::default() };
    let pages: Arc<Mutex<Pages>> = Arc::default();

    // 只附加页面（Codex 的内核支持 filter）。设置放在另一个任务里等回答：读消息的循环不能停，不然停住的页面没人放行。
    {
        let link = link.clone();
        tokio::spawn(async move {
            let _ = link.ask("Target.setDiscoverTargets", json!({ "discover": true }), None).await;
            let only_pages = json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true,
                "filter": [{ "type": "page", "exclude": false }, { "exclude": true }] });
            let _ = link.ask("Target.setAutoAttach", only_pages, None).await;
        });
    }
    if fresh {
        let link = link.clone();
        let pages = pages.clone();
        tokio::spawn(async move { check(self_check(&link, &pages).await) });
    }

    loop {
        let text = match reader.next().await? {
            ws::Message::Text(text) => text,
            ws::Message::Ping(payload) => {
                let _ = link.out.send(Out::Pong(payload));
                continue;
            }
            ws::Message::Close => return Ok(()),
        };
        let Ok(msg) = serde_json::from_str::<Value>(&text) else { continue };
        if let Some(id) = msg["id"].as_u64() {
            if let Some(tx) = link.waiting.lock().unwrap_or_else(|e| e.into_inner()).remove(&id) {
                let _ = tx.send(msg);
            }
            continue;
        }
        let params = &msg["params"];
        match msg["method"].as_str().unwrap_or_default() {
            "Target.attachedToTarget" => {
                let session = params["sessionId"].as_str().unwrap_or_default().to_string();
                let info = &params["targetInfo"];
                let waiting = params["waitingForDebugger"].as_bool() == Some(true);
                let url = info["url"].as_str().unwrap_or_default().to_string();
                let late = !waiting && fresh && is_main(&url) && started.elapsed() < LATE_RELOAD_WITHIN;
                for step in on_attach(info["type"].as_str() == Some("page"), waiting, late, script) {
                    link.tell(step.0, step.1, Some(&session));
                }
                if info["type"].as_str() == Some("page") {
                    let mut p = pages.lock().unwrap_or_else(|e| e.into_inner());
                    if late {
                        p.reloaded.insert(session.clone());
                    }
                    p.target_of.insert(info["targetId"].as_str().unwrap_or_default().to_string(), session.clone());
                    p.sessions.insert(session, url);
                }
            }
            "Target.targetInfoChanged" => {
                let info = &params["targetInfo"];
                let mut p = pages.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(session) = info["targetId"].as_str().and_then(|t| p.target_of.get(t)).cloned() {
                    p.sessions.insert(session, info["url"].as_str().unwrap_or_default().to_string());
                }
            }
            "Target.detachedFromTarget" => {
                let session = params["sessionId"].as_str().unwrap_or_default();
                let mut p = pages.lock().unwrap_or_else(|e| e.into_inner());
                p.sessions.remove(session);
                p.target_of.retain(|_, s| s != session);
            }
            _ => {}
        }
    }
}

/// Codex 的主界面（也包括单独开出来的对话窗口）。
fn is_main(url: &str) -> bool {
    url.starts_with("app://-/index.html") || url.starts_with("app://-/detached-window.html")
}

/// 附加到一个目标后按顺序发的命令（都不等回答）。
fn on_attach(page: bool, waiting: bool, late: bool, script: &str) -> Vec<(&'static str, Value)> {
    let mut steps = Vec::new();
    if page {
        steps.push(("Page.enable", json!({})));
        steps.push(("Page.addScriptToEvaluateOnNewDocument", json!({ "source": script, "runImmediately": true })));
    }
    if waiting {
        steps.push(("Runtime.runIfWaitingForDebugger", json!({})));
    }
    if !page {
        steps.push(("Target.detachFromTarget", json!({})));
    } else if late {
        steps.push(("Page.reload", json!({})));
    }
    steps
}

/// 等主界面读过一次开关、页面语言也是中文：就是成了。
/// 界面已经显示出来、过了 [`SHOWN_GRACE`] 还没读到（或者脚本根本没跑），才算这一版 Codex 改了；
/// 等满还没显示出来（断网时 Codex 自己的首屏可能要几十秒、被关掉了）不下结论，免得误报。
async fn self_check(link: &Link, pages: &Arc<Mutex<Pages>>) -> Report {
    let until = Instant::now() + CHECK_FOR;
    let mut shown_since: Option<Instant> = None;
    while Instant::now() < until {
        tokio::time::sleep(CHECK_EVERY).await;
        let mains: Vec<String> = {
            let p = pages.lock().unwrap_or_else(|e| e.into_inner());
            p.sessions.iter().filter(|(_, url)| is_main(url)).map(|(s, _)| s.clone()).collect()
        };
        for session in mains {
            let expression = "JSON.stringify({ zh: window.__pontexZh ?? null, lang: document.documentElement.lang || '', shown: (document.body?.innerText || '').trim().length > 0 })";
            let Ok(answer) = link.ask("Runtime.evaluate", json!({ "expression": expression, "returnByValue": true }), Some(&session)).await else {
                continue;
            };
            let Some(seen) = answer["result"]["result"]["value"].as_str().and_then(|v| serde_json::from_str::<Value>(v).ok()) else {
                continue;
            };
            match look(&seen) {
                Look::Working => return Report::Working,
                Look::Waiting => {}
                Look::ShownWithout => {
                    let since = *shown_since.get_or_insert_with(Instant::now);
                    if since.elapsed() >= SHOWN_GRACE {
                        return Report::Unsupported;
                    }
                }
            }
        }
    }
    Report::Working
}

/// 界面显示出来之后，再给开关多久被读到（正常是显示前就读了；留足余量，宁可不报也不误报）。
const SHOWN_GRACE: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq, Eq)]
enum Look {
    Working,
    /// 界面还没显示出来。
    Waiting,
    /// 界面显示了，却没变成中文（开关没读到，或者语言没切过来）。
    ShownWithout,
}

/// 成了要两样都对：开关读到了（语言包会加载），页面的语言也是中文（`zh-CN`、`zh-TW` 都算）。
/// 后一条防的是 Codex 哪天换了存语言设置的地方：开关对了，界面仍是英文。
fn look(seen: &Value) -> Look {
    let chinese = seen["lang"].as_str().is_some_and(|l| l.to_lowercase().starts_with("zh"));
    if seen["zh"]["overrides"].as_u64().unwrap_or(0) > 0 && chinese {
        Look::Working
    } else if seen["shown"].as_bool() == Some(true) {
        Look::ShownWithout
    } else {
        Look::Waiting
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn only_a_local_browser_socket_is_accepted() {
        let v = |url: &str| json!({ "webSocketDebuggerUrl": url });
        assert_eq!(browser_path(&v("ws://127.0.0.1:9333/devtools/browser/abc"), 9333).as_deref(), Some("/devtools/browser/abc"));
        assert_eq!(browser_path(&v("ws://127.0.0.1:9333/devtools/page/abc"), 9333), None);
        assert_eq!(browser_path(&v("ws://127.0.0.1:9334/devtools/browser/abc"), 9333), None);
        assert_eq!(browser_path(&v("ws://10.0.0.2:9333/devtools/browser/abc"), 9333), None);
        assert_eq!(browser_path(&json!({}), 9333), None);
    }

    #[test]
    fn a_paused_page_gets_enable_script_and_release_in_that_order() {
        let steps: Vec<&str> = on_attach(true, true, false, "x").into_iter().map(|s| s.0).collect();
        assert_eq!(steps, ["Page.enable", "Page.addScriptToEvaluateOnNewDocument", "Runtime.runIfWaitingForDebugger"]);
        let late: Vec<&str> = on_attach(true, false, true, "x").into_iter().map(|s| s.0).collect();
        assert_eq!(late, ["Page.enable", "Page.addScriptToEvaluateOnNewDocument", "Page.reload"]);
        let worker: Vec<&str> = on_attach(false, true, false, "x").into_iter().map(|s| s.0).collect();
        assert_eq!(worker, ["Runtime.runIfWaitingForDebugger", "Target.detachFromTarget"]);
    }

    #[test]
    fn only_a_shown_interface_without_the_switch_counts_against_codex() {
        assert_eq!(look(&json!({ "zh": { "root": true, "client": true, "overrides": 1 }, "lang": "zh-CN", "shown": true })), Look::Working);
        assert_eq!(look(&json!({ "zh": { "overrides": 1 }, "lang": "zh-TW", "shown": true })), Look::Working);
        // 开关读到了，语言却没切过来：也不算成。
        assert_eq!(look(&json!({ "zh": { "root": true, "client": true, "overrides": 1 }, "lang": "en-US", "shown": true })), Look::ShownWithout);
        assert_eq!(look(&json!({ "zh": { "root": true, "client": true, "overrides": 0 }, "shown": true })), Look::ShownWithout);
        assert_eq!(look(&json!({ "zh": null, "shown": true })), Look::ShownWithout);
        // 还在 Codex 自己的加载页：不下结论。
        assert_eq!(look(&json!({ "zh": { "root": true, "client": true, "overrides": 0 }, "shown": false })), Look::Waiting);
        assert_eq!(look(&json!({ "zh": null, "shown": false })), Look::Waiting);
    }

    /// 真机：对一个已经带 `--remote-debugging-port` 起来的**隔离** Codex 跑正式的守护代码，等自检结论。
    /// 不会自己去开 Codex：由测试脚本开好、把端口放进 `PONTEX_CODEX_PORT`。平时跳过。
    #[tokio::test]
    #[ignore]
    async fn real_codex_turns_chinese() {
        let port: u16 = std::env::var("PONTEX_CODEX_PORT").expect("PONTEX_CODEX_PORT").parse().unwrap();
        let until = Instant::now() + Duration::from_secs(60);
        while get(port, "/json/version").await.is_err() {
            assert!(Instant::now() < until, "debug port never came up");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        let (tx, rx) = oneshot::channel();
        let held = tokio::spawn(guard(port, true, include_str!("inject.js"), move |report| {
            let _ = tx.send(report);
        }));
        let report = tokio::time::timeout(Duration::from_secs(150), rx).await.expect("self-check timed out").unwrap();
        println!("SELF-CHECK {report:?}");
        assert_eq!(report, Report::Working);
        // 继续守着，留给外面的脚本看界面、发一条消息；Codex 退出时连接断开、这里结束。
        let held = tokio::time::timeout(Duration::from_secs(600), held).await;
        println!("GUARD ENDED {held:?}");
    }

    /// 假的 Codex：附加一个停住的页面，**在收到放行之前什么都不回答**。
    /// 守护进程必须不等回答就把三条都发过来，否则这里就卡死（原型就是这么卡住的）。
    #[tokio::test]
    async fn a_paused_page_is_released_without_waiting_for_answers() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            // /json/version
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = sock.read(&mut buf).await.unwrap();
            let body = format!("{{\"webSocketDebuggerUrl\":\"ws://127.0.0.1:{port}/devtools/browser/b\"}}");
            sock.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=UTF-8\r\nContent-Length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
            // 和真的 Chromium 一样：回完不关连接。等对面关才算读完的话，这里就会一直等（真机上踩过）。
            let _held = sock;
            // WebSocket
            let (mut sock, _) = listener.accept().await.unwrap();
            let n = sock.read(&mut buf).await.unwrap();
            assert!(String::from_utf8_lossy(&buf[..n]).starts_with("GET /devtools/browser/b "));
            sock.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n").await.unwrap();
            let event = json!({ "method": "Target.attachedToTarget", "params": { "sessionId": "S1", "waitingForDebugger": true,
                "targetInfo": { "targetId": "T1", "type": "page", "url": "" } } }).to_string();
            let mut frame = vec![0x81u8, 126];
            frame.extend_from_slice(&(event.len() as u16).to_be_bytes());
            frame.extend_from_slice(event.as_bytes());
            sock.write_all(&frame).await.unwrap();
            let mut seen: Vec<String> = Vec::new();
            while !seen.iter().any(|m| m == "Runtime.runIfWaitingForDebugger") {
                let mut head = [0u8; 2];
                sock.read_exact(&mut head).await.unwrap();
                let mut len = (head[1] & 0x7F) as usize;
                if len == 126 {
                    let mut l = [0u8; 2];
                    sock.read_exact(&mut l).await.unwrap();
                    len = u16::from_be_bytes(l) as usize;
                }
                let mut mask = [0u8; 4];
                sock.read_exact(&mut mask).await.unwrap();
                let mut body = vec![0u8; len];
                sock.read_exact(&mut body).await.unwrap();
                body.iter_mut().enumerate().for_each(|(i, b)| *b ^= mask[i % 4]);
                let m: Value = serde_json::from_slice(&body).unwrap();
                if m["sessionId"] == "S1" {
                    seen.push(m["method"].as_str().unwrap().to_string());
                }
            }
            sock.write_all(&[0x88, 0]).await.unwrap();
            seen
        });
        let guard = tokio::time::timeout(Duration::from_secs(5), guard(port, false, "/*x*/", |_| {})).await;
        assert!(matches!(guard, Ok(Ok(()))), "guard should end when Codex closes: {guard:?}");
        let seen = server.await.unwrap();
        assert_eq!(seen, ["Page.enable", "Page.addScriptToEvaluateOnNewDocument", "Runtime.runIfWaitingForDebugger"]);
    }
}
