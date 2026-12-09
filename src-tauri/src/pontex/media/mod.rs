//! 媒体 MCP：Agent 通过它出图、出视频、做音频，执行都在 One 进程里。
//!
//! - `bridge`：Agent 启动的 `<One> --pontex-mcp`，标准输入输出上的 MCP，转给正在运行的 One；
//! - `server`：One 里执行工具的本机端点，只听 127.0.0.1，凭本机令牌进；
//! - `tools`：给 Agent 的七个工具（图片、视频、转写、配音、音乐，查结果、看模型），`handlers` 是每个工具做什么；
//! - `jobs`：每次生成的记录、后台执行、存文件；
//! - `gateway`：用已连接的 Key 调网关现有的媒体接口，网关不为它改任何东西；
//! - `setup`：把这个 MCP 配进每个装着的 Agent。
//!
//! 连着 Key 就在：装好的 Agent 自动配上，后装的检测到也配上；用户在「AI 工具箱」里关掉哪个就不再替他打开。

pub mod bridge;
mod gateway;
mod handlers;
mod jobs;
mod server;
pub(super) mod setup;
mod tools;

use std::net::Ipv4Addr;
use std::sync::Arc;

use tokio::net::TcpListener;

use super::autostart;
use super::core::Core;

pub use setup::MCP_ID;

/// 工具契约的版本：加了工具升次版本号，改了工具名或参数含义升主版本号。技能附带的 pontex.py 按它判断 One 够不够新。
/// 1.2.0 下线了没在真实网关上验证过的配音、音乐、转写（只剩图片和视频）：留下的工具名和参数都没变，所以不升主版本号，老脚本出图、出视频照常。
/// 1.3.0 视频默认带声音、模型不出声音时自动改成无声并说明；没给位置时成品存进 Agent 所在的项目。旧的调用方式照常。
/// 1.4.0 加回语音转文字（可一次交多段，`timestamps` 要逐字时间）、配音（自带音色表）、音乐（`duration` 做指定长度的整首），在真实网关上测过；
/// `pontex_list_models` 多了 abilities、voices 和 timed_transcription；做完的结果带 cost（这次实际扣的 ◆）；这把 Key 没开通某一类时给出 NOT_ENABLED。老的调用方式照常。
pub const CONTRACT: &str = "1.4.0";

/// 第一次用的本机端口；被占了就让系统给一个，记下来下次接着用。
const DEFAULT_PORT: u16 = 47321;

/// Agent 连过来的地址和凭据。
#[derive(Debug, Clone)]
pub struct Endpoint {
    pub port: u16,
    pub token: String,
}

/// 界面上显示的「这把 Key 能做什么」。`key` 是 Key 的开头几位，给管理员在控制台认出是哪一把。
#[derive(serde::Serialize)]
pub struct Abilities {
    pub key: String,
    pub can: serde_json::Map<String, serde_json::Value>,
}

pub struct Media {
    core: Arc<Core>,
    jobs: jobs::Jobs,
    endpoint: Endpoint,
}

impl Media {
    /// 起本机服务，接着做上次没做完的生成。端口一个都占不到时返回 `None`（原因在日志里）。
    pub async fn start(core: Arc<Core>) -> Option<Arc<Self>> {
        let state = core.media_state();
        let token = match state.token {
            Some(token) => token,
            None => {
                let token = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
                if let Err(error) = core.edit_media(|m| m.token = Some(token.clone())) {
                    log::error!("[PONTEX] 媒体 MCP 记不下本机令牌: {error}");
                    return None;
                }
                token
            }
        };
        let listener = bind(state.port.unwrap_or(DEFAULT_PORT)).await?;
        let port = listener.local_addr().ok()?.port();
        if state.port != Some(port) {
            let _ = core.edit_media(|m| m.port = Some(port));
        }
        let media = Arc::new(Self { core, jobs: jobs::Jobs::load(), endpoint: Endpoint { port, token } });
        jobs::resume(&media);
        tauri::async_runtime::spawn(server::serve(media.clone(), listener));
        log::info!("[PONTEX] 媒体 MCP 在 127.0.0.1:{port}");
        Some(media)
    }

    /// 把 MCP 配进 Agent。调用方先拿 `core.op` 锁（和切换写同一批文件）。
    pub fn configure(&self) {
        let Ok(exe) = std::env::current_exe() else { return };
        // 从安装盘里直接打开、或被系统隔离运行：这个路径下次就没了，装好之后再配（同开机启动）。
        if !autostart::lasting(&exe) {
            return;
        }
        setup::publish(&exe);
        if let Err(error) = setup::ensure(&self.core, &exe) {
            log::warn!("[PONTEX] 配置媒体 MCP 失败: {error}");
        }
    }

    /// 这把 Key 能做哪几类（界面用）：`None` 是还没连 Key 或这会儿查不到。
    pub async fn abilities(&self) -> Option<Abilities> {
        let key = self.core.stored_key()?;
        let hint = key.hint();
        let list = gateway::Gateway::new(key).ok()?.models().await.ok()?;
        Some(Abilities { key: hint, can: handlers::abilities(&list) })
    }

    fn gateway(&self) -> Result<gateway::Gateway, String> {
        let key = self.core.stored_key().ok_or(gateway::NOT_CONNECTED)?;
        gateway::Gateway::new(key)
    }
}

async fn bind(preferred: u16) -> Option<TcpListener> {
    for port in [preferred, 0] {
        match TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await {
            Ok(listener) => return Some(listener),
            Err(error) => log::warn!("[PONTEX] 媒体 MCP 占不到端口 {port}: {error}"),
        }
    }
    None
}
