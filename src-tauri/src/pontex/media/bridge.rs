//! 各 Agent 配置里写的是 `<PonteX One> --pontex-mcp`：Agent 把它当作标准输入输出的 MCP 启动，
//! 它把调用转给正在运行的 One 执行。
//!
//! 为什么不让 Agent 直连本机端口：很多电脑开着系统代理（Clash 一类），一些 Agent 连 127.0.0.1 也走代理，
//! 而代理连不回本机。桥接是我们自己的进程，直连、不走代理；Agent 配置里也不放任何凭据（令牌在 One 的私有状态文件里）。
//! 两个内置 MCP（媒体生成、AI API 接入）是同一个程序的两个参数，走同一条桥。
//! 握手和工具清单就地回答，Agent 启动时不用等 One；调用工具时 One 没开，就在后台把它打开。

use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::super::{autostart, store};
use super::server;
use super::setup::Builtin;

/// 写进 Agent 配置的参数，也用来认出配置里哪一条是我们的。
pub const ARG: &str = "--pontex-mcp";

const NOT_RUNNING: &str = "PonteX One 没有打开，也没能自动打开。请用户打开 PonteX One 后再试。";

/// 这次启动是哪一个内置 MCP；都不是就是正常打开 One。
pub fn wanted(mut args: impl Iterator<Item = String>) -> Option<Builtin> {
    args.find_map(|arg| Builtin::ALL.into_iter().find(|which| arg == which.arg()))
}

/// 进程入口，返回退出码。
pub fn run(which: Builtin) -> i32 {
    match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
        Ok(runtime) => runtime.block_on(serve(which)),
        Err(_) => 1,
    }
}

async fn serve(which: Builtin) -> i32 {
    let (lines, mut incoming) = tokio::sync::mpsc::unbounded_channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lines() {
            let Ok(line) = line else { break };
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    let one = Arc::new(One::new(which));
    // 标准输入关了就是 Agent 退出了：直接走，已经开始的生成在 One 里照常做完。
    while let Some(line) = incoming.recv().await {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            write(&json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "parse error" } }));
            continue;
        };
        // 通知和客户端的回执不用回。
        let (Some(id), Some(method)) = (message.get("id").cloned(), message["method"].as_str()) else { continue };
        if method == "tools/call" {
            let one = one.clone();
            let message = with_workdir(message, std::env::current_dir().ok().as_deref());
            tokio::spawn(async move { write(&one.call(message).await) });
        } else {
            write(&server::local(which, id, method, &message["params"]));
        }
    }
    0
}

fn write(message: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{message}");
    let _ = out.flush();
}

struct One {
    which: Builtin,
    http: reqwest::Client,
    launched: AtomicBool,
}

impl One {
    fn new(which: Builtin) -> Self {
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(180))
            .build()
            .unwrap_or_default();
        Self { which, http, launched: AtomicBool::new(false) }
    }

    async fn call(&self, message: Value) -> Value {
        let id = message["id"].clone();
        let started = Instant::now();
        loop {
            if let Some((port, token)) = endpoint() {
                let sent = self
                    .http
                    .post(format!("http://127.0.0.1:{port}{}", server::route(self.which)))
                    .bearer_auth(token)
                    .json(&message)
                    .send()
                    .await;
                match sent {
                    Ok(response) if response.status().is_success() => {
                        return response.json().await.unwrap_or_else(|_| failure(&id, "ONE_TIMEOUT", "PonteX One 的回复读不出来，请稍后再试。"));
                    }
                    Ok(response) => {
                        return failure(&id, "ONE_REJECTED", &format!("PonteX One 没有接受这次调用（{}），请重新打开 PonteX One 后再试。", response.status()));
                    }
                    // 发出去了但没等到回复：可能已经开始生成，不重发。
                    Err(error) if !error.is_connect() => {
                        return failure(&id, "ONE_TIMEOUT", match self.which {
                            Builtin::Media => "PonteX One 没有及时回应。生成可能已经开始，稍后用 pontex_get_generation 不传编号查一下最近的生成。",
                            Builtin::Api => "PonteX One 没有及时回应。查型号、接入、检查可以直接再调一次；试型号（pontex_api_try）可能已经扣费，不要自动重试，先告诉用户。",
                        });
                    }
                    Err(_) => {}
                }
            }
            if started.elapsed() > Duration::from_secs(30) {
                return failure(&id, "ONE_NOT_RUNNING", NOT_RUNNING);
            }
            if !self.launched.swap(true, Ordering::SeqCst) {
                launch();
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
}

/// 带上 Agent 所在的文件夹（Agent 在哪个文件夹里启动，就在那里启动我们），One 据此把成品存进这个项目。
/// 放在协议留给实现方的 `_meta` 里，不改工具参数；Agent 自己传了的 `_meta` 原样保留。
pub fn with_workdir(mut message: Value, dir: Option<&std::path::Path>) -> Value {
    let Some(dir) = dir.and_then(|d| d.to_str()) else { return message };
    if !message["params"].is_object() {
        message["params"] = json!({});
    }
    let params = &mut message["params"];
    if !params["_meta"].is_object() {
        params["_meta"] = json!({});
    }
    params["_meta"][server::WORKDIR] = json!(dir);
    message
}

/// One 正在用的端口和本机令牌。每次现读：One 重启后可能换了端口。
fn endpoint() -> Option<(u16, String)> {
    let saved: store::Store = serde_json::from_slice(&std::fs::read(store::path()).ok()?).ok()?;
    Some((saved.media.port?, saved.media.token?))
}

/// 在后台打开 One：不弹窗口，和 Agent 脱离，Agent 退出时不会把它一起关掉。
fn launch() {
    let Ok(exe) = std::env::current_exe() else { return };
    // Windows 更新时这个桥接进程的程序被改名让开了：打开原位置上的新版。
    let mut command = Command::new(super::super::update::original(&exe));
    command.arg(autostart::HIDDEN).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    #[cfg(windows)]
    {
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        std::os::windows::process::CommandExt::creation_flags(&mut command, DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    let _ = command.spawn();
}

/// 失败也作为工具结果返回，Agent 能看到原因、转告用户；`code` 给程序判断（技能附带的 pontex.py 按它给引导）。
fn failure(id: &Value, code: &str, text: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "content": [{ "type": "text", "text": text }], "structuredContent": { "error": code }, "isError": true }
    })
}

/// 测试用：像桥接进程一样把一次调用转给正在运行的 One。
#[cfg(test)]
pub async fn forward(which: Builtin, message: Value) -> Value {
    One::new(which).call(message).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_carry_the_agents_folder_without_touching_the_arguments() {
        let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "pontex_generate_image", "arguments": { "prompt": "猫" } } });
        let sent = with_workdir(call.clone(), Some(std::path::Path::new("/Users/me/PonteX/海报")));
        assert_eq!(sent["params"]["_meta"][server::WORKDIR], "/Users/me/PonteX/海报");
        assert_eq!(sent["params"]["arguments"], call["params"]["arguments"]);
        assert_eq!(with_workdir(call.clone(), None), call);
        // Agent 自己带的 _meta 保留。
        let own = json!({ "params": { "_meta": { "progressToken": 7 } } });
        let sent = with_workdir(own, Some(std::path::Path::new("/x")));
        assert_eq!(sent["params"]["_meta"]["progressToken"], 7);
        assert_eq!(sent["params"]["_meta"][server::WORKDIR], "/x");
    }
}
