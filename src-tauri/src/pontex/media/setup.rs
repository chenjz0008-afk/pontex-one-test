//! 把媒体 MCP 配进每个装着的 Agent。写文件全走上游引擎的 MCP 同步（和「AI 工具箱」同一条路）。

use std::path::Path;

use serde_json::{json, Value};

use super::super::agents::AgentId;
use super::super::core::Core;
use super::super::upstream;
use super::bridge;

/// 引擎里这一条的 id，也是各 Agent 配置里的名字。
pub const MCP_ID: &str = "pontex";
const NAME: &str = "PonteX 媒体生成";

/// Agent 启动 One 自己的程序作为标准输入输出的 MCP（见 `bridge`）。配置里没有任何凭据。
fn spec(exe: &Path) -> Value {
    json!({ "type": "stdio", "command": exe.display().to_string(), "args": [bridge::ARG] })
}

/// 连着 Key 时：
/// - 只替**接入了 PonteX** 的 Agent 打开，每个一次，之后开关都听用户的（在「AI 工具箱」里关掉就不再打开）。
///   接入 = 主模型走 PonteX（WorkBuddy 是添加了 PonteX 模型）、或者接入时勾了它而它还没装好 / 还在等模型开通。
///   没勾的、以后新装的都不碰：用户在接入页只勾了几个，就只动这几个；
/// - 开着的 Agent 配置里却没有这一条（比如刚装好、还没有配置目录，引擎当时跳过了），补写；
/// - One 换了位置（程序路径变了），所有开着的 Agent 一起改。
///
/// 一个 Agent 写失败只记日志，不挡别的，下次检测再试。
pub fn ensure(core: &Core, exe: &Path) -> Result<(), String> {
    if !core.connected() {
        return Ok(());
    }
    let engine = core.engine();
    let wanted = spec(exe);
    let current = engine.mcp_list()?.into_iter().find(|m| m.id == MCP_ID);
    let on = current.as_ref().map(|m| m.on.clone()).unwrap_or_default();
    if current.as_ref().is_none_or(|m| !same(&m.server, &wanted)) {
        if let Err(error) = engine.mcp_save(Some(MCP_ID.into()), NAME, wanted, &on) {
            log::warn!("[PONTEX] 媒体 MCP 写入有失败，逐个补: {error}");
        }
    }
    // 这一条原来不在（第一次、或引擎的库被重置过）：按全新的来，装着的都打开。
    let once = match current {
        Some(_) => core.media_state().enabled_once,
        None => Default::default(),
    };
    let mut opened = Vec::new();
    let mut theirs = Vec::new();
    for id in AgentId::ALL.into_iter().filter(|id| core.install(*id).usable()) {
        let first = !once.contains(&id) && core.joined(id);
        let repair = on.contains(&id) && !written(id);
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
        match engine.mcp_toggle(MCP_ID, id, true) {
            Ok(()) if first && !theirs.contains(&id) => opened.push(id),
            Ok(()) => {}
            Err(error) => log::warn!("[PONTEX] 媒体 MCP 配进 {} 失败: {error}", id.key()),
        }
    }
    if opened.is_empty() && theirs.is_empty() {
        return Ok(());
    }
    if !opened.is_empty() {
        log::info!("[PONTEX] 媒体 MCP 已配进 {}", opened.iter().map(|id| id.key()).collect::<Vec<_>>().join("、"));
    }
    core.edit_media(|m| {
        m.enabled_once.extend(opened.iter().chain(&theirs));
        m.auto.extend(opened);
    })
}

/// 单个 Agent「还原到接入前」：撤掉我们替它打开的那份。用户自己在工具箱里开的（不在 `auto` 里）不动。
/// 同时忘掉「开过」，以后再接入时照常替它打开。
pub fn forget(core: &Core, id: AgentId) {
    let media = core.media_state();
    if media.auto.contains(&id) {
        if let Err(error) = core.engine().mcp_toggle(MCP_ID, id, false) {
            log::warn!("[PONTEX] 从 {} 撤掉媒体 MCP 失败: {error}", id.key());
            return;
        }
    } else if media.enabled_once.contains(&id) {
        // 开着的是用户自己的：保留，只是下次接入不再算“第一次”。
        return;
    }
    let _ = core.edit_media(|m| {
        m.auto.remove(&id);
        m.enabled_once.remove(&id);
    });
}

/// 用户在工具箱里动了这个 Agent 的开关：从此归用户管，「还原到接入前」不再替用户撤。
pub fn handed_over(core: &Core, id: AgentId) {
    if core.media_state().auto.contains(&id) {
        let _ = core.edit_media(|m| {
            m.auto.remove(&id);
            m.enabled_once.insert(id);
        });
    } else {
        let _ = core.edit_media(|m| {
            m.enabled_once.insert(id);
        });
    }
}

/// 发现文件 `~/.pontex-one/mcp.json`：本机别的程序（技能附带的 pontex.py）凭它找到 One，
/// 内容就是写进 Agent 配置的那份启动方式，外加工具契约版本。没变就不写。
pub fn publish(exe: &Path) {
    let path = upstream::device_dir().join("mcp.json");
    let mut found = spec(exe);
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
fn written(id: AgentId) -> bool {
    std::fs::read_to_string(upstream::mcp_file(id)).is_ok_and(|text| text.contains(bridge::ARG))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spec_launches_one_itself_without_secrets() {
        let exe = Path::new("/Applications/PonteX One.app/Contents/MacOS/pontex-one");
        let value = spec(exe);
        assert_eq!(value["command"], exe.display().to_string());
        assert_eq!(value["args"], json!([bridge::ARG]));
        let mut normalized = value.clone();
        normalized["env"] = json!({});
        assert!(same(&normalized, &value));
        assert!(!same(&spec(Path::new("/elsewhere/pontex-one")), &value));
    }
}
