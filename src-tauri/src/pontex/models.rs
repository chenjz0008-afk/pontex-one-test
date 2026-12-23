//! 给每个 Agent 选模型：随包清单的候选 ∩ 这把 Key 能用的模型。

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use super::agents::AgentId;
use super::key::ModelInfo;

#[derive(Debug, Deserialize)]
struct Manifest {
    agents: BTreeMap<AgentId, AgentManifest>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Protocol {
    Messages,
    Responses,
    Gemini,
    Chat,
}

#[derive(Debug, Deserialize)]
pub struct AgentManifest {
    pub protocol: Protocol,
    /// 候选清单的版本。改了某个 Agent 的候选就把它加一：升级后已接入的用户按新清单重备一次配置
    /// （见 `Core::refresh_models`）。没写是 1。
    #[serde(default = "first_revision")]
    pub revision: u32,
    roles: indexmap::IndexMap<String, Role>,
}

fn first_revision() -> u32 {
    1
}

#[derive(Debug, Deserialize)]
struct Role {
    prefer: Vec<String>,
    /// 前缀，或带一个 `*` 的样式：`*` 只匹配版本号（数字和点），如 `openai/gpt-*-sol` 匹配
    /// `openai/gpt-6.2-sol`，不匹配 `openai/gpt-6.2-sol-pro`、`openai/gpt-oss-120b`。
    family: Vec<String>,
    /// 没拿到模型列表（没有额度）时写这个；没写就用 `prefer` 的第一个。
    #[serde(default)]
    default: Option<String>,
    #[serde(default)]
    fallback: Option<String>,
    #[serde(default)]
    optional: bool,
}

pub fn manifest(id: AgentId) -> &'static AgentManifest {
    static MANIFEST: OnceLock<Manifest> = OnceLock::new();
    &MANIFEST
        .get_or_init(|| serde_json::from_str(include_str!("manifest.json")).expect("bundled manifest"))
        .agents[&id]
}

/// 角色 → 模型 id。一定有 `main`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolved {
    pub roles: BTreeMap<String, String>,
    /// 主模型的上下文长度，来自网关；没有就不写。
    pub context: Option<u64>,
}

impl Resolved {
    pub fn main(&self) -> &str {
        &self.roles["main"]
    }
    pub fn role(&self, name: &str) -> &str {
        self.roles.get(name).unwrap_or(&self.roles["main"])
    }
    /// 去重后的全部模型，主模型在最前。
    pub fn all(&self) -> Vec<String> {
        let mut out = vec![self.main().to_string()];
        for id in self.roles.values() {
            if !out.contains(id) {
                out.push(id.clone());
            }
        }
        out
    }
}

/// 这个 Agent 能用的文本模型。
pub fn usable<'a>(
    id: AgentId,
    models: &'a [ModelInfo],
    gemini: Option<&[String]>,
) -> Vec<&'a ModelInfo> {
    models
        .iter()
        .filter(|m| m.is_text())
        .filter(|m| match (manifest(id).protocol, gemini) {
            (Protocol::Gemini, Some(native)) => native.iter().any(|n| n == &m.id),
            _ => true,
        })
        .collect()
}

/// `models` 为 `None`：没拿到列表（没有额度），按清单第一候选写，状态会标「未验证」。
/// 返回 `None`：这把 Key 没有这个 Agent 能用的模型，不写配置。
pub fn resolve(
    id: AgentId,
    models: Option<&[ModelInfo]>,
    gemini: Option<&[String]>,
    chosen: Option<&str>,
) -> Option<Resolved> {
    let spec = manifest(id);
    let available = models.map(|list| usable(id, list, gemini));
    let mut roles = BTreeMap::new();
    for (name, role) in &spec.roles {
        let picked = match &available {
            Some(list) => pick(role, list),
            None => role.prefer.first().or(role.default.as_ref()).cloned(),
        };
        let picked = if name == "main" {
            let valid = chosen.filter(|id| {
                available
                    .as_ref()
                    .is_none_or(|list| list.iter().any(|m| m.id == *id))
            });
            valid.map(str::to_string).or(picked)
        } else {
            picked.or_else(|| {
                role.fallback
                    .as_ref()
                    .and_then(|from| roles.get(from).cloned())
            })
        };
        match picked {
            Some(model) => {
                roles.insert(name.clone(), model);
            }
            None if role.optional => {}
            None => return None,
        }
    }
    let context = models
        .into_iter()
        .flatten()
        .find(|m| Some(&m.id) == roles.get("main"))
        .and_then(|m| m.context_length);
    Some(Resolved { roles, context })
}

fn pick(role: &Role, list: &[&ModelInfo]) -> Option<String> {
    if let Some(found) = role.prefer.iter().find_map(|want| {
        list.iter()
            .find(|m| m.id == *want || m.aliases.iter().any(|a| a == want))
    }) {
        return Some(found.id.clone());
    }
    role.family.iter().find_map(|pattern| {
        list.iter()
            .map(|m| m.id.as_str())
            .filter(|id| in_family(pattern, id))
            .max_by(|a, b| by_version(a, b))
            .map(str::to_string)
    })
}

/// 见 [`Role::family`]。
fn in_family(pattern: &str, id: &str) -> bool {
    match pattern.split_once('*') {
        None => id.starts_with(pattern),
        Some((head, tail)) => id
            .strip_prefix(head)
            .and_then(|rest| rest.strip_suffix(tail))
            .is_some_and(|version| {
                version.starts_with(|c: char| c.is_ascii_digit())
                    && version.chars().all(|c| c.is_ascii_digit() || c == '.')
            }),
    }
}

/// 版本高的在后；版本相同，名字短的在后（主版本优先于 `-mini`、`-preview` 这类变体）。
fn by_version(a: &str, b: &str) -> Ordering {
    let numbers = |id: &str| -> Vec<u32> {
        id.split(|c: char| !c.is_ascii_digit())
            .filter(|part| !part.is_empty() && part.len() < 6)
            .filter_map(|part| part.parse().ok())
            .collect()
    };
    numbers(a)
        .cmp(&numbers(b))
        .then_with(|| b.len().cmp(&a.len()))
        .then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(ids: &[&str]) -> Vec<ModelInfo> {
        ids.iter()
            .map(|id| ModelInfo {
                id: id.to_string(),
                aliases: vec![],
                modality: Some("text".into()),
                context_length: Some(200_000),
            })
            .collect()
    }

    #[test]
    fn every_agent_is_in_the_manifest() {
        for id in AgentId::ALL {
            assert!(manifest(id).roles.contains_key("main"), "{id:?}");
        }
    }

    #[test]
    fn claude_fills_all_five_roles_from_what_the_key_can_use() {
        let models = list(&["anthropic/claude-opus-5.5", "anthropic/claude-sonnet-5"]);
        let r = resolve(AgentId::ClaudeCode, Some(&models), None, None).unwrap();
        assert_eq!(r.main(), "anthropic/claude-opus-5.5");
        assert_eq!(r.role("sonnet"), "anthropic/claude-sonnet-5");
        assert_eq!(r.role("haiku"), "anthropic/claude-sonnet-5");
        assert_eq!(r.role("subagent"), "anthropic/claude-sonnet-5");
        assert_eq!(r.context, Some(200_000));
    }

    #[test]
    fn missing_family_writes_nothing() {
        let models = list(&["openai/gpt-6-luna"]);
        assert!(resolve(AgentId::ClaudeCode, Some(&models), None, None).is_none());
        assert!(resolve(AgentId::GrokBuild, Some(&models), None, None).is_none());
        assert!(resolve(AgentId::GrokBuild, None, None, None).is_none());
    }

    #[test]
    fn family_prefers_newer_then_plain_names() {
        let models = list(&["x-ai/grok-4", "x-ai/grok-4.7-mini", "x-ai/grok-4.7", "x-ai/grok-3"]);
        let r = resolve(AgentId::GrokBuild, Some(&models), None, None).unwrap();
        assert_eq!(r.main(), "x-ai/grok-4.7");
    }

    #[test]
    fn gemini_picks_the_newest_flash_then_the_pro() {
        let ids = [
            "google/gemini-3-flash-preview", "google/gemini-3.1-flash-lite", "google/gemini-3.1-pro-preview",
            "google/gemini-3.1-pro-preview-customtools", "google/gemini-3.5-flash", "google/gemini-3.7-flash",
            "google/gemini-3.8-flash", "google/gemini-3.5-flash-lite", "google/gemini-4-argon",
            "google/gemini-robotics-er-2-preview",
        ];
        let models = list(&ids);
        let native: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
        // 中档里最新的：Flash 取版本最高的，不取 -lite、-preview。
        let r = resolve(AgentId::GeminiCli, Some(&models), Some(&native), None).unwrap();
        assert_eq!(r.main(), "google/gemini-3.8-flash");
        // 没有 Flash：用 Gemini CLI 调过的 Pro，不用 Gemini 4。
        let no_flash: Vec<String> = native.iter().filter(|id| !id.contains("flash")).cloned().collect();
        let r = resolve(AgentId::GeminiCli, Some(&models), Some(&no_flash), None).unwrap();
        assert_eq!(r.main(), "google/gemini-3.1-pro-preview");
        // 用户在 One 里选的照旧。
        let r = resolve(AgentId::GeminiCli, Some(&models), Some(&native), Some("google/gemini-4-argon")).unwrap();
        assert_eq!(r.main(), "google/gemini-4-argon");
        // 没拿到列表（没有额度）：按默认写。
        assert_eq!(resolve(AgentId::GeminiCli, None, None, None).unwrap().main(), "google/gemini-3.8-flash");
    }

    #[test]
    fn gemini_only_uses_natively_callable_models() {
        let models = list(&["google/gemini-3.5-pro", "google/gemini-3.5-flash"]);
        let native = vec!["google/gemini-3.5-flash".to_string()];
        let r = resolve(AgentId::GeminiCli, Some(&models), Some(&native), None).unwrap();
        assert_eq!(r.main(), "google/gemini-3.5-flash");
        assert!(resolve(AgentId::GeminiCli, Some(&models), Some(&[]), None).is_none());
    }

    /// 平台 12-17 的模型列表里 OpenAI 的文本模型，加上别家的几个。
    fn catalog() -> Vec<ModelInfo> {
        list(&[
            "openai/gpt-4.1", "openai/gpt-4o", "openai/gpt-4o-2024-11-20", "openai/gpt-5",
            "openai/gpt-5-mini", "openai/gpt-5.1-codex-max", "openai/gpt-5.2-chat", "openai/gpt-5.2-pro",
            "openai/gpt-5.4", "openai/gpt-5.5", "openai/gpt-5.5-pro", "openai/gpt-5.6-luna",
            "openai/gpt-5.6-sol", "openai/gpt-5.6-sol-pro", "openai/gpt-5.6-terra", "openai/gpt-6-astra",
            "openai/gpt-6-astra-pro", "openai/gpt-6-luna", "openai/gpt-6-luna-pro", "openai/gpt-6-sol",
            "openai/gpt-6-sol-pro", "openai/gpt-6.1-sol", "openai/gpt-6.1-sol-pro", "openai/gpt-6.1-terra",
            "openai/gpt-6.2-astra", "openai/gpt-6.2-astra-pro", "openai/gpt-6.2-sol", "openai/gpt-6.2-sol-pro",
            "openai/gpt-6.3-astra", "openai/gpt-chat-latest", "openai/gpt-oss-120b", "openai/gpt-oss-20b",
            "anthropic/claude-opus-5.5", "anthropic/claude-sonnet-5.5", "google/gemini-3.5-pro",
        ])
    }

    #[test]
    fn workbuddy_gets_the_newest_gpt_of_each_price_tier_and_nothing_else() {
        let r = resolve(AgentId::Workbuddy, Some(&catalog()), None, None).unwrap();
        assert_eq!(
            r.all(),
            ["openai/gpt-6.2-sol", "openai/gpt-6.3-astra", "openai/gpt-6.1-terra", "openai/gpt-6-luna"]
        );
        assert_eq!(r.context, Some(200_000));
    }

    #[test]
    fn a_newer_version_in_a_tier_is_taken_without_a_release() {
        let mut models = catalog();
        models.extend(list(&["openai/gpt-6.10-sol", "openai/gpt-6.4-sol-pro", "openai/gpt-7-luna-preview"]));
        let r = resolve(AgentId::Workbuddy, Some(&models), None, None).unwrap();
        assert_eq!(r.main(), "openai/gpt-6.10-sol");
        assert_eq!(r.role("extra3"), "openai/gpt-6-luna");
    }

    #[test]
    fn version_patterns_match_plain_versions_only() {
        let sol = "openai/gpt-*-sol";
        assert!(in_family(sol, "openai/gpt-6.2-sol"));
        assert!(in_family(sol, "openai/gpt-6-sol"));
        for id in ["openai/gpt-6.2-sol-pro", "openai/gpt--sol", "openai/gpt-x6-sol", "openai/gpt-oss-120b", "anthropic/gpt-6-sol"] {
            assert!(!in_family(sol, id), "{id}");
        }
        assert!(in_family("openai/gpt-", "openai/gpt-oss-120b"));
    }

    #[test]
    fn workbuddy_without_a_tier_still_gets_the_others() {
        let models = list(&["openai/gpt-6.1-terra", "openai/gpt-6-luna", "anthropic/claude-opus-5.5"]);
        let r = resolve(AgentId::Workbuddy, Some(&models), None, None).unwrap();
        assert_eq!(r.all(), ["openai/gpt-6.1-terra", "openai/gpt-6-luna"]);
    }

    #[test]
    fn workbuddy_never_falls_back_to_claude() {
        let models = list(&["anthropic/claude-opus-5.5", "anthropic/claude-sonnet-5.5", "google/gemini-3.5-pro"]);
        assert!(resolve(AgentId::Workbuddy, Some(&models), None, None).is_none());
    }

    #[test]
    fn without_a_model_list_workbuddy_writes_the_known_tiers() {
        let r = resolve(AgentId::Workbuddy, None, None, None).unwrap();
        assert_eq!(
            r.all(),
            ["openai/gpt-6.2-sol", "openai/gpt-6.3-astra", "openai/gpt-6.1-terra", "openai/gpt-6-luna"]
        );
        assert_eq!(resolve(AgentId::Codex, None, None, None).unwrap().main(), "openai/gpt-6.3-astra");
    }

    #[test]
    fn only_workbuddy_codex_and_gemini_changed_their_candidates() {
        for id in AgentId::ALL {
            let expected = if matches!(id, AgentId::Workbuddy | AgentId::Codex | AgentId::GeminiCli) { 2 } else { 1 };
            assert_eq!(manifest(id).revision, expected, "{id:?}");
        }
    }

    #[test]
    fn user_choice_wins_only_while_the_key_still_allows_it() {
        let models = list(&["openai/gpt-6-luna", "openai/gpt-5.5"]);
        let pick = |c| resolve(AgentId::Codex, Some(&models), None, Some(c)).unwrap();
        assert_eq!(pick("openai/gpt-5.5").main(), "openai/gpt-5.5");
        assert_eq!(pick("openai/gone").main(), "openai/gpt-6-luna");
    }

    #[test]
    fn codex_gets_the_newest_astra_then_luna() {
        assert_eq!(resolve(AgentId::Codex, Some(&catalog()), None, None).unwrap().main(), "openai/gpt-6.3-astra");
        let mut newer = catalog();
        newer.extend(list(&["openai/gpt-6.4-astra", "openai/gpt-6.4-astra-pro"]));
        assert_eq!(resolve(AgentId::Codex, Some(&newer), None, None).unwrap().main(), "openai/gpt-6.4-astra");
        // 这把 Key 用不了 Astra：退回原来的 Luna，不会落到 gpt-oss 这类。
        let no_astra = list(&["openai/gpt-6-luna", "openai/gpt-oss-120b", "openai/gpt-6.2-sol"]);
        assert_eq!(resolve(AgentId::Codex, Some(&no_astra), None, None).unwrap().main(), "openai/gpt-6-luna");
        // 用户自己选过的照旧。
        assert_eq!(resolve(AgentId::Codex, Some(&catalog()), None, Some("openai/gpt-6.2-sol")).unwrap().main(), "openai/gpt-6.2-sol");
    }
}
