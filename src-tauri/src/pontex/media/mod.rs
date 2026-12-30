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
pub(super) mod gateway;
pub(super) mod handlers;
mod jobs;
pub(super) mod policy;
pub mod remote;
pub(super) mod server;
pub(super) mod setup;
mod tools;

use std::net::Ipv4Addr;
use std::sync::Arc;

use tokio::net::TcpListener;

use super::autostart;
use super::core::Core;

pub use setup::MCP_ID;

#[cfg(test)]
pub fn tools_list() -> serde_json::Value {
    tools::list()
}

/// 工具契约的版本：加了工具升次版本号，改了工具名或参数含义升主版本号。技能附带的 pontex.py 按它判断 One 够不够新。
/// 1.2.0 下线了没在真实网关上验证过的配音、音乐、转写（只剩图片和视频）：留下的工具名和参数都没变，所以不升主版本号，老脚本出图、出视频照常。
/// 1.3.0 视频默认带声音、模型不出声音时自动改成无声并说明；没给位置时成品存进 Agent 所在的项目。旧的调用方式照常。
/// 1.4.0 加回语音转文字（可一次交多段，`timestamps` 要逐字时间）、配音（自带音色表）、音乐（`duration` 做指定长度的整首），在真实网关上测过；
/// `pontex_list_models` 多了 abilities、voices 和 timed_transcription；做完的结果带 cost（这次实际扣的 ◆）；这把 Key 没开通某一类时给出 NOT_ENABLED。老的调用方式照常。
/// 1.5.0 不传 model 时用 PonteX 推荐的型号（不再取目录第一个；图片默认 gpt-image-2、画质 medium），推荐的这会儿用不了时自动改用备选并说明；
/// 点名的型号必须在可选里；参考图按型号协商接口并按 Key 记住；常见的别名（images、seconds、generate_audio……）和写进 options 的参数自动理顺，
/// 实在认不出的才拒绝；时长、分辨率、比例、尺寸、画质这个型号做不了时，换成最接近的能做的再交并在「注意」里说明（时长宁长不短，按 Key 记住规格）；
/// `pontex_list_models` 多了 types（推荐、更多、默认、可做时长和来源），原来每类一个数组的写法保留；结果的费用只按扣费状态说。
pub const CONTRACT: &str = "1.5.0";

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
    /// 这次运行里已经问过目录的「Key|型号」：目录没写规格（R11 上线前）时不每次都白问一遍。
    looked_up: std::sync::Mutex<std::collections::HashSet<String>>,
    /// 后台配置（中台 R1）：推荐、默认参数、能力开关。
    remote: remote::Remote,
    /// 「AI API 接入」的本机通道这次打开以来转发了什么（只在内存里）。
    pub(super) traffic: super::api::channel::Traffic,
    /// 「上线用的 Key」：Agent 等着用户填好。
    pub(super) desk: super::api::live::Desk,
    /// 打开 One 窗口请用户填上线用的 Key：由 `app` 接上。
    pub(super) ask: std::sync::OnceLock<Box<dyn Fn(String) + Send + Sync>>,
}

/// 从网关学到的时长用多久（7 天）：型号放开了更多时长，最多一周就跟上。
const LEARNED_FOR: u64 = 7 * 24 * 60 * 60;

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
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
        // 端口换了（被别的程序占了）：接入过的项目里写的本机地址跟着改。每次都核对，上次没改成的这次补上。
        super::api::registry::follow_port(&core, port);
        let media = Arc::new(Self {
            core,
            jobs: jobs::Jobs::load(),
            endpoint: Endpoint { port, token },
            looked_up: Default::default(),
            remote: Default::default(),
            traffic: Default::default(),
            desk: Default::default(),
            ask: Default::default(),
        });
        jobs::resume(&media);
        tauri::async_runtime::spawn(server::serve(media.clone(), listener));
        tauri::async_runtime::spawn(keep_config_fresh(media.clone()));
        log::info!("[PONTEX] 媒体 MCP 在 127.0.0.1:{port}");
        Some(media)
    }

    /// 有工具调用在处理、或有还在生成的：这时不在后台重启 One 装更新。
    pub fn busy(&self) -> bool {
        server::calls_in_flight() || self.jobs.running()
    }

    /// 把 MCP 配进 Agent。调用方先拿 `core.op` 锁（和切换写同一批文件）。
    pub fn configure(&self) {
        let Ok(exe) = std::env::current_exe() else { return };
        // Windows 更新时让开的旧程序：配原位置上的。
        let exe = super::update::original(&exe);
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

    pub(super) fn core(&self) -> &Arc<Core> {
        &self.core
    }

    pub(super) fn port(&self) -> u16 {
        self.endpoint.port
    }

    pub(super) fn gateway(&self) -> Result<gateway::Gateway, String> {
        let key = self.core.stored_key().ok_or(gateway::NOT_CONNECTED)?;
        gateway::Gateway::new(key)
    }

    /// 现在用的模型配置：后台给的（`/v1/one/config`，按这把 Key），没有、或连不上时用随包的。
    pub(super) fn policy(&self) -> policy::Config {
        self.remote.policy(self.fingerprint().as_deref())
    }

    /// 后台打开了某个能力开关（中台声明它已经支持某项新能力）。没写、写错、没连 Key 一律当关。
    pub(super) fn feature(&self, name: &str) -> bool {
        self.remote.feature(self.fingerprint().as_deref(), name)
    }

    /// 后台把某个默认开着的功能明确关掉了（比如 Codex 中文界面出问题时）。没写、没连 Key 一律当没关。
    pub fn switched_off(&self, name: &str) -> bool {
        self.remote.switched_off(self.fingerprint().as_deref(), name)
    }

    /// 测试用：马上取一次后台配置。
    #[cfg(test)]
    pub async fn refresh_config(&self) -> Option<std::time::Duration> {
        let key = self.core.stored_key()?;
        Some(self.remote.refresh(&key).await)
    }

    fn fingerprint(&self) -> Option<String> {
        self.core.stored_key().map(|key| key.fingerprint())
    }

    /// 这一类在这把 Key 上的有效列表，以及用户在 One 里固定的型号。
    /// 这把 Key 上这个视频型号能做的时长，网关最近（7 天内）告诉过的。同一个型号走不同 Key 的渠道，能做的时长可能不同。
    fn learned_seconds(&self, key: &str, model: &str) -> Option<policy::Seconds> {
        let state = self.core.media_state();
        let learned = state.seconds.get(&format!("{key}|{model}"))?;
        (unix_now().saturating_sub(learned.at) < LEARNED_FOR).then(|| learned.seconds.clone()).filter(policy::Seconds::known)
    }

    /// 配置里写的这个视频型号能做的时长（各渠道通常的样子，只用来定 One 替 Agent 填的时长）。
    fn configured_seconds(&self, model: &str) -> Option<policy::Seconds> {
        policy::defaults_of(&self.policy().of(policy::Type::Video).defaults, model).and_then(|d| d.seconds.clone()).filter(policy::Seconds::known)
    }

    /// 型号目录直接写了能做的时长（中台 R11 的 `video_spec.seconds`）：这把 Key 还没学到时问一次、记下来，第一次就交对。
    /// 目录里没有（R11 上线前）就什么都不做，照旧「先被拒一次再纠正」——那一次在扣费前就拒了，不花钱。
    async fn look_up_seconds(&self, key: &str, model: &str) {
        if self.learned_seconds(key, model).is_some() {
            return;
        }
        let asked = self.looked_up.lock().map(|mut seen| seen.insert(format!("{key}|{model}"))).unwrap_or(false);
        if !asked {
            return;
        }
        let Ok(gw) = self.gateway() else { return };
        let Some(detail) = gw.model(model).await else { return };
        if let Some(seconds) = policy::Seconds::from_spec(&detail["video_spec"]["seconds"]) {
            self.learn_seconds(key, model, seconds);
        }
    }

    /// 记下网关告诉的、这把 Key 上这个型号能做的时长。
    fn learn_seconds(&self, key: &str, model: &str, seconds: policy::Seconds) {
        let learned = super::store::LearnedSeconds { seconds, at: unix_now() };
        if let Err(error) = self.core.edit_media(|m| {
            m.seconds.insert(format!("{key}|{model}"), learned);
        }) {
            log::warn!("[PONTEX] 记不下 {model} 能做的时长: {error}");
        }
    }

    /// 没给时长时用的秒数：配置里这个型号的默认时长，没写就 5 秒（再按它能做的时长调整，见 `jobs::fit_duration`）。
    fn default_seconds(&self, model: &str) -> f64 {
        policy::defaults_of(&self.policy().of(policy::Type::Video).defaults, model).and_then(|d| d.duration).unwrap_or(5.0)
    }

    /// 接进用户程序时视频样例写几秒：默认时长，按这个型号能做的调整好。
    pub(super) fn seconds_for(&self, model: &str) -> u32 {
        let want = self.default_seconds(model);
        self.configured_seconds(model).map_or(want.ceil() as u32, |s| s.fit(want))
    }

    /// 没给画质时这个出图型号用的档位（配置里写的）。
    fn default_quality(&self, model: &str) -> Option<String> {
        policy::defaults_of(&self.policy().of(policy::Type::Image).defaults, model).and_then(|d| d.quality.clone())
    }

    /// 界面里「默认型号」下拉框要的：和 `pontex_list_models` 的 `types` 是同一次计算的同一份结果，不另算，
    /// 所以下拉框里写的「跟随推荐 · X」一定就是 Agent 不传型号时实际用的那个。另附用户固定过的型号（可能已经不能用了）。
    pub async fn choices(self: &Arc<Self>) -> Result<serde_json::Value, String> {
        let (_, data) = handlers::models(self).await?;
        let pinned = self.core.media_state().pinned;
        Ok(serde_json::json!({ "types": data["types"], "abilities": data["abilities"], "pinned": pinned }))
    }

    /// Agent 请用户确认时怎么叫出窗口。只接一次。
    pub fn on_ask(&self, ask: impl Fn(String) + Send + Sync + 'static) {
        let _ = self.ask.set(Box::new(ask));
    }

    /// 用户在下拉框里固定型号（`None` = 跟随推荐）。只认这几类；型号能不能用在生成时按这把 Key 再判断。
    pub fn pin(&self, ty: &str, model: Option<String>) -> Result<(), String> {
        if !policy::Type::ALL.iter().any(|t| t.key() == ty) {
            return Err(format!("没有「{ty}」这一类"));
        }
        let model = model.map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
        self.core.edit_media(|m| match model {
            Some(model) => {
                m.pinned.insert(ty.to_string(), model);
            }
            None => {
                m.pinned.remove(ty);
            }
        })
    }

    fn effective(&self, ty: policy::Type, catalog: &[gateway::Model]) -> (policy::Effective, Option<String>) {
        let effective = policy::Effective::new(&self.policy().of(ty), catalog, ty);
        let pinned = self.core.media_state().pinned.get(ty.key()).cloned();
        (effective, pinned)
    }
}

/// 后台配置保鲜：启动时、换了 Key、之后每 6 小时取一次；失败按 1、5、30 分钟再试。每分钟看一眼要不要取，没到点不联网。
async fn keep_config_fresh(media: Arc<Media>) {
    let mut last: Option<String> = None;
    let mut next = std::time::Instant::now();
    loop {
        if let Some(key) = media.core.stored_key() {
            let fingerprint = key.fingerprint();
            if last.as_deref() != Some(fingerprint.as_str()) || std::time::Instant::now() >= next {
                let wait = media.remote.refresh(&key).await;
                last = Some(fingerprint);
                next = std::time::Instant::now() + wait;
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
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
