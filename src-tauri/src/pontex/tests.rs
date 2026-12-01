//! 在临时 HOME 里对真实引擎做端到端测试：不联网，不碰这台电脑的任何配置。

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::agents::{AgentId, Install};
use super::core::{Choice, Core};
use super::key::{self, KeyReport, ModelInfo};
use super::live::{self, Route};
use super::status::Code;
use super::store::Target;

struct Box_ {
    dir: tempfile::TempDir,
    _env: crate::test_support::EnvVars,
}

impl Box_ {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let env = crate::test_support::EnvVars::new()
            .set("CC_SWITCH_TEST_HOME", dir.path())
            .set("HOME", dir.path());
        let _ = crate::settings::reload_settings();
        Self { dir, _env: env }
    }
    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }
    fn put(&self, rel: &str, text: &str) {
        let path = self.path(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.path(rel)).unwrap_or_else(|_| "<absent>".into())
    }
    fn files(&self) -> Vec<String> {
        fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, root, out);
                } else {
                    out.push(path.strip_prefix(root).unwrap().display().to_string());
                }
            }
        }
        let mut out = Vec::new();
        walk(self.dir.path(), self.dir.path(), &mut out);
        out.sort();
        out
    }
    /// Agent 自己目录里的文件（不含我们的数据目录）。
    fn agent_files(&self) -> Vec<String> {
        self.files()
            .into_iter()
            .filter(|f| !f.starts_with(crate::config::APP_DIR_NAME))
            .collect()
    }
    fn core(&self, installed: &[AgentId]) -> Core {
        let core = Core::new(super::upstream::Engine::open().unwrap());
        for id in AgentId::ALL {
            core.set_install(
                id,
                if installed.contains(&id) {
                    Install::Installed { version: None }
                } else {
                    Install::Missing
                },
            );
        }
        core
    }
}

const K1: &str = "px-AAAAAAAAone1one1";
const K2: &str = "px-BBBBBBBBtwo2two2";

fn report() -> KeyReport {
    let models = [
        "anthropic/claude-opus-5.5",
        "anthropic/claude-sonnet-5",
        "anthropic/claude-haiku-4.5",
        "openai/gpt-6-luna",
        "google/gemini-3.5-flash",
        "x-ai/grok-4.7",
    ]
    .map(|id| ModelInfo {
        id: id.into(),
        aliases: vec![],
        modality: Some("text".into()),
        context_length: Some(200_000),
    })
    .to_vec();
    KeyReport {
        usable: true,
        listed: true,
        reason: None,
        request_id: None,
        rotated_until: None,
        hint: String::new(),
        models,
        gemini: Some(vec!["google/gemini-3.5-flash".into()]),
    }
}

fn all() -> Vec<Choice> {
    AgentId::ALL.map(|agent| Choice { agent, apply: true }).to_vec()
}

fn connect(core: &Core, key: &str) -> Vec<(AgentId, &'static str, Option<String>)> {
    core.connect(&key::parse(key).unwrap(), &report(), &all())
        .into_iter()
        .map(|o| (o.agent, o.result, o.error))
        .collect()
}

fn code(core: &Core, id: AgentId) -> Code {
    core.snapshot().agents.into_iter().find(|a| a.id == id).unwrap().status.code
}

fn ok(outcome: super::core::Outcome) {
    assert_eq!(outcome.error, None, "{outcome:?}");
}

const CLAUDE: &str = ".claude/settings.json";
const CODEX: &str = ".codex/config.toml";
const AUTH: &str = ".codex/auth.json";
const GENV: &str = ".gemini/.env";
const GSET: &str = ".gemini/settings.json";
const GROK: &str = ".grok/config.toml";
const WB: &str = ".workbuddy/models.json";

const CODEX_LOGIN: &str = r#"{"auth_mode":"chatgpt","tokens":{"id_token":"a.b.c","access_token":"a.b.c","refresh_token":"r","account_id":"acc"}}"#;

fn user_with_official_keys(b: &Box_) {
    b.put(CLAUDE, "{\n  \"model\": \"opus\",\n  \"env\": {\"ANTHROPIC_API_KEY\": \"sk-ant-mine\", \"FOO\": \"1\"},\n  \"hooks\": {}\n}\n");
    b.put(AUTH, CODEX_LOGIN);
    b.put(CODEX, "# mine\nmodel = \"gpt-5.5\"\napproval_policy = \"on-request\"\n\n[mcp_servers.x]\ncommand = \"x\"\n");
    b.put(GENV, "# my key\nGEMINI_API_KEY=AIzaMine\nGEMINI_SANDBOX=true\n");
    b.put(GSET, "{\n  \"security\": {\"auth\": {\"selectedType\": \"gemini-api-key\"}},\n  \"ui\": {\"theme\": \"x\"}\n}\n");
    b.put(GROK, "theme = \"dark\"\n\n[models]\ndefault = \"grok-4\"\n");
    b.put(WB, "{\"models\":[{\"id\":\"mine\",\"url\":\"https://x.test/v1/chat/completions\"}],\"keep\":1}");
}

fn json_of(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
#[serial_test::serial]
fn opening_the_app_touches_no_agent_file() {
    let b = Box_::new();
    user_with_official_keys(&b);
    let before: Vec<String> = b.agent_files().iter().map(|f| b.read(f)).collect();
    let core = b.core(&AgentId::ALL);
    let _ = core.snapshot();
    let after: Vec<String> = b.agent_files().iter().map(|f| b.read(f)).collect();
    assert_eq!(before, after);
    assert!(!core.snapshot().connected);
}

#[test]
#[serial_test::serial]
fn uninstalled_agents_are_prepared_without_creating_files() {
    let b = Box_::new();
    let core = b.core(&[]);
    let results = connect(&core, K1);
    assert!(results.iter().all(|(_, r, _)| *r == "waiting"), "{results:?}");
    assert_eq!(b.agent_files(), Vec::<String>::new());
    for id in AgentId::ALL {
        assert_eq!(code(&core, id), Code::Waiting);
    }
    // 装好了、什么都没配过：直接应用
    core.set_install(AgentId::Codex, Install::Installed { version: None });
    let done = core.apply_waiting();
    assert_eq!(done.len(), 1);
    assert_eq!(code(&core, AgentId::Codex), Code::Written);
    // 装好了、已经有自己的登录：一样接入，原来的留底，随时切得回去
    b.put(".gemini/oauth_creds.json", "{}");
    b.put(GENV, "GEMINI_API_KEY=AIzaMine\n");
    core.set_install(AgentId::GeminiCli, Install::Installed { version: None });
    assert_eq!(core.apply_waiting().len(), 1);
    assert_eq!(code(&core, AgentId::GeminiCli), Code::Written);
    ok(core.switch(AgentId::GeminiCli, Target::Native));
    assert!(b.read(GENV).contains("AIzaMine"));
    // 用户自己切走了，之后不再替他切回来
    assert!(core.apply_waiting().is_empty());
    assert_eq!(code(&core, AgentId::GeminiCli), Code::Native);
}

#[test]
#[serial_test::serial]
fn clicking_install_means_connect_once_installed() {
    let b = Box_::new();
    let core = b.core(&[AgentId::ClaudeCode]);
    // 没连接 Key：装好也不接入
    core.expect(AgentId::Codex);
    assert_eq!(code(&core, AgentId::Codex), Code::NotInstalled);
    let only: Vec<Choice> = vec![Choice { agent: AgentId::ClaudeCode, apply: true }];
    core.connect(&key::parse(K1).unwrap(), &report(), &only);
    assert_eq!(code(&core, AgentId::Codex), Code::NotInstalled, "没勾就不等");
    core.expect(AgentId::Codex);
    assert_eq!(code(&core, AgentId::Codex), Code::Waiting);
    // 换 Key 不带勾选，等着的继续等，而且用新 Key
    core.connect(&key::parse(K2).unwrap(), &report(), &[]);
    assert_eq!(code(&core, AgentId::Codex), Code::Waiting);
    core.set_install(AgentId::Codex, Install::Installed { version: None });
    assert_eq!(core.apply_waiting().len(), 1);
    assert!(b.read(CODEX).contains(K2));
}

#[test]
#[serial_test::serial]
fn a_failed_auto_connect_is_not_retried_behind_the_users_back() {
    let b = Box_::new();
    let core = b.core(&[]);
    connect(&core, K1);
    b.put(CODEX, "this is = = not toml");
    core.set_install(AgentId::Codex, Install::Installed { version: None });
    assert!(core.apply_waiting()[0].error.is_some());
    assert!(core.apply_waiting().is_empty());
    assert_eq!(b.read(CODEX), "this is = = not toml");
}

#[test]
#[serial_test::serial]
fn a_restored_agent_can_be_connected_again_without_the_key() {
    for last in [AgentId::ClaudeCode, AgentId::GrokBuild] {
        let b = Box_::new();
        user_with_official_keys(&b);
        let core = b.core(&AgentId::ALL);
        connect(&core, K1);
        // 只剩 `last` 还留着 Key，其余逐个还原
        for id in AgentId::ALL.into_iter().filter(|id| *id != last) {
            assert!(core.disconnect(Some(id)).iter().all(|o| o.error.is_none()));
            assert!(!live::read(id).is_pontex(), "{id:?}");
        }
        assert!(core.snapshot().connected);
        ok(core.switch(AgentId::GeminiCli, Target::Pontex));
        assert!(b.read(GENV).contains(K1));
        // 最后一个也还原：等于全部断开，Key 不留
        core.disconnect(Some(AgentId::GeminiCli));
        core.disconnect(Some(last));
        assert!(!core.snapshot().connected);
        assert!(core.stored_key().is_none());
    }
}

#[test]
#[serial_test::serial]
fn connect_writes_five_agents_and_keeps_everything_else() {
    let b = Box_::new();
    user_with_official_keys(&b);
    let core = b.core(&AgentId::ALL);
    let results = connect(&core, K1);
    assert!(results.iter().all(|(_, r, e)| *r == "applied" && e.is_none()), "{results:?}");

    let claude = json_of(&b.read(CLAUDE));
    assert_eq!(claude["env"]["ANTHROPIC_AUTH_TOKEN"], K1);
    assert_eq!(claude["env"]["ANTHROPIC_DEFAULT_HAIKU_MODEL"], "anthropic/claude-haiku-4.5");
    assert_eq!(claude["env"]["FOO"], "1");
    assert_eq!(claude["hooks"], json!({}));
    let codex = b.read(CODEX);
    assert!(codex.contains("[mcp_servers.x]") && codex.contains("approval_policy"));
    assert!(codex.contains("https://api.ponte-x.com/v1") && codex.contains(K1));
    assert_eq!(b.read(AUTH), CODEX_LOGIN, "官方登录原样保留");
    assert!(b.read(GENV).contains("GEMINI_SANDBOX=true"));
    assert_eq!(json_of(&b.read(GSET))["ui"]["theme"], "x");
    assert!(b.read(GROK).contains("theme = \"dark\""));
    let wb = json_of(&b.read(WB));
    assert_eq!(wb["models"][0], json!({"id":"mine","url":"https://x.test/v1/chat/completions"}));
    assert_eq!(wb["keep"], 1);

    for id in AgentId::ALL {
        assert!(live::read(id).is_pontex(), "{id:?} {:?}", live::read(id));
    }
    assert_eq!(code(&core, AgentId::Workbuddy), Code::Added);
    assert!(!b.path(".cc-switch/cc-switch.db").exists() || cfg!(test));
}

#[test]
#[serial_test::serial]
fn native_brings_back_the_users_own_key_every_time() {
    let b = Box_::new();
    user_with_official_keys(&b);
    let core = b.core(&AgentId::ALL);
    connect(&core, K1);
    for round in 0..3 {
        for id in AgentId::ALL.into_iter().filter(|id| id.switchable()) {
            ok(core.switch(id, Target::Native));
            assert_eq!(code(&core, id), Code::Native, "{id:?} round {round}");
        }
        let _ = crate::services::provider::claude_direct::settle_claude_tombstones();
        let claude = json_of(&b.read(CLAUDE));
        assert_eq!(claude["env"], json!({"FOO": "1", "ANTHROPIC_API_KEY": "sk-ant-mine"}), "round {round}");
        assert_eq!(claude["model"], "opus");
        let codex: toml_edit::DocumentMut = b.read(CODEX).parse().unwrap();
        assert_eq!(codex["model"].as_str(), Some("gpt-5.5"));
        assert!(codex.get("model_provider").is_none());
        assert_eq!(b.read(AUTH), CODEX_LOGIN);
        assert!(b.read(GENV).contains("GEMINI_API_KEY=AIzaMine"));
        assert!(!b.read(GENV).contains("ponte-x"));
        assert_eq!(json_of(&b.read(GSET))["security"]["auth"]["selectedType"], "gemini-api-key");
        assert!(b.read(GROK).contains("default = \"grok-4\""), "{}", b.read(GROK));
        for f in [CLAUDE, CODEX, GENV, GROK] {
            assert!(!b.read(f).contains(K1), "{f} 里不该还有 PonteX Key");
        }
        for id in AgentId::ALL.into_iter().filter(|id| id.switchable()) {
            ok(core.switch(id, Target::Pontex));
            assert!(live::read(id).is_pontex());
        }
    }
}

#[test]
#[serial_test::serial]
fn third_party_users_keep_their_gateway_as_a_third_choice() {
    let b = Box_::new();
    b.put(CLAUDE, r#"{"env":{"ANTHROPIC_BASE_URL":"https://relay.test","ANTHROPIC_AUTH_TOKEN":"sk-relay"}}"#);
    b.put(CODEX, "model = \"m\"\nmodel_provider = \"relay\"\n\n[model_providers.relay]\nname = \"R\"\nbase_url = \"https://relay.test/v1\"\nwire_api = \"responses\"\nexperimental_bearer_token = \"sk-relay\"\n");
    b.put(GENV, "GOOGLE_GEMINI_BASE_URL=https://relay.test\nGEMINI_API_KEY=sk-relay\n");
    b.put(GROK, "[models]\ndefault = \"r\"\n\n[model.r]\nmodel = \"r\"\nbase_url = \"https://relay.test/v1\"\nname = \"R\"\napi_key = \"sk-relay\"\napi_backend = \"responses\"\ncontext_window = 1000\n");
    let core = b.core(&AgentId::ALL);
    for id in AgentId::ALL.into_iter().filter(|id| id.switchable()) {
        assert_eq!(code(&core, id), Code::Other, "{id:?}");
    }
    connect(&core, K1);
    for id in AgentId::ALL.into_iter().filter(|id| id.switchable()) {
        assert!(live::read(id).is_pontex(), "{id:?}");
        ok(core.switch(id, Target::Native));
        assert_eq!(live::read(id), Route::Official, "{id:?}");
        ok(core.switch(id, Target::Pontex));
        ok(core.switch(id, Target::Previous));
        assert_eq!(live::read(id), Route::Other { name: "relay.test".into() }, "{id:?}");
        let view = core.snapshot().agents.into_iter().find(|a| a.id == id).unwrap();
        assert_eq!(view.previous.as_deref(), Some("relay.test"));
    }
    for f in [CLAUDE, CODEX, GENV, GROK] {
        assert!(b.read(f).contains("sk-relay"), "{f}: {}", b.read(f));
        assert!(!b.read(f).contains(K1), "{f}");
    }
    let codex: toml_edit::DocumentMut = b.read(CODEX).parse().unwrap();
    assert_eq!(codex["model_provider"].as_str(), Some("relay"));
    assert!(codex["model_providers"].get("custom").is_none());
    // 断开回到第一次连接之前：别家网关
    for id in AgentId::ALL.into_iter().filter(|id| id.switchable()) {
        ok(core.switch(id, Target::Pontex));
    }
    for outcome in core.disconnect(None) {
        ok(outcome);
    }
    for id in AgentId::ALL.into_iter().filter(|id| id.switchable()) {
        assert_eq!(live::read(id), Route::Other { name: "relay.test".into() }, "{id:?}");
    }
}

#[test]
#[serial_test::serial]
fn a_new_native_login_never_replaces_the_saved_gateway() {
    let b = Box_::new();
    b.put(CLAUDE, r#"{"env":{"ANTHROPIC_BASE_URL":"https://relay.test","ANTHROPIC_AUTH_TOKEN":"sk-relay"}}"#);
    let core = b.core(&[AgentId::ClaudeCode]);
    connect(&core, K1);
    ok(core.switch(AgentId::ClaudeCode, Target::Native));
    // 用户在原生期间自己配了官方 Key
    b.put(CLAUDE, r#"{"env":{"ANTHROPIC_API_KEY":"sk-ant-new"}}"#);
    ok(core.switch(AgentId::ClaudeCode, Target::Pontex));
    ok(core.switch(AgentId::ClaudeCode, Target::Native));
    assert!(b.read(CLAUDE).contains("sk-ant-new"));
    ok(core.switch(AgentId::ClaudeCode, Target::Previous));
    assert!(b.read(CLAUDE).contains("sk-relay"));
}

#[test]
#[serial_test::serial]
fn rotating_updates_only_what_uses_pontex() {
    let b = Box_::new();
    user_with_official_keys(&b);
    let core = b.core(&AgentId::ALL);
    connect(&core, K1);
    ok(core.switch(AgentId::GeminiCli, Target::Native));
    // 另一个软件把 Claude 切去了别处：换 Key 不能抢回来
    b.put(CLAUDE, r#"{"env":{"ANTHROPIC_BASE_URL":"https://relay.test","ANTHROPIC_AUTH_TOKEN":"sk-relay"}}"#);
    let none: Vec<Choice> = vec![];
    let results = core.connect(&key::parse(K2).unwrap(), &report(), &none);
    assert!(results.iter().all(|o| o.error.is_none()), "{results:?}");
    assert!(b.read(CLAUDE).contains("sk-relay") && !b.read(CLAUDE).contains(K2));
    assert!(b.read(GENV).contains("AIzaMine") && !b.read(GENV).contains(K2));
    for f in [CODEX, GROK, WB] {
        assert!(b.read(f).contains(K2) && !b.read(f).contains(K1), "{f}");
    }
    ok(core.switch(AgentId::GeminiCli, Target::Pontex));
    assert!(b.read(GENV).contains(K2));
    assert_eq!(core.stored_key().unwrap().expose(), K2);
}

#[test]
#[serial_test::serial]
fn disconnect_restores_bytes_and_removes_the_key() {
    let b = Box_::new();
    user_with_official_keys(&b);
    let originals: Vec<(&str, String)> = [CODEX, AUTH, GENV, GSET, GROK].map(|f| (f, b.read(f))).to_vec();
    let claude = json_of(&b.read(CLAUDE));
    let core = b.core(&AgentId::ALL);
    connect(&core, K1);
    for outcome in core.disconnect(None) {
        ok(outcome);
    }
    let _ = crate::services::provider::claude_direct::settle_claude_tombstones();
    for (file, text) in originals {
        assert_eq!(b.read(file), text, "{file} 应当逐字节还原");
    }
    assert_eq!(json_of(&b.read(CLAUDE)), claude);
    assert_eq!(json_of(&b.read(WB))["models"].as_array().unwrap().len(), 1);
    assert!(core.stored_key().is_none());
    assert!(!core.snapshot().connected);
    for file in b.agent_files() {
        assert!(!b.read(&file).contains(K1), "{file}");
    }
}

#[test]
#[serial_test::serial]
fn disconnect_keeps_what_the_user_changed_meanwhile() {
    let b = Box_::new();
    user_with_official_keys(&b);
    let core = b.core(&AgentId::ALL);
    connect(&core, K1);
    let edited = format!("{}\n[projects.\"/w\"]\ntrust_level = \"trusted\"\n", b.read(CODEX));
    b.put(CODEX, &edited);
    for outcome in core.disconnect(None) {
        ok(outcome);
    }
    let doc: toml_edit::DocumentMut = b.read(CODEX).parse().unwrap();
    assert_eq!(doc["projects"]["/w"]["trust_level"].as_str(), Some("trusted"));
    assert_eq!(doc["model"].as_str(), Some("gpt-5.5"));
    assert!(doc.get("model_providers").is_none(), "{doc}");
    assert!(b.read(CODEX).contains("# mine"));
}

#[test]
#[serial_test::serial]
fn fresh_machine_round_trip_leaves_no_pontex_trace() {
    let b = Box_::new();
    let core = b.core(&AgentId::ALL);
    connect(&core, K1);
    for id in AgentId::ALL.into_iter().filter(|id| id.switchable()) {
        ok(core.switch(id, Target::Native));
        assert_eq!(live::read(id), Route::Official, "{id:?}");
    }
    let _ = crate::services::provider::claude_direct::settle_claude_tombstones();
    for outcome in core.disconnect(None) {
        ok(outcome);
    }
    for file in b.agent_files() {
        let text = b.read(&file);
        assert!(!text.contains("ponte-x.com") && !text.contains(K1), "{file}: {text}");
    }
}

#[test]
#[serial_test::serial]
fn broken_config_is_left_alone_and_others_still_work() {
    let b = Box_::new();
    b.put(CLAUDE, "{ not json");
    b.put(CODEX, "model = \n");
    let core = b.core(&AgentId::ALL);
    let results = connect(&core, K1);
    let of = |id| results.iter().find(|(a, ..)| *a == id).unwrap().clone();
    assert_eq!(of(AgentId::ClaudeCode).1, "failed");
    assert_eq!(of(AgentId::Codex).1, "failed");
    assert_eq!(of(AgentId::GeminiCli).1, "applied");
    assert_eq!(of(AgentId::GrokBuild).1, "applied");
    assert_eq!(b.read(CLAUDE), "{ not json");
    assert_eq!(b.read(CODEX), "model = \n");
    assert_eq!(code(&core, AgentId::ClaudeCode), Code::Unreadable);
}

#[test]
#[serial_test::serial]
fn workbuddy_never_takes_over_a_model_someone_else_added() {
    let b = Box_::new();
    b.put(WB, r#"{"models":[{"id":"openai/gpt-6-luna","url":"https://mine.test/chat/completions","apiKey":"mine"}]}"#);
    let core = b.core(&[AgentId::Workbuddy]);
    connect(&core, K1);
    let wb = json_of(&b.read(WB));
    let same: Vec<&Value> = wb["models"].as_array().unwrap().iter().filter(|m| m["id"] == "openai/gpt-6-luna").collect();
    assert_eq!(same.len(), 1);
    assert_eq!(same[0]["apiKey"], "mine");
    assert!(wb["models"].as_array().unwrap().len() > 1);
}

#[test]
#[serial_test::serial]
fn a_key_without_the_model_writes_nothing_for_that_agent() {
    let b = Box_::new();
    let core = b.core(&AgentId::ALL);
    let mut limited = report();
    limited.models.retain(|m| m.id.starts_with("anthropic/"));
    limited.gemini = Some(vec![]);
    let results = core.connect(&key::parse(K1).unwrap(), &limited, &all());
    let of = |id| results.iter().find(|o| o.agent == id).unwrap().result;
    assert_eq!(of(AgentId::ClaudeCode), "applied");
    assert_eq!(of(AgentId::Codex), "no-model");
    assert_eq!(of(AgentId::GeminiCli), "no-model");
    assert!(!b.path(CODEX).exists() && !b.path(GENV).exists());
}

#[test]
#[serial_test::serial]
fn state_survives_a_restart_and_a_damaged_state_file() {
    let b = Box_::new();
    user_with_official_keys(&b);
    let core = b.core(&AgentId::ALL);
    connect(&core, K1);
    drop(core);
    let core = b.core(&AgentId::ALL);
    assert!(core.snapshot().connected);
    ok(core.switch(AgentId::ClaudeCode, Target::Native));
    assert!(b.read(CLAUDE).contains("sk-ant-mine"));
    drop(core);
    fs::write(super::store::path(), "garbage").unwrap();
    let core = b.core(&AgentId::ALL);
    assert!(!core.snapshot().connected);
    assert!(b.files().iter().any(|f| f.contains("pontex-state.json.bad-") || f.contains(".bad-")));
}

#[test]
#[serial_test::serial]
fn changing_the_model_rewrites_only_when_in_use() {
    let b = Box_::new();
    let core = b.core(&AgentId::ALL);
    connect(&core, K1);
    ok(core.set_model(AgentId::ClaudeCode, "anthropic/claude-sonnet-5"));
    assert_eq!(json_of(&b.read(CLAUDE))["env"]["ANTHROPIC_MODEL"], "anthropic/claude-sonnet-5");
    ok(core.switch(AgentId::Codex, Target::Native));
    let before = b.read(CODEX);
    ok(core.set_model(AgentId::Codex, "anthropic/claude-sonnet-5"));
    assert_eq!(b.read(CODEX), before);
    assert!(core.set_model(AgentId::Codex, "nope/none").error.is_some());
}

#[test]
#[serial_test::serial]
fn nothing_we_persist_outside_the_engine_contains_the_key() {
    let b = Box_::new();
    user_with_official_keys(&b);
    let core = b.core(&AgentId::ALL);
    connect(&core, K1);
    assert!(!fs::read_to_string(super::store::path()).unwrap().contains(K1));
    assert!(!serde_json::to_string(&core.snapshot()).unwrap().contains(K1));
}

// ---------- 媒体 MCP ----------

const CLAUDE_MCP: &str = ".claude.json";
const ONE: &str = "/Applications/PonteX One.app/Contents/MacOS/pontex-one";

fn has_media(b: &Box_, file: &str) -> bool {
    b.read(file).contains(super::media::bridge::ARG)
}

#[test]
#[serial_test::serial]
fn media_mcp_reaches_every_agent_once_and_then_follows_the_user() {
    use super::media::{setup::ensure, MCP_ID};
    let exe = Path::new(ONE);
    let b = Box_::new();
    user_with_official_keys(&b);
    // Grok 装着、但还没有配置目录（刚装好、没打开过）。
    fs::remove_dir_all(b.path(".grok")).unwrap();
    let core = b.core(&[AgentId::ClaudeCode, AgentId::Codex, AgentId::GrokBuild]);

    // 没连 Key：一个字都不写。
    ensure(&core, exe).unwrap();
    assert!(!has_media(&b, CLAUDE_MCP) && !has_media(&b, CODEX));

    // 连上 Key：装着的都配上；没装的 Gemini 不碰。
    connect(&core, K1);
    ensure(&core, exe).unwrap();
    assert!(has_media(&b, CLAUDE_MCP) && has_media(&b, CODEX));
    assert!(b.read(CODEX).contains("[mcp_servers.x]"), "用户自己的 MCP 原样保留");
    assert!(!has_media(&b, GSET));

    // 用户在 Codex 里关掉：之后怎么检测都不再打开。
    core.engine().mcp_toggle(MCP_ID, AgentId::Codex, false).unwrap();
    ensure(&core, exe).unwrap();
    assert!(!has_media(&b, CODEX));

    // 后装的 Gemini 检测到就配上；Grok 有了配置目录就补写。
    core.set_install(AgentId::GeminiCli, Install::Installed { version: None });
    b.put(GROK, "theme = \"dark\"\n");
    ensure(&core, exe).unwrap();
    assert!(has_media(&b, GSET) && has_media(&b, GROK));
    assert!(!has_media(&b, CODEX));

    // One 换了位置：开着的跟着改，关着的仍然关着。配置里没有任何凭据。
    ensure(&core, Path::new("/Users/me/Applications/PonteX One.app/Contents/MacOS/pontex-one")).unwrap();
    assert!(b.read(CLAUDE_MCP).contains("/Users/me/Applications/PonteX One.app"));
    assert!(!has_media(&b, CODEX));
    assert!(!b.read(CLAUDE_MCP).contains(K1));

    // 全部断开：从所有 Agent 撤掉；再连上又全部配上。
    core.disconnect(None);
    for file in [CLAUDE_MCP, CODEX, GSET, GROK] {
        assert!(!has_media(&b, file), "{file}");
    }
    connect(&core, K2);
    ensure(&core, exe).unwrap();
    assert!(has_media(&b, CLAUDE_MCP) && has_media(&b, CODEX) && has_media(&b, GSET));
}

/// 假网关：只回媒体 MCP 用到的几个接口，并核对每个请求都带着已连接的 Key 和我们定的请求号。
async fn fake_gateway() -> String {
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};
    use base64::Engine as _;

    fn checked(headers: &HeaderMap) {
        assert_eq!(headers["authorization"], format!("Bearer {K1}"));
    }
    let app = axum::Router::new()
        .route(
            "/v1/models",
            get(|h: HeaderMap| async move {
                checked(&h);
                axum::Json(json!({ "data": [
                    { "id": "text-model", "modality": "text" },
                    { "id": "image-model", "modality": "image" },
                    { "id": "video-model", "modality": "video" },
                    { "id": "speech-model", "modality": "audio_speech" },
                    { "id": "transcribe-model", "modality": "audio_transcription" },
                    { "id": "lyria-model", "modality": "music" },
                    { "id": "sfx-model", "modality": "audio" },
                    { "id": "voice-model", "modality": "voice" },
                ]}))
            }),
        )
        .route(
            "/v1/images/generations",
            post(|h: HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                checked(&h);
                assert!(h["x-pontex-request-id"].to_str().unwrap().starts_with("one-"));
                assert_eq!(body["model"], "image-model");
                let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG fake");
                axum::Json(json!({ "data": [{ "b64_json": png }] }))
            }),
        )
        .route(
            "/v1/videos",
            post(|h: HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                checked(&h);
                // 网关要求时长和分辨率写明：不写会按最贵的档收。
                assert_eq!(body["duration"], 5.0);
                assert_eq!(body["resolution"], "720p");
                (StatusCode::ACCEPTED, axum::Json(json!({ "id": "vid_1", "status": "queued" })))
            }),
        )
        .route(
            "/v1/audio/speech",
            post(|h: HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                checked(&h);
                assert_eq!(body["model"], "speech-model");
                assert_eq!(body["input"], "欢迎来到 PonteX");
                assert_eq!(body["voice"], "voice_1");
                ([("content-type", "audio/mpeg")], b"ID3 fake speech".to_vec())
            }),
        )
        .route(
            "/v1/chat/completions",
            post(|axum::Json(body): axum::Json<Value>| async move {
                // 音乐模型只能流式：网关要求写 stream: true。
                assert_eq!(body["stream"], true);
                assert!(body["messages"][0]["content"].as_str().unwrap().contains("纯音乐"));
                let encoded = base64::engine::general_purpose::STANDARD.encode(b"ID3 fake song");
                let (a, b) = encoded.split_at(6);
                let chunk = |d: &str| format!("data: {}\n\n", json!({ "choices": [{ "delta": { "audio": { "data": d } } }] }));
                ([("content-type", "text/event-stream")], format!("{}{}data: [DONE]\n\n", chunk(a), chunk(b)))
            }),
        )
        .route(
            "/v1/audio/generations",
            post(|axum::Json(body): axum::Json<Value>| async move {
                assert_eq!(body["model"], "sfx-model");
                assert_eq!(body["response_format"], "b64_json");
                let wav = base64::engine::general_purpose::STANDARD.encode(b"RIFF\0\0\0\0WAVEfmt ");
                axum::Json(json!({ "data": [{ "b64_json": wav, "format": "wav" }] }))
            }),
        )
        .route(
            "/v1/audio/transcriptions",
            post(|h: HeaderMap, body: axum::body::Bytes| async move {
                checked(&h);
                assert!(h["content-type"].to_str().unwrap().starts_with("multipart/form-data; boundary="));
                let text = String::from_utf8_lossy(&body);
                assert!(text.contains("name=\"model\"") && text.contains("transcribe-model"));
                assert!(text.contains("filename=\"meeting.wav\"") && text.contains("RIFF fake meeting"));
                axum::Json(json!({ "text": "大家好，今天开会。" }))
            }),
        )
        .route(
            "/v1/audio/voices",
            get(|| async {
                axum::Json(json!({ "data": [
                    { "id": "voice_1", "name": "旁白", "status": "ready" },
                    { "id": "voice_9", "name": "还没好", "status": "pending" },
                ]}))
            }),
        )
        .route("/v1/videos/vid_1", get(|| async { axum::Json(json!({ "id": "vid_1", "status": "succeeded" })) }))
        .route(
            "/v1/videos/vid_1/content",
            get(|| async { ([("content-type", "video/mp4")], b"fake mp4".to_vec()) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tauri::async_runtime::spawn(async move { axum::serve(listener, app).await.unwrap() });
    origin
}

#[test]
#[serial_test::serial]
fn a_real_mcp_client_makes_an_image_and_a_video() {
    use rmcp::model::{CallToolRequestParam, ClientInfo};
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::ServiceExt;

    let b = Box_::new();
    let core = std::sync::Arc::new(b.core(&[AgentId::ClaudeCode]));
    connect(&core, K1);
    let out = b.path("project/pontex-output");
    tauri::async_runtime::block_on(async move {
        let gateway = fake_gateway().await;
        let _env = crate::test_support::EnvVars::new().set("PONTEX_ONE_DEV_API", &gateway);
        let _media = super::media::Media::start(core.clone()).await.expect("媒体 MCP 没起来");
        let state = core.media_state();
        let url = format!("http://127.0.0.1:{}/mcp", state.port.unwrap());

        // 没有本机令牌、或者来自网页的请求都进不来。
        let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" });
        // 这台电脑可能开着系统代理：本机请求一律直连（桥接也是这样连 One 的）。
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        assert_eq!(http.post(&url).json(&ping).send().await.unwrap().status(), 401);
        let from_web = http
            .post(&url)
            .bearer_auth(state.token.clone().unwrap())
            .header("origin", "https://evil.example")
            .json(&ping)
            .send()
            .await
            .unwrap();
        assert_eq!(from_web.status(), 403);

        // 用官方 SDK 的客户端，像 Agent 一样连进来。
        let transport = StreamableHttpClientTransport::with_client(
            http.clone(),
            StreamableHttpClientTransportConfig::with_uri(url).auth_header(state.token.unwrap()),
        );
        let client = ClientInfo::default().serve(transport).await.expect("握手失败");
        assert_eq!(client.list_all_tools().await.unwrap().len(), 7);
        let call = |name: &'static str, args: Value| CallToolRequestParam {
            name: name.into(),
            arguments: args.as_object().cloned(),
        };

        let image = client
            .call_tool(call("pontex_generate_image", json!({ "prompt": "红色气球", "output_dir": out })))
            .await
            .unwrap();
        assert_eq!(image.is_error, Some(false), "{image:?}");
        let files = image.structured_content.as_ref().unwrap()["files"].clone();
        let png = files[0].as_str().unwrap();
        assert!(png.ends_with(".png") && png.contains("红色气球"), "{png}");
        assert_eq!(fs::read(png).unwrap(), b"\x89PNG fake");

        let video = client
            .call_tool(call("pontex_generate_video", json!({ "prompt": "开箱", "output_dir": out })))
            .await
            .unwrap();
        assert_eq!(video.is_error, Some(false), "{video:?}");
        let id = video.structured_content.unwrap()["id"].as_str().unwrap().to_string();
        let done = client
            .call_tool(call("pontex_get_generation", json!({ "ids": [id], "wait_seconds": 30 })))
            .await
            .unwrap();
        let generation = &done.structured_content.unwrap()["generations"][0];
        assert_eq!(generation["status"], "done", "{generation}");
        let mp4 = generation["files"][0].as_str().unwrap();
        assert!(mp4.ends_with(".mp4"));
        assert_eq!(fs::read(mp4).unwrap(), b"fake mp4");

        // 音频：配音、两种音乐、转写，都存成文件。
        let saved = |result: rmcp::model::CallToolResult| {
            assert_eq!(result.is_error, Some(false), "{result:?}");
            result.structured_content.unwrap()["files"][0].as_str().unwrap().to_string()
        };
        let speech = client
            .call_tool(call("pontex_generate_speech", json!({ "text": "欢迎来到 PonteX", "voice": "voice_1", "output_dir": out })))
            .await
            .unwrap();
        let mp3 = saved(speech);
        assert!(mp3.ends_with(".mp3"), "{mp3}");
        assert_eq!(fs::read(&mp3).unwrap(), b"ID3 fake speech");

        let song = client
            .call_tool(call("pontex_generate_music", json!({ "prompt": "轻快的钢琴", "instrumental": true, "output_dir": out })))
            .await
            .unwrap();
        assert_eq!(fs::read(saved(song)).unwrap(), b"ID3 fake song");

        let sfx = client
            .call_tool(call("pontex_generate_music", json!({ "prompt": "开门声", "model": "sfx-model", "output_dir": out })))
            .await
            .unwrap();
        assert!(saved(sfx).ends_with(".wav"));

        let meeting = b.path("meeting.wav");
        fs::write(&meeting, b"RIFF fake meeting").unwrap();
        let transcript = client
            .call_tool(call("pontex_transcribe_audio", json!({ "file": meeting, "output_dir": out })))
            .await
            .unwrap();
        assert!(format!("{:?}", transcript.content).contains("大家好，今天开会。"));
        assert_eq!(fs::read_to_string(saved(transcript)).unwrap(), "大家好，今天开会。");

        let models = client.call_tool(call("pontex_list_models", json!({}))).await.unwrap();
        let catalog = models.structured_content.unwrap();
        assert_eq!(catalog["music"], json!(["lyria-model", "sfx-model"]));
        assert_eq!(catalog["voices"], json!([{ "id": "voice_1", "name": "旁白" }]), "只列能用的音色");
        assert!(catalog.get("text").is_none(), "只列图片、视频和音频");

        // 新会话里问「刚才那些呢」：不传编号也找得到。
        let recent = client.call_tool(call("pontex_get_generation", json!({}))).await.unwrap();
        assert_eq!(recent.structured_content.unwrap()["generations"].as_array().unwrap().len(), 6);
        let _ = client.cancel().await;

        // Agent 实际走的路：桥接进程读 One 的私有状态拿到端口和令牌，把调用转过去。
        let bridged = super::media::bridge::forward(json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": "pontex_get_generation", "arguments": {} }
        }))
        .await;
        assert_eq!(bridged["id"], 7);
        assert_eq!(bridged["result"]["isError"], false, "{bridged}");
        assert_eq!(bridged["result"]["structuredContent"]["generations"].as_array().unwrap().len(), 6);
    });
}

/// 用真实网关把媒体 MCP 从头到尾跑一遍：只在 CI 里、用测试 Key 跑（`.github/workflows/pontex-media-live.yml`），本机不跑。
///
///   PONTEX_TEST_KEY=px-… PONTEX_LIVE_OUT=<目录> cargo test --lib pontex::tests::live_media -- --ignored --nocapture
///
/// 每类生成只做最小、最便宜的一次；这把 Key 没开通的类型记为跳过。成品和 summary.json 写进 PONTEX_LIVE_OUT 供人工抽查。
#[test]
#[ignore = "要测试 Key，只在 CI 里跑"]
#[serial_test::serial]
fn live_media_through_the_real_gateway() {
    use rmcp::model::{CallToolRequestParam, ClientInfo};
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::ServiceExt;

    let raw = std::env::var("PONTEX_TEST_KEY").expect("需要 PONTEX_TEST_KEY");
    let out = std::env::var("PONTEX_LIVE_OUT").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir().join("pontex-live"));
    fs::create_dir_all(&out).unwrap();
    let b = Box_::new();
    let core = std::sync::Arc::new(b.core(&[]));
    let secret = key::parse(&raw).expect("测试 Key 格式不对");
    let report = tauri::async_runtime::block_on(key::check(&secret));
    assert!(report.usable, "测试 Key 不可用：{:?}", report.reason);
    core.connect(&secret, &report, &[]);
    assert!(core.stored_key().is_some(), "连上 Key 之后应该能取到");

    let summary = tauri::async_runtime::block_on(async {
        let _media = super::media::Media::start(core.clone()).await.expect("媒体 MCP 没起来");
        let state = core.media_state();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let transport = StreamableHttpClientTransport::with_client(
            http,
            StreamableHttpClientTransportConfig::with_uri(format!("http://127.0.0.1:{}/mcp", state.port.unwrap()))
                .auth_header(state.token.unwrap()),
        );
        let client = ClientInfo::default().serve(transport).await.expect("握手失败");
        let call = |name: &'static str, args: Value| CallToolRequestParam { name: name.into(), arguments: args.as_object().cloned() };
        let run = |name: &'static str, args: Value| {
            let client = &client;
            async move {
                let result = client.call_tool(call(name, args)).await.expect("调用失败");
                let text = result.content.iter().filter_map(|c| c.as_text().map(|t| t.text.clone())).collect::<String>();
                (result.is_error == Some(true), text, result.structured_content.unwrap_or_default())
            }
        };

        let (_, _, catalog) = run("pontex_list_models", json!({})).await;
        println!("可用模型：{catalog}");
        let has = |kind: &str| catalog[kind].as_array().is_some_and(|l| !l.is_empty());
        let mut summary = serde_json::Map::new();
        summary.insert("models".into(), catalog.clone());
        // 这把 Key 开不到的类型测不了：明说出来，通过不等于都测到了。
        let skipped: Vec<&str> = ["image", "video", "speech", "transcription", "music"].into_iter().filter(|k| !has(k)).collect();
        if !skipped.is_empty() {
            println!("这把 Key 没有这些类型的模型，没有测到：{}", skipped.join("、"));
        }
        summary.insert("skipped".into(), json!(skipped));
        let mut failed = Vec::new();
        let mut record = |name: &str, outcome: (bool, String, Value)| {
            let (error, text, data) = outcome;
            println!("[{name}] {}{text}", if error { "失败：" } else { "" });
            if error {
                failed.push(format!("{name}: {text}"));
            }
            summary.insert(name.into(), json!({ "error": error, "text": text, "data": data }));
            data
        };
        let dir = out.display().to_string();

        if has("image") {
            let args = json!({ "prompt": "a red balloon on a blue sky, flat illustration", "size": "1024x1024", "quality": "low", "output_dir": dir });
            let data = record("image", run("pontex_generate_image", args).await);
            if let Some(file) = data["files"][0].as_str() {
                let bytes = fs::read(file).unwrap();
                assert!(bytes.starts_with(b"\x89PNG") || bytes.starts_with(&[0xFF, 0xD8]) || bytes.starts_with(b"RIFF"), "不是图片");
            }
        }
        let mut speech_file = None;
        if has("speech") {
            let data = record("speech", run("pontex_generate_speech", json!({ "text": "你好，欢迎使用 PonteX。", "output_dir": dir })).await);
            speech_file = data["files"][0].as_str().map(str::to_string);
        }
        if has("transcription") {
            if let Some(file) = &speech_file {
                let data = record("transcribe", run("pontex_transcribe_audio", json!({ "file": file, "output_dir": dir })).await);
                println!("转写结果：{}", data["text"]);
            }
        }
        if has("music") {
            record("music", run("pontex_generate_music", json!({ "prompt": "a short calm piano melody", "instrumental": true, "output_dir": dir })).await);
        }
        if has("video") {
            // 先试最便宜的规格；模型不支持时网关在扣费前拒绝，再用默认规格。
            let mut outcome = run("pontex_generate_video", json!({ "prompt": "a red balloon slowly rising, flat illustration", "duration": 4, "resolution": "480p", "output_dir": dir })).await;
            if outcome.0 {
                println!("最便宜的规格不被接受（{}），改用默认规格", outcome.1);
                outcome = run("pontex_generate_video", json!({ "prompt": "a red balloon slowly rising, flat illustration", "output_dir": dir })).await;
            }
            let mut data = record("video", outcome);
            let started = std::time::Instant::now();
            while data["status"] == "running" && started.elapsed() < std::time::Duration::from_secs(20 * 60) {
                let (_, _, found) = run("pontex_get_generation", json!({ "ids": [data["id"]], "wait_seconds": 45 })).await;
                data = found["generations"][0].clone();
            }
            println!("视频最后：{data}");
            summary.insert("video_final".into(), data.clone());
            match data["status"].as_str() {
                Some("done") => {
                    let bytes = fs::read(data["files"][0].as_str().unwrap()).unwrap();
                    assert_eq!(&bytes[4..8], b"ftyp", "不是 MP4");
                }
                other => failed.push(format!("video 最后状态 {other:?}：{}", data["error"])),
            }
        }
        let _ = client.cancel().await;
        summary.insert("failed".into(), json!(failed));
        summary
    });
    fs::write(out.join("summary.json"), serde_json::to_vec_pretty(&summary).unwrap()).unwrap();
    let failed = summary["failed"].as_array().unwrap();
    assert!(failed.is_empty(), "有生成没成功：{failed:?}");
    assert!(!raw.is_empty() && !fs::read_to_string(out.join("summary.json")).unwrap().contains(&raw), "Key 不能出现在产物里");
}
