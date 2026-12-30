//! 把 One 内置的 MCP 配进每个装着的 Agent。写文件全走上游引擎的 MCP 同步（和「AI 工具箱」同一条路）。
//! 内置的有两个：「PonteX 媒体生成」和「PonteX AI API 接入」，配法、开关规则完全一样。

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{json, Value};

use super::super::agents::AgentId;
use super::super::core::Core;
use super::super::upstream;
use super::bridge;

/// One 内置的 MCP。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    /// Agent 现在就出图、出视频、做音频。
    Media,
    /// 让用户做的程序在运行时能调模型（`api` 模块）。
    Api,
}

pub const MCP_ID: &str = "pontex";

impl Builtin {
    pub const ALL: [Builtin; 2] = [Builtin::Media, Builtin::Api];

    /// 引擎里这一条的 id，也是各 Agent 配置里的名字。
    pub fn id(self) -> &'static str {
        match self {
            Builtin::Media => MCP_ID,
            Builtin::Api => "pontex-api",
        }
    }

    pub fn of(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.id() == id)
    }

    fn name(self) -> &'static str {
        match self {
            Builtin::Media => "PonteX 媒体生成",
            Builtin::Api => "PonteX AI API 接入",
        }
    }

    /// 写进 Agent 配置的参数，也用来认出配置里哪一条是我们的。两个互不包含。
    pub fn arg(self) -> &'static str {
        match self {
            Builtin::Media => bridge::ARG,
            Builtin::Api => "--pontex-api-mcp",
        }
    }

    /// 开过的 Agent，以及其中 One 自动开的。
    fn opened(self, core: &Core) -> (BTreeSet<AgentId>, BTreeSet<AgentId>) {
        match self {
            Builtin::Media => {
                let state = core.media_state();
                (state.enabled_once, state.auto)
            }
            Builtin::Api => {
                let state = core.api_state();
                (state.enabled_once, state.auto)
            }
        }
    }

    fn edit(self, core: &Core, change: impl FnOnce(&mut BTreeSet<AgentId>, &mut BTreeSet<AgentId>)) -> Result<(), String> {
        match self {
            Builtin::Media => core.edit_media(|m| change(&mut m.enabled_once, &mut m.auto)),
            Builtin::Api => core.edit_api(|a| change(&mut a.enabled_once, &mut a.auto)),
        }
    }
}

/// Agent 启动 One 自己的程序作为标准输入输出的 MCP（见 `bridge`）。配置里没有任何凭据。
fn spec(which: Builtin, exe: &Path) -> Value {
    json!({ "type": "stdio", "command": exe.display().to_string(), "args": [which.arg()] })
}

/// 连着 Key 时：
/// - 只替**接入了 PonteX** 的 Agent 打开，每个一次，之后开关都听用户的（在「AI 工具箱」里关掉就不再打开）。
///   接入 = 主模型走 PonteX（WorkBuddy 是添加了 PonteX 模型）、或者接入时勾了它而它还没装好 / 还在等模型开通。
///   没勾的、以后新装的都不碰：用户在接入页只勾了几个，就只动这几个；
/// - 开着的 Agent 配置里却没有这一条（比如刚装好、还没有配置目录，引擎当时跳过了），补写；
/// - One 换了位置（程序路径变了），所有开着的 Agent 一起改。
///
/// 一个 Agent、一个 MCP 写失败只记日志，不挡别的，下次检测再试。
pub fn ensure(core: &Core, exe: &Path) -> Result<(), String> {
    if !core.connected() {
        return Ok(());
    }
    Builtin::ALL.map(|which| ensure_one(core, exe, which)).into_iter().collect()
}

fn ensure_one(core: &Core, exe: &Path, which: Builtin) -> Result<(), String> {
    let engine = core.engine();
    let (id_, name) = (which.id(), which.name());
    let wanted = spec(which, exe);
    let current = engine.mcp_list()?.into_iter().find(|m| m.id == id_);
    let on = current.as_ref().map(|m| m.on.clone()).unwrap_or_default();
    if current.as_ref().is_none_or(|m| !same(&m.server, &wanted)) {
        if let Err(error) = engine.mcp_save(Some(id_.into()), name, wanted, &on) {
            log::warn!("[PONTEX] {name} 写入有失败，逐个补: {error}");
        }
    }
    // 这一条原来不在（第一次、或引擎的库被重置过）：按全新的来，装着的都打开。
    let once = match current {
        Some(_) => which.opened(core).0,
        None => Default::default(),
    };
    let mut opened = Vec::new();
    let mut theirs = Vec::new();
    for id in AgentId::ALL.into_iter().filter(|id| core.install(*id).usable()) {
        let first = !once.contains(&id) && core.joined(id);
        let repair = on.contains(&id) && !written(which, id);
        if first && on.contains(&id) {
            // 用户自己在工具箱里先开了：记成已开过，但不是我们开的，还原时不撤。
            theirs.push(id);
            if !repair {
                continue;
            }
        }
        if !(first || repair) {
            continue;
        }
        match engine.mcp_toggle(id_, id, true) {
            Ok(()) if first && !theirs.contains(&id) => opened.push(id),
            Ok(()) => {}
            Err(error) => log::warn!("[PONTEX] {name} 配进 {} 失败: {error}", id.key()),
        }
    }
    if opened.is_empty() && theirs.is_empty() {
        return Ok(());
    }
    if !opened.is_empty() {
        log::info!("[PONTEX] {name} 已配进 {}", opened.iter().map(|id| id.key()).collect::<Vec<_>>().join("、"));
    }
    which.edit(core, |once, auto| {
        once.extend(opened.iter().chain(&theirs));
        auto.extend(opened);
    })
}

/// 单个 Agent「还原到接入前」：撤掉我们替它打开的那份。用户自己在工具箱里开的（不在 `auto` 里）不动。
/// 同时忘掉「开过」，以后再接入时照常替它打开。
pub fn forget(core: &Core, id: AgentId) {
    for which in Builtin::ALL {
        let (once, auto) = which.opened(core);
        if auto.contains(&id) {
            if let Err(error) = core.engine().mcp_toggle(which.id(), id, false) {
                log::warn!("[PONTEX] 从 {} 撤掉 {} 失败: {error}", id.key(), which.name());
                continue;
            }
        } else if once.contains(&id) {
            // 开着的是用户自己的：保留，只是下次接入不再算“第一次”。
            continue;
        }
        let _ = which.edit(core, |once, auto| {
            auto.remove(&id);
            once.remove(&id);
        });
    }
}

/// 用户在工具箱里动了这个 Agent 的开关：从此归用户管，「还原到接入前」不再替用户撤，也不再自动打开。
pub fn handed_over(core: &Core, which: Builtin, id: AgentId) {
    let _ = which.edit(core, |once, auto| {
        auto.remove(&id);
        once.insert(id);
    });
}

/// 全部断开：没有 Key 就用不了，两个都从所有 Agent 里撤掉，重新连接时再按新装的一样配上。
pub fn withdraw(core: &Core) {
    for which in Builtin::ALL {
        if let Err(error) = core.engine().mcp_delete(which.id()) {
            log::warn!("[PONTEX] 撤掉 {} 失败: {error}", which.name());
        }
        let _ = which.edit(core, |once, auto| {
            once.clear();
            auto.clear();
        });
    }
}

/// 发现文件 `~/.pontex-one/mcp.json`：本机别的程序（技能附带的 pontex.py）凭它找到 One，
/// 内容就是写进 Agent 配置的那份启动方式，外加工具契约版本。没变就不写。
pub fn publish(exe: &Path) {
    let path = upstream::device_dir().join("mcp.json");
    let mut found = spec(Builtin::Media, exe);
    found["contract"] = json!(super::CONTRACT);
    let bytes = serde_json::to_vec_pretty(&found).unwrap_or_default();
    if std::fs::read(&path).ok().as_deref() == Some(bytes.as_slice()) {
        return;
    }
    if let Err(error) = upstream::write_private(&path, &bytes) {
        log::warn!("[PONTEX] 写不了 mcp.json: {error}");
    }
}

/// 只比启动方式：引擎读回来的定义可能补了别的字段。
fn same(saved: &Value, wanted: &Value) -> bool {
    ["/command", "/args"].iter().all(|pointer| saved.pointer(pointer) == wanted.pointer(pointer))
}

/// 这个 Agent 的配置文件里有没有我们这一条。
fn written(which: Builtin, id: AgentId) -> bool {
    std::fs::read_to_string(upstream::mcp_file(id)).is_ok_and(|text| text.contains(which.arg()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spec_launches_one_itself_without_secrets() {
        let exe = Path::new("/Applications/PonteX One.app/Contents/MacOS/pontex-one");
        let value = spec(Builtin::Media, exe);
        assert_eq!(value["command"], exe.display().to_string());
        assert_eq!(value["args"], json!([bridge::ARG]));
        let mut normalized = value.clone();
        normalized["env"] = json!({});
        assert!(same(&normalized, &value));
        assert!(!same(&spec(Builtin::Media, Path::new("/elsewhere/pontex-one")), &value));
    }

    #[test]
    fn the_two_builtins_are_never_mistaken_for_each_other() {
        // `written` 按参数在配置里找：一个是另一个的一部分就会认错。
        let [media, api] = Builtin::ALL.map(Builtin::arg);
        assert!(!media.contains(api) && !api.contains(media));
        assert_eq!(Builtin::of("pontex-api"), Some(Builtin::Api));
        assert_eq!(Builtin::of("github"), None);
    }
}
