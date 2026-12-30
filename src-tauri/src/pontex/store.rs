//! PonteX 自己的状态（`~/.pontex-one/pontex-state.json`）。不进上游数据库，不占它的 schema 版本号。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::agents::AgentId;
use super::baseline::Baseline;

const VERSION: u32 = 1;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    pub version: u32,
    pub key_hint: Option<String>,
    pub connected_at: Option<i64>,
    /// 最近一次网关返回的模型列表，用来离线显示可选模型。
    pub models: Vec<super::key::ModelInfo>,
    pub gemini: Option<Vec<String>>,
    /// 各 Agent 已经按哪一版候选清单（`manifest.json` 的 `revision`）备过配置。没有记录的是 1：
    /// 0.15 及以前都是第 1 版。
    pub revisions: BTreeMap<AgentId, u32>,
    pub agents: BTreeMap<AgentId, AgentState>,
    pub prefs: Prefs,
    /// 已经替用户打开过一次开机启动。之后开关都听他的。
    pub autostart_set: bool,
    /// 这台电脑的随机编号，只用来决定分批推送时排在哪一批；不上传。
    pub install_id: Option<String>,
    /// 上次启动后正常跑满了一分钟。没跑满（比如一启动就崩）就马上查更新，等修复版。
    pub ran_ok: bool,
    /// 已经在后台安静地装过哪个版本（见 `update::can_install_quietly`）。没装上的同一个版本不再安静地试，改成弹窗问。
    pub quiet_update: Option<String>,
    pub media: MediaState,
    pub api: ApiState,
    pub codex_zh: CodexZhState,
    /// 每个 Agent 最近几次从 One 打开的时间（Unix 秒，新的在后）。Agent 页按常用程度排序用，只存在这台电脑上。
    pub opens: BTreeMap<AgentId, Vec<i64>>,
}

/// Codex 桌面版中文界面（`codex_zh` 模块）的本机状态。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CodexZhState {
    /// Codex 设置里原来没选界面语言，One 替用户填上了中文（`[desktop] localeOverride`）。取消勾选时只撤掉这一项。
    pub wrote: bool,
    /// 最近一次带调试端口打开 Codex 用的端口：One 重开后据此重新连上还开着的那个 Codex。
    pub port: Option<u16>,
    /// 已经提示过「用不了」的 Codex 桌面版版本：同一版不再提示（照样试），Codex 更新后再说。
    pub unsupported: Option<String>,
}

/// 媒体 MCP（`media` 模块）的本机状态。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MediaState {
    /// 本机令牌：只在这台电脑上有效，写进各 Agent 的 MCP 配置，不是 Key。
    pub token: Option<String>,
    /// 上次用的本机端口；占不到时换一个，各 Agent 的配置跟着改。
    pub port: Option<u16>,
    /// 已经替用户打开过的 Agent。每个只自动打开一次，之后开关都听用户的。
    pub enabled_once: BTreeSet<AgentId>,
    /// 其中是 One 自动打开、用户之后没动过开关的。单独「还原到接入前」时只撤这些；用户自己开的不撤。
    /// 0.14 及以前没有这一项：升级上来时为空，已经开着的都当作用户的，不会被撤。
    pub auto: BTreeSet<AgentId>,
    /// 带参考图时这个型号该走哪个接口（「Key 指纹|型号」→ 接口路径）：协商过一次就记住，下次直接走对的。
    pub endpoints: BTreeMap<String, String>,
    /// 用户在 PonteX One 里固定的型号（类型 → 型号）。不在可选里时不用，也不自动换。
    pub pinned: BTreeMap<String, String>,
    /// 网关拒绝时告诉过的视频型号能做的时长（「Key 指纹|型号」→ 时长和记下的时间）：下次第一次就交对。
    pub seconds: BTreeMap<String, LearnedSeconds>,
}

/// 「AI API 接入」（`api` 模块）的本机状态。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ApiState {
    /// 同 [`MediaState::enabled_once`]、[`MediaState::auto`]，记的是「AI API 接入」这一条。
    pub enabled_once: BTreeSet<AgentId>,
    pub auto: BTreeSet<AgentId>,
    /// 接入过 PonteX 的项目，先接入的在前。
    pub projects: Vec<super::api::Project>,
}

/// 从网关学到的一个型号能做的时长。过一阵（见 `media`）就不再用，免得型号放开了时长还按老的改。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LearnedSeconds {
    pub seconds: super::media::policy::Seconds,
    /// 记下时的 Unix 秒。
    pub at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentState {
    /// 用户自己的原生状态（官方登录、官方 Key、Bedrock 等），最近一次离开它时的样子。
    pub native: Option<Baseline>,
    /// 用户原来用的别家网关。
    pub previous: Option<Baseline>,
    /// 第一次写之前是哪一种，断开时回到这里。
    pub origin: Option<Target>,
    /// 我们最后一次写完时各文件的哈希：没变过就能按字节还原。
    pub applied: BTreeMap<String, Option<String>>,
    /// 最后一次在这里选的线路。
    pub target: Option<Target>,
    pub verify: Option<Verify>,
    /// 用户选的主模型。
    pub model: Option<String>,
    /// 用户要用 PonteX，配置已经备好：还没装的等装好，装好了等用户点「切到 PonteX」。
    /// 准备好了只提示，不替用户切。旧版本里叫 `waiting`。
    #[serde(alias = "waiting")]
    pub wants: bool,
    /// 要用 PonteX，但这把 Key 现在没有它能用的模型：开通后备好配置、变成 `wants`。
    pub no_model: bool,
    /// 最近一次失败，成功后清掉。
    pub error: Option<String>,
    /// One 在关键字段之外另写的几项（Gemini CLI、Grok），切走时撤掉。见 `tune`。
    pub tuned: Option<super::tune::Tuned>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Target {
    Pontex,
    Native,
    Previous,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verify {
    pub at: i64,
    pub ok: bool,
    pub reason: Option<String>,
    pub request_id: Option<String>,
    pub model: String,
    pub key_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub language: Option<String>,
    pub close_to_tray: bool,
    pub coexist_notice_seen: bool,
    /// 新建的文件夹默认放在哪；没设就是个人文件夹里的 PonteX。
    pub folders_dir: Option<String>,
    /// 在文件夹里打开 Agent 时，先在访达 / 资源管理器里打开这个文件夹。
    pub open_folder: bool,
    /// 用哪个终端（`places::terminals()` 里的一个）；没设就用系统自带的。
    pub terminal: Option<String>,
    /// 第一次在文件夹里打开 Agent 之后不再显示说明。
    pub launched_once: bool,
    /// 看过「已读入各 Agent 里现有的 MCP」。
    pub toolbox_notice_seen: bool,
    /// 自动更新 PonteX One：后台下好；One 收在菜单栏 / 托盘里时安静地装上，macOS 退出时也会装好。
    pub auto_update: bool,
    /// 上次弹出「有新版本」窗口：哪个版本、什么时候。每个版本弹一次，点「稍后」一天后再弹。
    pub update_prompted: Option<(String, i64)>,
    /// 上次打开时的版本：变了就提示「已更新到 …」。
    pub last_version: Option<String>,
    /// 外观：`light`、`dark`；没设就跟随系统。
    pub theme: Option<String>,
    /// 刚由我们装好 Codex 桌面版：在那一行下面提醒一次以后从哪里打开。
    pub codex_app_hint: bool,
    /// 从 One 打开 Codex 桌面版时用中文界面（One 是中文界面时才起作用）。默认开。
    pub codex_zh: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            language: None,
            close_to_tray: true,
            coexist_notice_seen: false,
            folders_dir: None,
            open_folder: true,
            terminal: None,
            launched_once: false,
            toolbox_notice_seen: false,
            auto_update: true,
            update_prompted: None,
            last_version: None,
            theme: None,
            codex_app_hint: false,
            codex_zh: true,
        }
    }
}

pub fn path() -> PathBuf {
    super::upstream::device_dir().join("pontex-state.json")
}

impl Store {
    /// 文件坏了就改名留底、从空状态开始：基线副本还在 `baseline/` 目录里。
    pub fn load() -> Self {
        let file = path();
        let Ok(bytes) = std::fs::read(&file) else {
            return Self { version: VERSION, ..Self::default() };
        };
        match serde_json::from_slice::<Self>(&bytes) {
            Ok(store) if store.version <= VERSION => Self { version: VERSION, ..store },
            _ => {
                let kept = file.with_extension(format!("json.bad-{}", chrono::Utc::now().timestamp()));
                log::error!("pontex-state.json 读不出来，已改名保留");
                let _ = std::fs::rename(&file, kept);
                Self { version: VERSION, ..Self::default() }
            }
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        super::upstream::write_private(&path(), &bytes)
    }

    pub fn agent(&self, id: AgentId) -> AgentState {
        self.agents.get(&id).cloned().unwrap_or_default()
    }

    pub fn agent_mut(&mut self, id: AgentId) -> &mut AgentState {
        self.agents.entry(id).or_default()
    }
}
