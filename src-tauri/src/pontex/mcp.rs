//! 「你的 MCP」在 One 这边的判断：连不上时为什么、这台电脑上有没有 Node.js / uv / Docker。
//!
//! 能不能连上由引擎检查（`upstream::mcp_check`，只给「能用 / 要登录 / 连不上」）；
//! 这里只在它说不行时补一个原因，界面据此告诉用户该怎么办。原因只是分类，不带地址、参数和报错原文
//! （里面可能有凭据）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

use super::{agents, upstream};

/// 连不上的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Why {
    /// 这台电脑没装 Node.js（npx、node 要用）。
    Node,
    /// 没装 uv（uvx 要用）。
    Uv,
    /// 没装 Docker。
    Docker,
    /// 找不到它要运行的程序：命令多半写错了。
    Missing,
    /// 服务器拒绝了填的 Key / Token（401、403）。
    Auth,
    /// 连不到这个网址：网络、代理，或者网址写错了。
    Network,
    /// 连上了，但回应不对：网址不是 MCP 地址，或者服务器出了问题。
    Server,
    /// 程序找到了，但没能正常启动：参数不对、包名错了、启动报错。
    Command,
}

/// 一个 MCP 的状态：编号、`ok` / `login` / `failed`、连不上的原因。
pub type Health = (String, &'static str, Option<Why>);

/// 本机 MCP 常用的三种运行环境。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runtime {
    Node,
    Uv,
    Docker,
}

impl Runtime {
    const ALL: [Runtime; 3] = [Runtime::Node, Runtime::Uv, Runtime::Docker];

    /// 认它装没装看的程序。
    fn program(self) -> &'static str {
        match self {
            Runtime::Node => "node",
            Runtime::Uv => "uv",
            Runtime::Docker => "docker",
        }
    }

    fn why(self) -> Why {
        match self {
            Runtime::Node => Why::Node,
            Runtime::Uv => Why::Uv,
            Runtime::Docker => Why::Docker,
        }
    }
}

/// 命令要哪种运行环境：npx、node、npm、pnpm、yarn → Node.js；uvx、uv → uv；docker → Docker。
pub fn runtime_of(command: &str) -> Option<Runtime> {
    // 两种分隔符都认：配置可能是在另一个系统上写的。
    let file = command.trim().rsplit(['/', '\\']).next()?;
    let name = file.split('.').next()?.to_ascii_lowercase();
    match name.as_str() {
        "npx" | "node" | "npm" | "pnpm" | "yarn" => Some(Runtime::Node),
        "uvx" | "uv" => Some(Runtime::Uv),
        "docker" => Some(Runtime::Docker),
        _ => None,
    }
}

/// 在登录 shell 的 PATH 里找程序（和引擎启动 MCP 时用的是同一个 PATH），找不到再看常见的安装位置。阻塞。
pub fn find(program: &str) -> Option<PathBuf> {
    let program = program.trim();
    if program.is_empty() {
        return None;
    }
    let path = Path::new(program);
    if path.is_absolute() {
        return path.is_file().then(|| path.to_path_buf());
    }
    let names: Vec<String> = if cfg!(windows) {
        ["exe", "cmd", "bat"].iter().map(|ext| format!("{program}.{ext}")).chain([program.to_string()]).collect()
    } else {
        vec![program.to_string()]
    };
    upstream::login_path()
        .iter()
        .flat_map(|paths| std::env::split_paths(paths).collect::<Vec<_>>())
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|candidate| candidate.is_file())
        .or_else(|| agents::find_executable(program))
}

/// 这台电脑上有没有 Node.js、uv、Docker。阻塞。
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Runtimes {
    pub node: bool,
    pub uv: bool,
    pub docker: bool,
}

pub fn runtimes() -> Runtimes {
    let has = |r: Runtime| find(r.program()).is_some();
    Runtimes { node: has(Runtime::Node), uv: has(Runtime::Uv), docker: has(Runtime::Docker) }
}

/// 检查一批 MCP，连不上的补上原因。
pub async fn check(servers: Vec<(String, Value)>) -> Vec<Health> {
    let specs: HashMap<String, Value> = servers.iter().cloned().collect();
    let rows = upstream::mcp_check(servers).await;
    let tasks = rows.into_iter().map(|(id, state)| {
        let server = specs.get(&id).cloned().unwrap_or(Value::Null);
        async move {
            match state {
                // 自己填了 Key 还被要求登录：是 Key 不对，不是要去 Agent 里登录。
                "login" if carries_credentials(&server) => (id, "failed", Some(Why::Auth)),
                "failed" => {
                    let why = reason(&server).await;
                    (id, "failed", Some(why))
                }
                other => (id, other, None),
            }
        }
    });
    futures::future::join_all(tasks).await
}

/// 请求头里带了凭据（Authorization，或名字里有 key / token 的）。
fn carries_credentials(server: &Value) -> bool {
    server["headers"].as_object().is_some_and(|headers| {
        headers.iter().any(|(name, value)| {
            let name = name.to_ascii_lowercase();
            value.as_str().is_some_and(|v| !v.trim().is_empty())
                && (name == "authorization" || name.contains("key") || name.contains("token"))
        })
    })
}

/// 连不上的原因：本机的看程序在不在，远程的再试一次握手看是哪一步不行。
pub async fn reason(server: &Value) -> Why {
    if let Some(url) = server["url"].as_str() {
        return remote(url, &server["headers"]).await;
    }
    let command = server["command"].as_str().unwrap_or_default().to_string();
    let found = {
        let command = command.clone();
        tokio::task::spawn_blocking(move || find(&command).is_some()).await.unwrap_or(false)
    };
    local_reason(&command, found)
}

fn local_reason(command: &str, found: bool) -> Why {
    match (found, runtime_of(command)) {
        (true, _) => Why::Command,
        (false, Some(runtime)) => runtime.why(),
        (false, None) => Why::Missing,
    }
}

async fn remote(url: &str, headers: &Value) -> Why {
    let Ok(http) = upstream::http(url) else { return Why::Server };
    let mut request = http
        .post(url)
        .header("accept", "application/json, text/event-stream")
        .timeout(Duration::from_secs(15))
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "pontex-one", "version": env!("CARGO_PKG_VERSION") }
            }
        }));
    for (name, value) in headers.as_object().into_iter().flatten() {
        if let Some(value) = value.as_str() {
            request = request.header(name.as_str(), value);
        }
    }
    match request.send().await {
        Ok(response) => status_reason(response.status().as_u16()),
        Err(error) if error.is_builder() => Why::Server,
        Err(_) => Why::Network,
    }
}

fn status_reason(status: u16) -> Why {
    match status {
        401 | 403 => Why::Auth,
        _ => Why::Server,
    }
}

/// 点「粘贴」时读剪贴板里的文字（只在用户点了才读）。太长的不要：MCP 配置不会这么长。
pub fn clipboard_text() -> Result<String, String> {
    const LIMIT: usize = 64 * 1024;
    let text = arboard::Clipboard::new().and_then(|mut c| c.get_text()).unwrap_or_default();
    if text.len() > LIMIT {
        return Err("MCP_PASTE_TOO_LONG".into());
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_which_runtime_a_command_needs() {
        assert_eq!(runtime_of("npx"), Some(Runtime::Node));
        assert_eq!(runtime_of("/usr/local/bin/node"), Some(Runtime::Node));
        assert_eq!(runtime_of(r"C:\Program Files\nodejs\npx.cmd"), Some(Runtime::Node));
        assert_eq!(runtime_of("uvx"), Some(Runtime::Uv));
        assert_eq!(runtime_of("docker"), Some(Runtime::Docker));
        assert_eq!(runtime_of("my-server"), None);
        assert_eq!(runtime_of(""), None);
    }

    #[test]
    fn a_missing_program_is_blamed_on_its_runtime() {
        assert_eq!(local_reason("npx", false), Why::Node);
        assert_eq!(local_reason("uvx", false), Why::Uv);
        assert_eq!(local_reason("docker", false), Why::Docker);
        assert_eq!(local_reason("my-server", false), Why::Missing);
        assert_eq!(local_reason("npx", true), Why::Command);
    }

    #[test]
    fn a_rejected_key_is_not_a_sign_in() {
        assert!(carries_credentials(&json!({ "url": "https://x", "headers": { "Authorization": "Bearer t" } })));
        assert!(carries_credentials(&json!({ "url": "https://x", "headers": { "X-API-Key": "k" } })));
        assert!(!carries_credentials(&json!({ "url": "https://x", "headers": { "Authorization": " " } })));
        assert!(!carries_credentials(&json!({ "url": "https://x" })));
        assert_eq!(status_reason(401), Why::Auth);
        assert_eq!(status_reason(403), Why::Auth);
        assert_eq!(status_reason(404), Why::Server);
    }

    #[test]
    fn reasons_go_to_the_ui_as_plain_words() {
        assert_eq!(serde_json::to_value(Why::Node).unwrap(), "node");
        let row: Health = ("github".into(), "failed", Some(Why::Auth));
        assert_eq!(serde_json::to_value(row).unwrap(), json!(["github", "failed", "auth"]));
    }

    #[test]
    fn finds_programs_by_absolute_path() {
        let exe = std::env::current_exe().unwrap();
        assert_eq!(find(exe.to_str().unwrap()), Some(exe));
        assert_eq!(find("/definitely/not/here"), None);
        assert_eq!(find("  "), None);
    }
}
