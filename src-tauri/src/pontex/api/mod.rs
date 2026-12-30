//! 「PonteX AI API 接入」：让用户做的程序、机器人、自动化流程，运行时也能用 PonteX 的模型。
//!
//! 和「媒体生成」分工：媒体生成是 Agent 现在就帮用户出图、出视频；这里是把 PonteX 接进用户做的东西里。
//!
//! - `tools`：给 Agent 的四个工具（看型号、试型号、接进项目、检查）；`handlers` 是每个工具做什么；
//! - `recommend`：每一类推荐哪个、现在多少钱；`price` 把目录里的价格说成一句话；
//! - `channel`：本机通道。用户的程序凭项目口令连本机，One 换成真实 Key 转给 PonteX，真实 Key 不进项目；
//! - `registry`：本机通道认得的项目：口令、写在哪；端口变了跟着改。不是给用户管理的清单；
//! - `live`：上线用的 Key：认出客户复制的内容，Agent 等客户填好；
//! - `project`：看懂项目（语言、SDK、环境变量文件），写 `.env` 里 One 自己的那一段；
//! - `snippets`：按项目的 SDK 给出能直接用的代码。

pub mod channel;
mod handlers;
pub mod live;
pub mod price;
mod project;
mod recommend;
pub mod registry;
mod snippets;
pub mod tools;

pub use registry::Project;

/// 工具契约的版本：加了工具升次版本号，改了工具名或参数含义升主版本号。
pub const CONTRACT: &str = "1.0.0";

/// 写进项目的变量名。代码样例、`.env`、文档都用这几个。
pub const KEY: &str = "PONTEX_API_KEY";
pub const BASE_URL: &str = "PONTEX_BASE_URL";

/// 某一类型号的变量名：`PONTEX_VISION_MODEL`。
pub fn model_var(ty: &str) -> String {
    format!("PONTEX_{}_MODEL", ty.to_ascii_uppercase())
}

/// 填 Key 的窗口要的。
#[derive(Debug, serde::Serialize)]
pub struct Asking {
    pub name: String,
    /// 已经有一把，这次是换新的。
    pub replacing: bool,
}

impl Asking {
    pub fn new(project: &Project) -> Self {
        Self { name: project.name.clone(), replacing: registry::live_key(project).is_some() }
    }
}

/// 这把 Key 设了周期额度的话是多少，写成 `month:200`。用完以后上线的程序会停，存的时候就要让用户知道。
/// 查不到不耽误存。
pub async fn cap(key: super::key::Secret) -> Option<String> {
    let cap = handlers::cap(&super::media::gateway::Gateway::new(key).ok()?, 6).await?;
    Some(format!("{}:{}", cap.period, price::tidy(cap.limit)))
}
