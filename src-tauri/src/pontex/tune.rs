//! One 在 Gemini CLI、Grok 的配置里另外写的几项。上游引擎只管关键字段（地址、Key、模型），
//! 这几项是走 PonteX 时才需要的，所以切到 PonteX 时写、切走时撤。
//!
//! 规矩：只动自己写过、用户没改过的。每写一项都记下写了什么（`Tuned`）：
//! - 文件里没有这一项，或者还是上次写的值：写成这次要的值；
//! - 用户改成了别的：不碰，也不再记；
//! - 撤的时候，只删还是自己写的那个值的项。
//!
//! 为什么要写（2026-12-23 用 Gemini CLI 0.74.1、Grok 1.0.116 实测）：
//! - Gemini CLI 的联网搜索、读网页、压缩、死循环检测等后台请求用它自己写死的模型名。中台对不上
//!   这个名字时回 404，CLI 会不停地重发（29 秒 1.2 万次），界面一直「思考中」，还会把这把 Key
//!   的请求频率打满。按这把 Key 实际能用的模型把这些名字改指过去（`modelConfigs.customOverrides`）。
//!   联网搜索固定指到最新的 Flash：`gemini-3-flash-preview` 带上 CLI 的长提示词会超时。
//! - Gemini CLI 把 One 装的这份当成 npm 全局安装，默认自己跑 `npm install -g` 更新，结果是电脑
//!   上多出一份、或者报英文的「更新失败」。One 装的才关掉它自己的更新（`general.*`），更新由 One 管。
//! - 项目里有 `.env` 时，Gemini CLI 只读那一个，不再读 `~/.gemini/.env` 里的 PonteX Key，一打开就说没有
//!   Key（AI API 接入正好会往项目里写 `.env`）：让它不读项目里的（`advanced.ignoreLocalEnv`）。
//! - Grok 的联网搜索默认用 xAI 自家的模型，不走中台就没有这个工具：指到中台的模型
//!   （`models.web_search`，模型表里另有 `supports_backend_search`）。
//! - Grok 的模型列表里有它内置的 Grok 4.6 / 4.5，选了会直接连 xAI，没有 xAI 账号就一直转圈：
//!   列表只放走中台的（`models.allowed_models`），用户自己加的模型表照样放进去。
//! - Grok 启动时会去 x.ai 拉远端设置和模型目录，国内连不上：关掉（`features.remote_fetch`）。

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use toml_edit::{DocumentMut, Item, Table};

use super::agents::AgentId;
use super::upstream;

/// One 写进去、还归 One 管的项。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tuned {
    /// 键路径和写进去的值。
    pub keys: Vec<(Vec<String>, Value)>,
    /// Gemini CLI `modelConfigs.customOverrides` 里 One 加的条目。
    pub entries: Vec<Value>,
}

impl Tuned {
    fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.entries.is_empty()
    }
}

/// 这次要写成什么样。
pub struct Ctx<'a> {
    /// 主模型（中台的规范名，如 `google/gemini-3.1-pro-preview`）。
    pub main: &'a str,
    /// Gemini 原生入口能调的模型（规范名）；`None` 是没查到。
    pub native: Option<&'a [String]>,
    /// Agent 是 One 装的。
    pub managed: bool,
}

/// 切到 PonteX 之后调用。返回之后要记下的（没有要管的就是 `None`）。
pub fn apply(id: AgentId, ctx: &Ctx<'_>, before: Option<&Tuned>) -> Result<Option<Tuned>, String> {
    match id {
        AgentId::GeminiCli => edit_json(&upstream::gemini_settings(), before, gemini_wanted(ctx)),
        AgentId::GrokBuild => edit_toml(&upstream::grok_config(), before, |doc| Some(grok_wanted(ctx, doc))),
        _ => Ok(None),
    }
}

/// 切走之前调用：撤掉自己写的、用户没改过的。
pub fn remove(id: AgentId, before: &Tuned) -> Result<(), String> {
    match id {
        AgentId::GeminiCli => edit_json(&upstream::gemini_settings(), Some(before), Tuned::default()).map(|_| ()),
        AgentId::GrokBuild => edit_toml(&upstream::grok_config(), Some(before), |_| None).map(|_| ()),
        _ => Ok(()),
    }
}

// ---------- Gemini CLI ----------

/// Gemini CLI 0.74.1 自己会用到的模型名（主对话、后台请求、/model 里能选的）。
const GEMINI_BUILTIN: &[&str] = &[
    "gemini-3-pro-preview",
    "gemini-3.1-pro-preview",
    "gemini-3.1-pro-preview-customtools",
    "gemini-2.5-pro",
    "gemini-3-flash-preview",
    "gemini-3.8-flash",
    "gemini-3.5-flash",
    "gemini-3-flash",
    "gemini-2.5-flash",
    "gemini-3.1-flash-lite",
    "gemini-3.5-flash-lite",
    "gemini-3.1-flash-lite-preview",
    "gemini-2.5-flash-lite",
];

/// 联网搜索、读网页用的配置名（不是模型名）：只改这几项，别的后台请求不受影响。
const GEMINI_WEB_ALIASES: &[&str] = &["web-search", "web-fetch", "web-fetch-fallback"];

/// 中台的规范名去掉厂商前缀。Gemini CLI 只认 `gemini-` 开头的名字是 Gemini 3：带着 `google/`
/// 会退回旧版的工具说明、不开高思考、工具读到的图片不按多模态交给模型（0.74.1 实测）。
pub fn gemini_short(id: &str) -> &str {
    id.strip_prefix("google/").unwrap_or(id)
}

fn gemini_wanted(ctx: &Ctx<'_>) -> Tuned {
    let mut wanted = Tuned::default();
    if let Some(native) = ctx.native {
        let short: Vec<&str> = native.iter().map(|id| gemini_short(id)).collect();
        let main = gemini_short(ctx.main);
        let flash = best(&short, "-flash").unwrap_or(main);
        let lite = best(&short, "-flash-lite").unwrap_or(flash);
        let entry = |from: &str, to: &str| json!({ "match": { "model": from }, "modelConfig": { "model": to } });
        for alias in GEMINI_WEB_ALIASES {
            wanted.entries.push(entry(alias, flash));
        }
        for name in GEMINI_BUILTIN {
            if short.contains(name) {
                continue;
            }
            let to = if name.ends_with("-flash-lite") || name.ends_with("-flash-lite-preview") {
                lite
            } else if name.contains("-flash") {
                flash
            } else {
                main
            };
            wanted.entries.push(entry(name, to));
        }
    }
    if ctx.managed {
        for key in ["enableAutoUpdate", "enableAutoUpdateNotification"] {
            wanted.keys.push((vec!["general".into(), key.into()], Value::Bool(false)));
        }
    }
    wanted.keys.push((vec!["advanced".into(), "ignoreLocalEnv".into()], Value::Bool(true)));
    wanted
}

/// 已经写过「不读项目里的 .env」（0.16.0 起才写）。
pub fn ignores_project_env(tuned: &Tuned) -> bool {
    tuned.keys.iter().any(|(path, _)| path.last().is_some_and(|key| key == "ignoreLocalEnv"))
}

/// `gemini-<版本>{suffix}` 里版本最高的一个（只认版本号，不认 `-preview` 这类变体）。
fn best<'a>(models: &[&'a str], suffix: &str) -> Option<&'a str> {
    models
        .iter()
        .copied()
        .filter(|id| {
            id.strip_prefix("gemini-")
                .and_then(|rest| rest.strip_suffix(suffix))
                .is_some_and(|v| v.starts_with(|c: char| c.is_ascii_digit()) && v.chars().all(|c| c.is_ascii_digit() || c == '.'))
        })
        .max_by(|a, b| version(a).cmp(&version(b)))
}

fn version(id: &str) -> Vec<u32> {
    id.split(|c: char| !c.is_ascii_digit()).filter_map(|p| p.parse().ok()).collect()
}

fn edit_json(path: &Path, before: Option<&Tuned>, wanted: Tuned) -> Result<Option<Tuned>, String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut doc: Value = if text.trim().is_empty() {
        Value::Object(Map::new())
    } else {
        // 带注释的设置文件（Gemini CLI 允许）写回去会丢注释：不动它，宁可不调。
        serde_json::from_str(&text).map_err(|_| "GEMINI_SETTINGS_HAS_COMMENTS".to_string())?
    };
    if !doc.is_object() {
        return Err("GEMINI_SETTINGS_NOT_OBJECT".into());
    }
    let empty = Tuned::default();
    let before = before.unwrap_or(&empty);
    let mut kept = Tuned::default();

    for (path_keys, value) in &before.keys {
        if !wanted.keys.iter().any(|(p, _)| p == path_keys) && get_json(&doc, path_keys) == Some(value) {
            remove_json(&mut doc, path_keys);
        }
    }
    for (path_keys, value) in &wanted.keys {
        let ours = before.keys.iter().find(|(p, _)| p == path_keys).map(|(_, v)| v);
        match get_json(&doc, path_keys) {
            None => {}
            Some(current) if Some(current) == ours => {}
            // 用户自己写的（哪怕正好是同一个值）：不接管，撤的时候也不删。
            Some(_) => continue,
        }
        set_json(&mut doc, path_keys, value.clone());
        kept.keys.push((path_keys.clone(), value.clone()));
    }

    let list_path = ["modelConfigs", "customOverrides"];
    let mut list: Vec<Value> = doc
        .pointer("/modelConfigs/customOverrides")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    list.retain(|item| !before.entries.contains(item));
    for item in &wanted.entries {
        // 用户自己给同一个名字写了改指：听用户的。
        let taken = list.iter().any(|other| other.pointer("/match/model") == item.pointer("/match/model"));
        if !taken {
            list.push(item.clone());
            kept.entries.push(item.clone());
        }
    }
    let list_keys: Vec<String> = list_path.iter().map(|s| s.to_string()).collect();
    if list.is_empty() {
        remove_json(&mut doc, &list_keys);
    } else {
        set_json(&mut doc, &list_keys, Value::Array(list));
    }

    let same = if text.trim().is_empty() {
        doc.as_object().is_some_and(Map::is_empty)
    } else {
        serde_json::from_str::<Value>(&text).ok().as_ref() == Some(&doc)
    };
    if !same {
        let next = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())? + "\n";
        upstream::write_private(path, next.as_bytes())?;
    }
    Ok((!kept.is_empty()).then_some(kept))
}

fn get_json<'a>(doc: &'a Value, path: &[String]) -> Option<&'a Value> {
    path.iter().try_fold(doc, |node, key| node.get(key))
}

fn set_json(doc: &mut Value, path: &[String], value: Value) {
    let mut node = doc;
    for key in &path[..path.len() - 1] {
        let map = node.as_object_mut().expect("checked object");
        let child = map.entry(key.clone()).or_insert_with(|| Value::Object(Map::new()));
        if !child.is_object() {
            *child = Value::Object(Map::new());
        }
        node = child;
    }
    node.as_object_mut().expect("checked object").insert(path[path.len() - 1].clone(), value);
}

/// 删掉这一项；删完变空的上层对象一起删。
fn remove_json(doc: &mut Value, path: &[String]) {
    fn go(node: &mut Value, path: &[String]) -> bool {
        let Some(map) = node.as_object_mut() else { return false };
        if path.len() == 1 {
            map.remove(&path[0]);
        } else if let Some(child) = map.get_mut(&path[0]) {
            if go(child, &path[1..]) {
                map.remove(&path[0]);
            }
        }
        map.is_empty()
    }
    go(doc, path);
}

// ---------- Grok ----------

fn grok_wanted(ctx: &Ctx<'_>, doc: &DocumentMut) -> Tuned {
    // 列表里放：中台的模型（`x-ai/` 开头），加上用户自己的其他模型表。
    let mut allowed = vec![Value::String("x-ai/*".into())];
    if let Some(tables) = doc.get("model").and_then(Item::as_table_like) {
        for (name, item) in tables.iter() {
            if item.is_table_like() && !name.starts_with("x-ai/") {
                allowed.push(Value::String(name.to_string()));
            }
        }
    }
    Tuned {
        keys: vec![
            (vec!["models".into(), "web_search".into()], Value::String(ctx.main.into())),
            (vec!["models".into(), "allowed_models".into()], Value::Array(allowed)),
            (vec!["features".into(), "remote_fetch".into()], Value::Bool(false)),
        ],
        entries: Vec::new(),
    }
}

fn edit_toml(
    path: &Path,
    before: Option<&Tuned>,
    wanted: impl FnOnce(&DocumentMut) -> Option<Tuned>,
) -> Result<Option<Tuned>, String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut doc: DocumentMut = text.parse().map_err(|_| "GROK_CONFIG_UNREADABLE".to_string())?;
    let wanted = wanted(&doc).unwrap_or_default();
    let empty = Tuned::default();
    let before = before.unwrap_or(&empty);
    let mut kept = Tuned::default();

    for (keys, value) in &before.keys {
        if !wanted.keys.iter().any(|(p, _)| p == keys) && get_toml(&doc, keys).as_ref() == Some(value) {
            remove_toml(&mut doc, keys);
        }
    }
    for (keys, value) in &wanted.keys {
        let ours = before.keys.iter().find(|(p, _)| p == keys).map(|(_, v)| v);
        match get_toml(&doc, keys) {
            None => {}
            Some(current) if Some(&current) == ours => {}
            Some(_) => continue,
        }
        set_toml(&mut doc, keys, value);
        kept.keys.push((keys.clone(), value.clone()));
    }
    let next = doc.to_string();
    if next != text {
        upstream::write_private(path, next.as_bytes())?;
    }
    Ok((!kept.is_empty()).then_some(kept))
}

fn get_toml(doc: &DocumentMut, keys: &[String]) -> Option<Value> {
    let table = doc.get(&keys[0])?.as_table_like()?;
    to_json(table.get(&keys[1])?.as_value()?)
}

fn to_json(value: &toml_edit::Value) -> Option<Value> {
    Some(match value {
        toml_edit::Value::String(s) => Value::String(s.value().clone()),
        toml_edit::Value::Boolean(b) => Value::Bool(*b.value()),
        toml_edit::Value::Integer(i) => json!(*i.value()),
        toml_edit::Value::Array(items) => Value::Array(items.iter().map(to_json).collect::<Option<_>>()?),
        _ => return None,
    })
}

fn to_toml(value: &Value) -> toml_edit::Value {
    match value {
        Value::Bool(b) => (*b).into(),
        Value::String(s) => s.as_str().into(),
        Value::Number(n) => n.as_i64().unwrap_or_default().into(),
        Value::Array(items) => toml_edit::Value::Array(items.iter().map(to_toml).collect()),
        _ => "".into(),
    }
}

fn set_toml(doc: &mut DocumentMut, keys: &[String], value: &Value) {
    let item = doc.entry(&keys[0]).or_insert_with(|| Item::Table(Table::new()));
    if !item.is_table_like() {
        *item = Item::Table(Table::new());
    }
    if let Some(table) = item.as_table_like_mut() {
        table.insert(&keys[1], Item::Value(to_toml(value)));
    }
}

fn remove_toml(doc: &mut DocumentMut, keys: &[String]) {
    let emptied = match doc.get_mut(&keys[0]).and_then(Item::as_table_like_mut) {
        Some(table) => {
            table.remove(&keys[1]);
            table.is_empty()
        }
        None => false,
    };
    if emptied {
        doc.remove(&keys[0]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn native(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    /// 2026-12-23 测试 Key 的原生目录。
    fn today() -> Vec<String> {
        native(&[
            "google/gemini-3-flash-preview",
            "google/gemini-3.1-flash-lite",
            "google/gemini-3.1-flash-lite-preview",
            "google/gemini-3.1-pro-preview",
            "google/gemini-3.1-pro-preview-customtools",
            "google/gemini-3.5-flash",
            "google/gemini-3.5-flash-lite",
            "google/gemini-3.6-flash",
            "google/gemini-3.7-flash",
            "google/gemini-3.8-flash",
            "google/gemini-4-argon",
        ])
    }

    fn target(tuned: &Tuned, from: &str) -> Option<String> {
        tuned
            .entries
            .iter()
            .find(|e| e.pointer("/match/model").and_then(Value::as_str) == Some(from))
            .and_then(|e| e.pointer("/modelConfig/model"))
            .and_then(Value::as_str)
            .map(str::to_string)
    }

    #[test]
    fn gemini_points_missing_builtin_names_at_what_the_key_has() {
        let list = today();
        let t = gemini_wanted(&Ctx { main: "google/gemini-3.1-pro-preview", native: Some(&list), managed: true });
        assert_eq!(target(&t, "web-search").as_deref(), Some("gemini-3.8-flash"));
        assert_eq!(target(&t, "gemini-3-pro-preview").as_deref(), Some("gemini-3.1-pro-preview"));
        assert_eq!(target(&t, "gemini-2.5-pro").as_deref(), Some("gemini-3.1-pro-preview"));
        assert_eq!(target(&t, "gemini-3-flash").as_deref(), Some("gemini-3.8-flash"));
        assert_eq!(target(&t, "gemini-2.5-flash").as_deref(), Some("gemini-3.8-flash"));
        assert_eq!(target(&t, "gemini-2.5-flash-lite").as_deref(), Some("gemini-3.5-flash-lite"));
        // 有的不改。
        assert_eq!(target(&t, "gemini-3-flash-preview"), None);
        assert_eq!(target(&t, "gemini-3.1-flash-lite"), None);
        assert_eq!(t.keys.len(), 3);
    }

    #[test]
    fn gemini_leaves_updates_alone_when_not_ours_and_models_when_unknown() {
        let t = gemini_wanted(&Ctx { main: "google/gemini-3.1-pro-preview", native: None, managed: false });
        assert!(t.entries.is_empty());
        assert!(ignores_project_env(&t) && t.keys.len() == 1, "项目里的 .env 不能把 PonteX 的 Key 挡掉");
    }

    #[test]
    fn json_edit_respects_the_user_and_cleans_up_after_itself() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(
            &path,
            r#"{"security":{"auth":{"selectedType":"gemini-api-key"}},"general":{"enableAutoUpdate":true},
               "modelConfigs":{"customOverrides":[{"match":{"model":"web-search"},"modelConfig":{"model":"mine"}}]}}"#,
        )
        .unwrap();
        let list = today();
        let ctx = Ctx { main: "google/gemini-3.1-pro-preview", native: Some(&list), managed: true };
        let kept = edit_json(&path, None, gemini_wanted(&ctx)).unwrap().unwrap();
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        // 用户自己开着自动更新、自己改指了搜索：都不动。
        assert_eq!(doc.pointer("/general/enableAutoUpdate"), Some(&Value::Bool(true)));
        assert_eq!(doc.pointer("/general/enableAutoUpdateNotification"), Some(&Value::Bool(false)));
        let list_after = doc.pointer("/modelConfigs/customOverrides").unwrap().as_array().unwrap();
        assert!(list_after.contains(&json!({"match":{"model":"web-search"},"modelConfig":{"model":"mine"}})));
        assert!(!kept.entries.iter().any(|e| e.pointer("/match/model") == Some(&json!("web-search"))));
        // 撤：只剩用户的东西。
        edit_json(&path, Some(&kept), Tuned::default()).unwrap();
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            doc,
            json!({"security":{"auth":{"selectedType":"gemini-api-key"}},"general":{"enableAutoUpdate":true},
                   "modelConfigs":{"customOverrides":[{"match":{"model":"web-search"},"modelConfig":{"model":"mine"}}]}})
        );
    }

    #[test]
    fn json_edit_refuses_files_with_comments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let text = "{\n  // mine\n  \"a\": 1\n}\n";
        std::fs::write(&path, text).unwrap();
        let list = today();
        let ctx = Ctx { main: "google/gemini-3.1-pro-preview", native: Some(&list), managed: true };
        assert!(edit_json(&path, None, gemini_wanted(&ctx)).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn json_edit_updates_its_own_values_when_the_model_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let list = today();
        let first = edit_json(&path, None, gemini_wanted(&Ctx { main: "google/gemini-3.1-pro-preview", native: Some(&list), managed: true }))
            .unwrap()
            .unwrap();
        let second = edit_json(&path, Some(&first), gemini_wanted(&Ctx { main: "google/gemini-3.8-flash", native: Some(&list), managed: false }))
            .unwrap()
            .unwrap();
        let doc: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(doc.get("general").is_none(), "不是 One 装的了：撤掉关自动更新");
        assert_eq!(target(&second, "gemini-3-pro-preview").as_deref(), Some("gemini-3.8-flash"));
        let list_after = doc.pointer("/modelConfigs/customOverrides").unwrap().as_array().unwrap();
        assert_eq!(list_after.len(), second.entries.len(), "旧的条目换掉，不重复");
    }

    #[test]
    fn toml_edit_points_grok_at_pontex_and_restores() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let original = "[models]\ndefault = \"x-ai/grok-4.7\"\n\n[model.\"x-ai/grok-4.7\"]\nmodel = \"x-ai/grok-4.7\"\n\n[model.mine]\nmodel = \"m\"\n";
        std::fs::write(&path, original).unwrap();
        let ctx = Ctx { main: "x-ai/grok-4.7", native: None, managed: true };
        let kept = edit_toml(&path, None, |doc| Some(grok_wanted(&ctx, doc))).unwrap().unwrap();
        let doc: DocumentMut = std::fs::read_to_string(&path).unwrap().parse().unwrap();
        assert_eq!(doc["models"]["web_search"].as_str(), Some("x-ai/grok-4.7"));
        let allowed: Vec<&str> = doc["models"]["allowed_models"].as_array().unwrap().iter().filter_map(|v| v.as_str()).collect();
        assert_eq!(allowed, vec!["x-ai/*", "mine"]);
        assert_eq!(doc["features"]["remote_fetch"].as_bool(), Some(false));
        edit_toml(&path, Some(&kept), |_| None).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn toml_edit_keeps_what_the_user_changed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "[models]\ndefault = \"x-ai/grok-4.7\"\n").unwrap();
        let ctx = Ctx { main: "x-ai/grok-4.7", native: None, managed: true };
        let kept = edit_toml(&path, None, |doc| Some(grok_wanted(&ctx, doc))).unwrap().unwrap();
        // 用户自己把远端设置打开了。
        let text = std::fs::read_to_string(&path).unwrap().replace("remote_fetch = false", "remote_fetch = true");
        std::fs::write(&path, &text).unwrap();
        edit_toml(&path, Some(&kept), |_| None).unwrap();
        let doc: DocumentMut = std::fs::read_to_string(&path).unwrap().parse().unwrap();
        assert_eq!(doc["features"]["remote_fetch"].as_bool(), Some(true));
        assert!(doc["models"].get("web_search").is_none());
    }
}
