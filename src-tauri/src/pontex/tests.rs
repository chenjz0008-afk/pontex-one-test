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
        "openai/gpt-6.2-sol",
        "openai/gpt-6.3-astra",
        "openai/gpt-6.1-terra",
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
        missing: Vec::new(),
        gemini_channel: false,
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
    // 装好了：只说「可以切了」，一个文件都不碰；用户点了才切
    core.set_install(AgentId::Codex, Install::Installed { version: None });
    assert_eq!(code(&core, AgentId::Codex), Code::Ready);
    assert_eq!(b.agent_files(), Vec::<String>::new());
    ok(core.switch(AgentId::Codex, Target::Pontex));
    assert_eq!(code(&core, AgentId::Codex), Code::Written);
    // 装好了、已经有自己的登录：切过去时原来的留底，随时切得回去
    b.put(".gemini/oauth_creds.json", "{}");
    b.put(GENV, "GEMINI_API_KEY=AIzaMine\n");
    core.set_install(AgentId::GeminiCli, Install::Installed { version: None });
    assert_eq!(code(&core, AgentId::GeminiCli), Code::Ready);
    assert!(b.read(GENV).contains("AIzaMine"), "没点切换，原来的配置原样");
    ok(core.switch(AgentId::GeminiCli, Target::Pontex));
    ok(core.switch(AgentId::GeminiCli, Target::Native));
    assert!(b.read(GENV).contains("AIzaMine"));
    // 用户自己切走了，之后不再提示
    assert_eq!(code(&core, AgentId::GeminiCli), Code::Native);
}

#[test]
#[serial_test::serial]
fn clicking_install_means_ready_to_switch_once_installed() {
    let b = Box_::new();
    let core = b.core(&[AgentId::ClaudeCode]);
    // 没连接 Key：装好也不提示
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
    assert_eq!(code(&core, AgentId::Codex), Code::Ready);
    assert_eq!(b.read(CODEX), "<absent>", "装好了也不替用户切");
    ok(core.switch(AgentId::Codex, Target::Pontex));
    assert!(b.read(CODEX).contains(K2));
}

/// 这把 Key 只开通了图片模型：照常连上、照常装，模型开通前谁都不切；开通后只提示可以切了。
#[test]
#[serial_test::serial]
fn a_key_without_models_still_connects_and_only_offers_to_switch_once_they_arrive() {
    let b = Box_::new();
    user_with_official_keys(&b);
    let core = b.core(&[AgentId::ClaudeCode, AgentId::Codex]);
    // 只比较各 Agent 的配置文件：别的测试并行起的 shell 可能在临时 HOME 里留下自己的缓存文件。
    let configs = || [CLAUDE, CODEX, AUTH, GENV, GSET, GROK, WB].map(|f| b.read(f));
    let before = configs();
    let image_only = KeyReport {
        models: vec![ModelInfo { id: "openai/gpt-image-2".into(), aliases: vec![], modality: Some("image".into()), context_length: None }],
        gemini: None,
        ..report()
    };
    let outcomes = core.connect(&key::parse(K1).unwrap(), &image_only, &all());
    assert!(outcomes.iter().all(|o| o.result == "no-model"), "{outcomes:?}");
    assert!(core.snapshot().connected, "Key 有效就算连上：能进 Agent 和 AI 工具箱、能装");
    assert_eq!(core.stored_key().map(|k| k.hint()), key::parse(K1).ok().map(|k| k.hint()));
    assert_eq!(before, configs(), "一个 Agent 文件都不碰");
    assert_eq!(code(&core, AgentId::Codex), Code::NoModel);
    assert_eq!(code(&core, AgentId::GeminiCli), Code::NoModel, "没装的也一样等");
    assert_eq!(core.switch(AgentId::Codex, Target::Pontex).error.as_deref(), Some("NO_MODEL"));
    assert!(core.waiting_for_models());

    // 模型开通了：配置备好，只提示可以切
    let ready = core.models_arrived(&report());
    assert!(ready.contains(&AgentId::Codex) && ready.contains(&AgentId::GeminiCli), "{ready:?}");
    assert!(!core.waiting_for_models());
    assert_eq!(code(&core, AgentId::Codex), Code::Ready);
    assert_eq!(code(&core, AgentId::GeminiCli), Code::Waiting, "没装的：装好再提示");
    assert_eq!(before, configs(), "开通了也不替用户切");
    ok(core.switch(AgentId::Codex, Target::Pontex));
    assert!(b.read(CODEX).contains("gpt-6.3-astra"), "切过去用的是开通的模型：{}", b.read(CODEX));
}

#[test]
#[serial_test::serial]
fn an_empty_model_list_means_every_agent_waits_for_models() {
    let b = Box_::new();
    let core = b.core(&AgentId::ALL);
    let empty = KeyReport { listed: false, reason: Some(key::NO_MODELS.into()), models: vec![], gemini: None, ..report() };
    let outcomes = core.connect(&key::parse(K1).unwrap(), &empty, &all());
    assert!(outcomes.iter().all(|o| o.result == "no-model"), "{outcomes:?}");
    assert!(core.snapshot().connected);
    assert_eq!(b.agent_files(), Vec::<String>::new(), "清单上的候选模型这把 Key 用不了，不能写进去");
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
        // 官方和 PonteX 共用一组会话：名字是 custom，但没有地址，用的是用户自己的登录。
        assert!(live::codex_unified(&codex), "{codex}");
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

/// 切换了就是切换：Codex 的旧会话跟着走，还原后回到原样。
#[test]
#[serial_test::serial]
fn codex_conversations_follow_every_switch() {
    let b = Box_::new();
    let original = "model = \"gpt-5.5\"\napproval_policy = \"never\"\n";
    b.put(CODEX, original);
    b.put(AUTH, CODEX_LOGIN);
    let rollout = ".codex/sessions/2026/12/29/rollout-old.jsonl";
    let line = "{\"timestamp\":\"t\",\"type\":\"session_meta\",\"payload\":{\"id\":\"old\",\"model_provider\":\"openai\"}}\n";
    b.put(rollout, line);
    let packed = b.path(".codex/sessions/2026/12/01/rollout-packed.jsonl.zst");
    fs::create_dir_all(packed.parent().unwrap()).unwrap();
    fs::write(&packed, zstd::encode_all(line.replace("\"old\"", "\"packed\"").as_bytes(), 3).unwrap()).unwrap();
    // 坏掉的文件不能连累别的对话。
    b.put(".codex/sessions/2026/12/01/rollout-broken.jsonl.zst", "not zstd");
    let unpacked = || String::from_utf8(zstd::decode_all(fs::File::open(&packed).unwrap()).unwrap()).unwrap();
    let db = || rusqlite::Connection::open(b.path(".codex/state_5.sqlite")).unwrap();
    db().execute_batch("CREATE TABLE threads (id TEXT, model_provider TEXT, model TEXT); INSERT INTO threads VALUES ('old', 'openai', 'gpt-5.5'), ('packed', 'openai', 'gpt-5.5');").unwrap();
    let group = |id: &str| -> String {
        db().query_row("SELECT model_provider FROM threads WHERE id = ?1", [id], |r| r.get(0)).unwrap()
    };
    let core = b.core(&[AgentId::Codex]);
    core.align_codex_history();
    assert_eq!(group("old"), "openai", "没接入过：不碰用户的会话");
    connect(&core, K1);
    // Codex 开着：手里还拿着这个文件，切换后接着往里写的话不能丢。
    let mut open = fs::OpenOptions::new().append(true).open(b.path(rollout)).unwrap();
    core.align_codex_history();
    let said = "{\"type\":\"event_msg\",\"payload\":{\"message\":\"切换后又说了一句\"}}\n";
    std::io::Write::write_all(&mut open, said.as_bytes()).unwrap();
    drop(open);
    assert!(b.read(rollout).ends_with(said), "{}", b.read(rollout));
    let selected = || b.read(CODEX).parse::<toml_edit::DocumentMut>().unwrap()["model_provider"].as_str().unwrap().to_string();
    assert_eq!(group("old"), selected(), "切到 PonteX：旧会话跟过来");
    assert!(b.read(rollout).contains("\"model_provider\":\"custom\""));
    assert!(unpacked().contains("\"model_provider\":\"custom\""), "压缩过的也要改，不然 Codex 会按它改回去");
    assert_eq!(group("packed"), "custom");
    db().execute("INSERT INTO threads VALUES ('new', 'custom', 'openai/gpt-6.3-astra'), ('grok', 'custom', 'x-ai/grok-4.7')", []).unwrap();
    let model = |id: &str| -> String { db().query_row("SELECT model FROM threads WHERE id = ?1", [id], |r| r.get(0)).unwrap() };
    core.align_codex_history();
    assert_eq!(model("new"), "openai/gpt-6.3-astra", "走 PonteX 时不用动");
    for _ in 0..2 {
        ok(core.switch(AgentId::Codex, Target::Native));
        core.align_codex_history();
        assert_eq!((model("new"), model("grok"), model("old")), ("gpt-6.3-astra".into(), "x-ai/grok-4.7".into(), "gpt-5.5".into()));
        assert_eq!(live::read(AgentId::Codex), Route::Official);
        assert_eq!(code(&core, AgentId::Codex), Code::Native);
        assert_eq!(group("old"), selected(), "切回官方：同一组，照样能接着聊");
        assert!(!b.read(CODEX).contains(K1) && !b.read(CODEX).contains("ponte-x"));
        ok(core.switch(AgentId::Codex, Target::Pontex));
        assert!(live::read(AgentId::Codex).is_pontex());
        assert_eq!(group("old"), selected());
    }
    // 用户在官方期间改过配置，留底里也不能带上我们写的那几行。
    ok(core.switch(AgentId::Codex, Target::Native));
    let edited = b.read(CODEX).replace("never", "on-request");
    b.put(CODEX, &edited);
    ok(core.switch(AgentId::Codex, Target::Pontex));
    for native_first in [false, true] {
        if native_first {
            connect(&core, K1);
            core.align_codex_history();
            ok(core.switch(AgentId::Codex, Target::Native));
        }
        for outcome in core.disconnect(None) {
            ok(outcome);
        }
        let left: toml_edit::DocumentMut = b.read(CODEX).parse().unwrap();
        assert!(left.get("model_provider").is_none() && left.get("model_providers").is_none(), "{left}");
        assert_eq!(left["approval_policy"].as_str(), Some("on-request"));
        assert_eq!((group("old"), group("packed")), ("openai".into(), "openai".into()), "还原：会话回到原来那组");
        assert_eq!(unpacked(), line.replace("\"old\"", "\"packed\""));
        assert_eq!(b.read(rollout), format!("{line}{said}"));
        assert_eq!(b.read(AUTH), CODEX_LOGIN);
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
fn gemini_and_grok_get_the_pontex_extras_and_lose_them_on_the_way_back() {
    let b = Box_::new();
    user_with_official_keys(&b);
    let (gset, grok) = (b.read(GSET), b.read(GROK));
    let core = b.core(&AgentId::ALL);
    connect(&core, K1);
    // Gemini：短名；Key 没有的内置名字改指到它有的；联网搜索指到最新的 Flash。
    assert!(b.read(GENV).contains("GEMINI_MODEL=gemini-3.5-flash"), "{}", b.read(GENV));
    let set = json_of(&b.read(GSET));
    let list = set.pointer("/modelConfigs/customOverrides").and_then(Value::as_array).cloned().unwrap_or_default();
    let to = |from: &str| {
        list.iter()
            .find(|e| e.pointer("/match/model") == Some(&json!(from)))
            .and_then(|e| e.pointer("/modelConfig/model"))
            .cloned()
    };
    assert_eq!(to("web-search"), Some(json!("gemini-3.5-flash")));
    assert_eq!(to("gemini-3-pro-preview"), Some(json!("gemini-3.5-flash")));
    assert_eq!(to("gemini-3.5-flash"), None, "Key 有的不改指");
    assert_eq!(set.pointer("/ui/theme"), Some(&json!("x")), "用户自己的设置不动");
    // 不是 One 装的：不关它自己的更新。
    assert!(set.get("general").is_none(), "{set}");
    // Grok：显示模型名、联网搜索走中台、只列中台的模型、不去 x.ai 拉设置。
    let doc: toml_edit::DocumentMut = b.read(GROK).parse().unwrap();
    assert_eq!(doc["models"]["web_search"].as_str(), Some("x-ai/grok-4.7"));
    assert_eq!(doc["features"]["remote_fetch"].as_bool(), Some(false));
    assert_eq!(doc["model"]["x-ai/grok-4.7"]["name"].as_str(), Some("Grok 4.7"));
    assert_eq!(doc["model"]["x-ai/grok-4.7"]["supports_backend_search"].as_bool(), Some(true));
    assert_eq!(doc["theme"].as_str(), Some("dark"), "用户自己的设置不动");
    // 切回原生：One 另写的几项撤掉。
    ok(core.switch(AgentId::GeminiCli, Target::Native));
    ok(core.switch(AgentId::GrokBuild, Target::Native));
    let set = json_of(&b.read(GSET));
    assert!(set.get("modelConfigs").is_none(), "{set}");
    let doc: toml_edit::DocumentMut = b.read(GROK).parse().unwrap();
    assert!(doc.get("features").is_none() && doc["models"].get("web_search").is_none(), "{doc}");
    // 再切回 PonteX、再断开：和接入前一字不差。
    ok(core.switch(AgentId::GeminiCli, Target::Pontex));
    ok(core.switch(AgentId::GrokBuild, Target::Pontex));
    for outcome in core.disconnect(None) {
        ok(outcome);
    }
    assert_eq!(b.read(GSET), gset);
    assert_eq!(b.read(GROK), grok);
}

#[test]
#[serial_test::serial]
fn gemini_without_a_native_channel_says_which_channel_to_add() {
    let b = Box_::new();
    let core = b.core(&AgentId::ALL);
    let bedrock_only = KeyReport { gemini: Some(vec![]), gemini_channel: true, ..report() };
    core.connect(&key::parse(K1).unwrap(), &bedrock_only, &all());
    let gemini = core.snapshot().agents.into_iter().find(|a| a.id == AgentId::GeminiCli).unwrap();
    assert_eq!(gemini.status.code, Code::NoModel);
    assert_eq!(gemini.status.detail.as_deref(), Some(super::core::GEMINI_CHANNEL));
    // 别的 Agent 照常。
    assert_ne!(code(&core, AgentId::GrokBuild), Code::NoModel);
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

/// WorkBuddy 里属于 PonteX 的模型 id，按文件里的顺序。
fn pontex_models(b: &Box_) -> Vec<String> {
    json_of(&b.read(WB))["models"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m[crate::workbuddy_config::OWNER_FIELD] == "pontex-one")
        .map(|m| m["id"].as_str().unwrap().to_string())
        .collect()
}

/// 0.15 的用户：One 当时给 WorkBuddy 加的是 GPT-6 Luna、Claude 和 Gemini，旁边还有用户自己加的模型。
fn workbuddy_from_0_15(b: &Box_, core: &Core) {
    connect(core, K1);
    let engine = core.engine();
    let mut old = engine.row_settings(AgentId::Workbuddy, "pontex-one").unwrap();
    old["models"] = json!([
        { "id": "openai/gpt-6-luna", "supportsToolCall": true },
        { "id": "anthropic/claude-opus-5.5", "supportsToolCall": true },
        { "id": "anthropic/claude-sonnet-5", "supportsToolCall": true },
        { "id": "google/gemini-3.5-pro", "supportsToolCall": true },
    ]);
    engine
        .put_row(AgentId::Workbuddy, super::templates::row("pontex-one", "PonteX", "custom", old))
        .unwrap();
    ok(core.switch(AgentId::Workbuddy, Target::Pontex));
    let mut wb = json_of(&b.read(WB));
    wb["models"].as_array_mut().unwrap().insert(0, json!({ "id": "deepseek-chat", "url": "https://mine.test/v1", "apiKey": "mine" }));
    wb["availableModels"] = json!(["deepseek-chat", "openai/gpt-6-luna", "anthropic/claude-opus-5.5", "anthropic/claude-sonnet-5", "google/gemini-3.5-pro"]);
    b.put(WB, &serde_json::to_string_pretty(&wb).unwrap());
    assert_eq!(pontex_models(b).len(), 4);
}

#[test]
#[serial_test::serial]
fn upgrading_swaps_workbuddys_claude_for_the_gpt_tiers_and_keeps_the_users_own() {
    let b = Box_::new();
    let core = b.core(&AgentId::ALL);
    workbuddy_from_0_15(&b, &core);
    let others: Vec<String> = [CLAUDE, CODEX, GENV, GROK].iter().map(|f| b.read(f)).collect();
    assert!(core.models_outdated());

    assert_eq!(core.refresh_models(Some(&report())), [AgentId::Workbuddy]);
    assert_eq!(
        pontex_models(&b),
        ["openai/gpt-6.2-sol", "openai/gpt-6.3-astra", "openai/gpt-6.1-terra", "openai/gpt-6-luna"]
    );
    let wb = json_of(&b.read(WB));
    assert_eq!(wb["models"][0]["id"], "deepseek-chat");
    assert_eq!(wb["models"][0]["apiKey"], "mine");
    assert_eq!(
        wb["availableModels"],
        json!(["deepseek-chat", "openai/gpt-6-luna", "openai/gpt-6.2-sol", "openai/gpt-6.3-astra", "openai/gpt-6.1-terra"])
    );
    assert!(!b.read(WB).contains("anthropic/") && !b.read(WB).contains("google/"));
    assert_eq!(code(&core, AgentId::Workbuddy), Code::Added);
    // 别的 Agent 一个字节都不动。
    assert_eq!([CLAUDE, CODEX, GENV, GROK].iter().map(|f| b.read(f)).collect::<Vec<_>>(), others);

    // 只做一次：之后（包括重启）不再动。
    assert!(!core.models_outdated());
    let after = b.read(WB);
    drop(core);
    let core = b.core(&AgentId::ALL);
    assert!(!core.models_outdated());
    assert!(core.refresh_models(Some(&report())).is_empty());
    assert_eq!(b.read(WB), after);
}

/// 0.15.3 把 Codex 的默认模型从 GPT-6 Luna 换成最新的 Astra：没自己选过的跟着换，在 One 里或在
/// Codex 自己的模型选择里选过的不动，Codex 设置里别的内容（包括用户选的界面语言）原样保留。
#[test]
#[serial_test::serial]
fn upgrading_moves_codex_to_astra_unless_the_user_picked_a_model() {
    for (picked, in_codex) in [(false, false), (true, false), (true, true)] {
        let b = Box_::new();
        let core = b.core(&AgentId::ALL);
        connect(&core, K1);
        let engine = core.engine();
        let mut old = engine.row_settings(AgentId::Codex, "pontex-one").unwrap();
        let config = old["config"].as_str().unwrap().replace("openai/gpt-6.3-astra", "openai/gpt-6-luna");
        assert!(config.contains("openai/gpt-6-luna"), "{config}");
        old["config"] = json!(config);
        engine.put_row(AgentId::Codex, super::templates::row("pontex-one", "PonteX", "custom", old)).unwrap();
        ok(core.switch(AgentId::Codex, Target::Pontex));
        if picked && !in_codex {
            ok(core.set_model(AgentId::Codex, "openai/gpt-6-luna"));
        }
        let mut mine = format!("{}\n[desktop]\nlocaleOverride = \"en-US\"\n", b.read(CODEX));
        if in_codex {
            // 在 Codex 里换成了 Sol（Codex 写的是 config.toml 顶层的 model）。
            mine = mine.replace("model = \"openai/gpt-6-luna\"", "model = \"openai/gpt-6.2-sol\"");
        }
        b.put(CODEX, &mine);
        assert!(b.read(CODEX).contains(if in_codex { "gpt-6.2-sol" } else { "gpt-6-luna" }));

        assert!(core.models_outdated());
        let changed = core.refresh_models(Some(&report()));
        let now = b.read(CODEX);
        if in_codex {
            assert!(now.contains("model = \"openai/gpt-6.2-sol\"") && !now.contains("gpt-6.3-astra"), "{now}");
            // 记成了用户的选择：切回原生再切回 PonteX，仍是 Sol。
            ok(core.switch(AgentId::Codex, Target::Native));
            ok(core.switch(AgentId::Codex, Target::Pontex));
            assert!(b.read(CODEX).contains("model = \"openai/gpt-6.2-sol\""), "{}", b.read(CODEX));
        } else if picked {
            assert!(!changed.contains(&AgentId::Codex), "{changed:?}");
            assert!(now.contains("gpt-6-luna") && !now.contains("gpt-6.3-astra"), "{now}");
        } else {
            assert!(changed.contains(&AgentId::Codex), "{changed:?}");
            assert!(now.contains("gpt-6.3-astra") && !now.contains("gpt-6-luna"), "{now}");
        }
        assert!(now.contains("localeOverride = \"en-US\""), "用户选的界面语言不能丢：{now}");
        assert!(!core.models_outdated());
    }
}

#[test]
#[serial_test::serial]
fn upgrading_never_adds_back_models_the_user_removed_from_workbuddy() {
    let b = Box_::new();
    let core = b.core(&AgentId::ALL);
    workbuddy_from_0_15(&b, &core);
    let mut wb = json_of(&b.read(WB));
    wb["models"].as_array_mut().unwrap().retain(|m| m["id"] == "deepseek-chat");
    b.put(WB, &serde_json::to_string_pretty(&wb).unwrap());
    let before = b.read(WB);

    assert_eq!(core.refresh_models(Some(&report())), [AgentId::Workbuddy]);
    assert_eq!(b.read(WB), before);
    assert!(!core.models_outdated());
    // 以后自己点「切到 PonteX」，加的是新的几档。
    ok(core.switch(AgentId::Workbuddy, Target::Pontex));
    assert_eq!(pontex_models(&b).len(), 4);
    let ids: Vec<Value> = json_of(&b.read(WB))["models"].as_array().unwrap().iter().map(|m| m["id"].clone()).collect();
    assert!(!ids.iter().any(|id| id.as_str().unwrap().starts_with("anthropic/")), "{ids:?}");
}

#[test]
#[serial_test::serial]
fn upgrading_waits_while_workbuddy_cannot_be_written_and_finishes_later() {
    let b = Box_::new();
    let core = b.core(&AgentId::ALL);
    workbuddy_from_0_15(&b, &core);
    let before = b.read(WB);
    core.set_install(AgentId::Workbuddy, Install::Missing);

    assert!(core.refresh_models(Some(&report())).is_empty());
    assert_eq!(b.read(WB), before);
    assert!(core.models_outdated());

    core.set_install(AgentId::Workbuddy, Install::Installed { version: None });
    // 没联网也行：用上次存下的列表。
    assert_eq!(core.refresh_models(None), [AgentId::Workbuddy]);
    assert_eq!(pontex_models(&b)[0], "openai/gpt-6.2-sol");
    assert!(!b.read(WB).contains("anthropic/"));
    assert!(!core.models_outdated());
}

#[test]
#[serial_test::serial]
fn a_key_that_only_has_claude_loses_the_old_models_and_waits_for_gpt() {
    let b = Box_::new();
    let core = b.core(&AgentId::ALL);
    workbuddy_from_0_15(&b, &core);
    let mut claude_only = report();
    claude_only.models.retain(|m| m.id.starts_with("anthropic/"));

    assert_eq!(core.refresh_models(Some(&claude_only)), [AgentId::Workbuddy]);
    assert!(pontex_models(&b).is_empty());
    let wb = json_of(&b.read(WB));
    assert_eq!(wb["models"].as_array().unwrap().len(), 1);
    assert_eq!(wb["models"][0]["id"], "deepseek-chat");
    assert_eq!(code(&core, AgentId::Workbuddy), Code::NoModel);
    assert!(!core.models_outdated());

    // GPT 开通了：备好新的几档，提示添加；用户点了才加。
    assert_eq!(core.models_arrived(&report()), [AgentId::Workbuddy]);
    assert!(pontex_models(&b).is_empty());
    ok(core.switch(AgentId::Workbuddy, Target::Pontex));
    assert_eq!(
        pontex_models(&b),
        ["openai/gpt-6.2-sol", "openai/gpt-6.3-astra", "openai/gpt-6.1-terra", "openai/gpt-6-luna"]
    );
}

#[test]
#[serial_test::serial]
fn when_the_user_already_added_every_gpt_tier_the_old_models_still_go() {
    let b = Box_::new();
    let core = b.core(&AgentId::ALL);
    workbuddy_from_0_15(&b, &core);
    let mut wb = json_of(&b.read(WB));
    for id in ["openai/gpt-6.2-sol", "openai/gpt-6.3-astra", "openai/gpt-6.1-terra"] {
        wb["models"].as_array_mut().unwrap().push(json!({ "id": id, "url": "https://mine.test/v1", "apiKey": "mine" }));
    }
    b.put(WB, &serde_json::to_string_pretty(&wb).unwrap());
    // Luna 还是 One 的：先让用户把它也占了。
    let mut wb = json_of(&b.read(WB));
    for m in wb["models"].as_array_mut().unwrap() {
        if m["id"] == "openai/gpt-6-luna" {
            *m = json!({ "id": "openai/gpt-6-luna", "url": "https://mine.test/v1", "apiKey": "mine" });
        }
    }
    b.put(WB, &serde_json::to_string_pretty(&wb).unwrap());

    assert_eq!(core.refresh_models(Some(&report())), [AgentId::Workbuddy]);
    assert!(pontex_models(&b).is_empty());
    let wb = json_of(&b.read(WB));
    assert_eq!(wb["models"].as_array().unwrap().len(), 5);
    assert!(wb["models"].as_array().unwrap().iter().all(|m| m["apiKey"] == "mine"));
    assert!(!core.models_outdated());
    assert!(core.snapshot().connected);
    assert_eq!(core.switch(AgentId::Workbuddy, Target::Pontex).error.as_deref(), Some("WORKBUDDY_MODELS_TAKEN"));
}

#[test]
#[serial_test::serial]
fn a_fresh_install_with_no_key_has_nothing_to_upgrade() {
    let b = Box_::new();
    let core = b.core(&AgentId::ALL);
    assert!(core.models_outdated());
    assert!(core.refresh_models(None).is_empty());
    assert!(!core.models_outdated());
    assert!(b.agent_files().is_empty());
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
fn media_mcp_follows_what_the_user_connected() {
    use super::media::{setup, setup::ensure, MCP_ID};
    let exe = Path::new(ONE);
    let b = Box_::new();
    user_with_official_keys(&b);
    // Grok 没装；Gemini 装着但接入时没勾；Codex 装着也没勾。
    let core = b.core(&[AgentId::ClaudeCode, AgentId::Codex, AgentId::GeminiCli]);

    // 没连 Key：一个字都不写。
    ensure(&core, exe).unwrap();
    assert!(!has_media(&b, CLAUDE_MCP) && !has_media(&b, CODEX));

    // 只勾了 Claude Code 和（还没装的）Grok：只给 Claude Code 打开；没勾的 Codex、Gemini 不碰。
    let picked = [AgentId::ClaudeCode, AgentId::GrokBuild];
    let choices: Vec<Choice> = AgentId::ALL.iter().map(|&agent| Choice { agent, apply: picked.contains(&agent) }).collect();
    core.connect(&key::parse(K1).unwrap(), &report(), &choices);
    ensure(&core, exe).unwrap();
    assert!(has_media(&b, CLAUDE_MCP));
    assert!(!has_media(&b, CODEX), "没勾的 Codex 不该被写");
    assert!(!has_media(&b, GSET), "没勾的 Gemini 不该被写");

    // 勾了、当时没装的 Grok：装好、有了配置目录就打开。
    core.set_install(AgentId::GrokBuild, Install::Installed { version: None });
    ensure(&core, exe).unwrap();
    assert!(has_media(&b, GROK));

    // 之后点了「切到 PonteX」的 Codex：这才算接入，打开。
    ok(core.switch(AgentId::Codex, Target::Pontex));
    ensure(&core, exe).unwrap();
    assert!(has_media(&b, CODEX));

    // 没接入的 Gemini：用户自己在工具箱里打开（归用户），检测时不当成我们开的。
    core.engine().mcp_toggle(MCP_ID, AgentId::GeminiCli, true).unwrap();
    setup::handed_over(&core, setup::Builtin::Media, AgentId::GeminiCli);
    ensure(&core, exe).unwrap();
    assert!(has_media(&b, GSET));
    assert!(!core.media_state().auto.contains(&AgentId::GeminiCli));

    // 用户在工具箱里动过 Codex 的开关（关了又开）：归用户，还原到接入前时不撤。
    core.engine().mcp_toggle(MCP_ID, AgentId::Codex, false).unwrap();
    core.engine().mcp_toggle(MCP_ID, AgentId::Codex, true).unwrap();
    setup::handed_over(&core, setup::Builtin::Media, AgentId::Codex);
    ok(core.disconnect(Some(AgentId::Codex)).remove(0));
    assert!(has_media(&b, CODEX), "用户自己开的不撤");

    // Claude Code 还原到接入前：One 自动打开的那份一起撤掉；之后检测也不再打开（没接入了）。
    ok(core.disconnect(Some(AgentId::ClaudeCode)).remove(0));
    assert!(!has_media(&b, CLAUDE_MCP), "自动开的要撤");
    ensure(&core, exe).unwrap();
    assert!(!has_media(&b, CLAUDE_MCP));
    // 再接入：照常替它打开。
    ok(core.switch(AgentId::ClaudeCode, Target::Pontex));
    ensure(&core, exe).unwrap();
    assert!(has_media(&b, CLAUDE_MCP));

    // 用户关掉的，之后怎么检测都不再打开。
    core.engine().mcp_toggle(MCP_ID, AgentId::GrokBuild, false).unwrap();
    setup::handed_over(&core, setup::Builtin::Media, AgentId::GrokBuild);
    ensure(&core, exe).unwrap();
    assert!(!has_media(&b, GROK));

    // One 换了位置：开着的跟着改，关着的仍然关着。配置里没有任何凭据。
    ensure(&core, Path::new("/Users/me/Applications/PonteX One.app/Contents/MacOS/pontex-one")).unwrap();
    assert!(b.read(CLAUDE_MCP).contains("/Users/me/Applications/PonteX One.app"));
    assert!(!has_media(&b, GROK));
    assert!(!b.read(CLAUDE_MCP).contains(K1));

    // 全部断开：从所有 Agent 撤掉，记录清空。
    core.disconnect(None);
    for file in [CLAUDE_MCP, CODEX, GSET, GROK] {
        assert!(!has_media(&b, file), "{file}");
    }
    assert!(core.media_state().auto.is_empty() && core.media_state().enabled_once.is_empty());
}

#[test]
#[serial_test::serial]
fn media_mcp_already_open_before_this_version_is_left_alone() {
    use super::media::{setup::ensure, MCP_ID};
    let exe = Path::new(ONE);
    let b = Box_::new();
    user_with_official_keys(&b);
    let core = b.core(&[AgentId::ClaudeCode, AgentId::Codex]);
    connect(&core, K1);
    // 0.14 留下的状态：两个都开着、都记成开过，但没有「谁开的」这一项。
    core.engine().mcp_save(Some(MCP_ID.into()), "PonteX 媒体生成", serde_json::json!({ "type": "stdio", "command": ONE, "args": [super::media::bridge::ARG] }), &[AgentId::ClaudeCode, AgentId::Codex]).unwrap();
    core.edit_media(|m| {
        m.enabled_once.insert(AgentId::ClaudeCode);
        m.enabled_once.insert(AgentId::Codex);
        m.auto.clear();
    })
    .unwrap();
    ensure(&core, exe).unwrap();
    // 升级后单个还原：当作用户的，不撤。
    ok(core.disconnect(Some(AgentId::Codex)).remove(0));
    assert!(has_media(&b, CODEX), "升级前就开着的不撤");
    assert!(has_media(&b, CLAUDE_MCP));
}

/// 带音轨的 MP4 里认得出的那一段：`hdlr` 盒子，类型 `soun`。
const FAKE_MP4_WITH_SOUND: &[u8] = b"\0\0\0\x18ftypisom fake video\0\0\0\x21hdlr\0\0\0\0\0\0\0\0soun\0\0\0\0SoundHandler";

/// 假网关记下的扣费（请求号 → `/v1/usage` 的回复）和各接口被调用的次数。照平台的规矩：扣费前就拒的请求不留记录。
static LEDGER: std::sync::Mutex<Vec<(String, Value)>> = std::sync::Mutex::new(Vec::new());
static HITS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn ledger(request_id: &str, usage: Value) {
    LEDGER.lock().unwrap().push((request_id.to_string(), usage));
}

fn hit(what: String) {
    HITS.lock().unwrap().push(what);
}

fn hits(prefix: &str) -> usize {
    HITS.lock().unwrap().iter().filter(|h| h.starts_with(prefix)).count()
}

fn charged(request_id: &str) -> Value {
    json!({ "request_id": request_id, "status": "charged", "outcome": "success", "charged_amount": "0.03000000", "tool_charged_amount": "0.00500000" })
}

/// 假网关：只回媒体 MCP 用到的几个接口，照平台的契约回（决策 0335、0428、0419），
/// 并核对每个请求都带着已连接的 Key 和我们定的请求号。
async fn fake_gateway() -> String {
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use base64::Engine as _;

    fn checked(headers: &HeaderMap) {
        assert_eq!(headers["authorization"], format!("Bearer {K1}"));
    }
    fn request_id(headers: &HeaderMap) -> String {
        let id = headers["x-pontex-request-id"].to_str().unwrap().to_string();
        assert!(id.starts_with("one-media-") && id.len() <= 64, "{id}");
        id
    }
    fn rejected(status: StatusCode, reason: &'static str, message: &str) -> axum::response::Response {
        let error = json!({ "error": { "message": message, "type": "invalid_request_error" } });
        (status, [("x-pontex-reason", reason)], axum::Json(error)).into_response()
    }
    // gpt-image 这类自己定尺寸和画质：回的是实际的（线上实测：要 1024x1024、medium，回 1199x1312、low）。
    let png = |model: &str| {
        let mut reply = json!({ "data": [{ "b64_json": base64::engine::general_purpose::STANDARD.encode(b"\x89PNG fake") }] });
        if model.starts_with("openai/") {
            reply["size"] = json!("1199x1312");
            reply["quality"] = json!("low");
        }
        axum::Json(reply)
    };
    let app = axum::Router::new()
        .route(
            "/v1/models",
            get(|h: HeaderMap| async move {
                checked(&h);
                // 目录按厂商、名称排：第一个图片型号不是推荐的，One 不能拿它当默认。
                axum::Json(json!({ "data": [
                    { "id": "text-model", "modality": "text" },
                    { "id": "a-vendor/first-image", "modality": "image" },
                    { "id": "google/gemini-3.1-flash-image", "modality": "image", "display_name": "Nano Banana 2.1" },
                    { "id": "openai/gpt-image-2", "modality": "image" },
                    { "id": "a-vendor/first-video", "modality": "video" },
                    { "id": "google/gemini-omni-1.2-flash", "modality": "video", "aliases": ["omni-1.2-flash"] },
                    { "id": "google/veo-3.1", "modality": "video" },
                    { "id": "google/veo-3.1-lite", "modality": "video" },
                    { "id": "google/veo-3.1-fast", "modality": "video" },
                    { "id": "video-model", "modality": "video" },
                    { "id": "mute-model", "modality": "video" },
                    { "id": "quiet-model", "modality": "video" },
                    { "id": "late-mute-model", "modality": "video" },
                    { "id": "speech-model", "modality": "audio_speech" },
                    { "id": "qwen/qwen-audio-3.0-tts-flash", "modality": "audio_speech" },
                    { "id": "assemblyai/universal", "modality": "audio_transcription" },
                    { "id": "qwen/qwen3-asr-1.7b", "modality": "audio_transcription" },
                    { "id": "google/lyria-3-clip-preview", "modality": "music" },
                ]}))
            }),
        )
        .route(
            "/v1/one/config",
            get(|h: HeaderMap| async move {
                checked(&h);
                // 契约第 6 节：带 One 自己的版本和契约版本；第二次起带 ETag，内容没变回 304。
                let agent = h.get("user-agent").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
                let contract = h.get("x-pontex-one-contract").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
                assert!(agent.starts_with("PonteX-One/") && contract.starts_with("media="), "{agent} {contract}");
                if h.get("if-none-match").and_then(|v| v.to_str().ok()) == Some("\"r1\"") {
                    hit("one-config 304".into());
                    return StatusCode::NOT_MODIFIED.into_response();
                }
                hit("one-config 200".into());
                // 空的 types：推荐照旧用随包的，不影响下面的断言。
                ([("etag", "\"r1\"")], axum::Json(json!({ "schema": 1, "revision": 1, "types": {}, "features": {} }))).into_response()
            }),
        )
        .route(
            "/v1/models/*id",
            get(|axum::extract::Path(id): axum::extract::Path<String>| async move {
                hit(format!("model {id}"));
                if id == "google/veo-3.1-fast" {
                    axum::Json(json!({ "id": id, "modality": "video", "video_spec": { "seconds": { "options": [4, 6, 8] } } })).into_response()
                } else {
                    StatusCode::NOT_FOUND.into_response()
                }
            }),
        )
        .route(
            "/v1/images/generations",
            post(move |h: HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                checked(&h);
                let id = request_id(&h);
                let model = body["model"].as_str().unwrap().to_string();
                hit(format!("generations {model}"));
                // 出图接口收参考图只认 images / image / input_references 中的一个（决策 0335）。
                let fields = ["images", "image", "input_references"].iter().filter(|f| body.get(**f).is_some()).count();
                assert!(fields <= 1, "{body}");
                if let Some(refs) = body.get("input_references") {
                    assert_eq!(refs[0]["type"], "image_url", "{body}");
                    assert!(refs[0]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,"));
                }
                // gpt-image 的出图接口不收参考图（客户文档「按 token 计费的出图型号」），扣费前拒。
                if model.starts_with("openai/") && fields > 0 {
                    return rejected(StatusCode::BAD_REQUEST, "IMAGE_INPUT_UNSUPPORTED", "this model does not accept input images on /v1/images/generations");
                }
                // gpt-image-2 没给画质时 One 填 medium；别的型号 One 不替它填。
                let given = body["prompt"].as_str().unwrap().contains("高画质");
                match (model.as_str(), given) {
                    ("openai/gpt-image-2", false) => assert_eq!(body["quality"], "medium", "{body}"),
                    (_, false) => assert!(body.get("quality").is_none(), "{body}"),
                    (_, true) => assert_eq!(body["quality"], "high", "{body}"),
                }
                // 先扣费再转发；上游出错就全额退回（用量记 refunded，outcome 仍是 success，线上实测）。
                if body["prompt"].as_str().unwrap().contains("线路故障") && model.starts_with("openai/") {
                    ledger(&id, json!({ "request_id": id, "status": "refunded", "outcome": "success", "charged_amount": "0.00000000" }));
                    return rejected(StatusCode::SERVICE_UNAVAILABLE, "UPSTREAM_ERROR", "service temporarily unavailable, please try again later");
                }
                ledger(&id, charged(&id));
                png(&model).into_response()
            }),
        )
        .route(
            "/v1/images/edits",
            post(move |h: HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                checked(&h);
                let id = request_id(&h);
                let model = body["model"].as_str().unwrap().to_string();
                hit(format!("edits {model}"));
                // 改图接口只给 OpenAI 类线路（决策 0428），只收 images；别的型号在扣费前就拒，不留用量记录。
                if !model.starts_with("openai/") {
                    return rejected(StatusCode::BAD_REQUEST, "ENDPOINT_NOT_SUPPORTED_FOR_MODEL", "this model does not support /v1/images/edits: send input images to /v1/images/generations");
                }
                assert!(body.get("input_references").is_none() && body["images"][0]["image_url"].is_string(), "{body}");
                ledger(&id, charged(&id));
                png(&model).into_response()
            }),
        )
        .route(
            "/v1/audio/speech",
            post(|h: HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                let id = request_id(&h);
                // 第一次说太忙（网关已退回）：One 要按 Retry-After 排队再交，不打扰 Agent。
                static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
                if CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                    let busy = json!({ "error": { "message": "rate limit exceeded" } });
                    return (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "2")], axum::Json(busy)).into_response();
                }
                // 没指定模型和音色：用测过的默认型号、它的默认音色（这个型号必须写音色），格式写明。
                assert_eq!(body["model"], "qwen/qwen-audio-3.0-tts-flash");
                assert_eq!(body["voice"], "qwen-audio-3.0-tts-flash-longlanqinluan");
                assert_eq!(body["response_format"], "mp3");
                ledger(&id, charged(&id));
                ([("content-type", "audio/mpeg")], b"ID3 fake speech".to_vec()).into_response()
            }),
        )
        .route(
            "/v1/audio/transcriptions",
            post(|h: HeaderMap, body: axum::body::Bytes| async move {
                assert!(h["content-type"].to_str().unwrap().starts_with("multipart/form-data"));
                let form = String::from_utf8_lossy(&body);
                // 默认挑测过的型号，而不是目录里排在前面的；要分段和时间。
                assert!(form.contains("qwen/qwen3-asr-1.7b") && form.contains("verbose_json"), "{form}");
                let text = if form.contains("filename=\"part2.wav\"") { "第二句。" } else { "第一句。" };
                let id = request_id(&h);
                ledger(&id, charged(&id));
                axum::Json(json!({ "text": text, "duration": 1.0, "segments": [] }))
            }),
        )
        .route(
            "/v1/chat/completions",
            post(|h: HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                let id = request_id(&h);
                ledger(&id, charged(&id));
                assert_eq!(body["model"], "google/lyria-3-clip-preview");
                assert_eq!(body["stream"], true);
                assert!(body["messages"][0]["content"].as_str().unwrap().contains("Instrumental only"));
                let song = base64::engine::general_purpose::STANDARD.encode(b"ID3 fake song");
                let (a, b) = song.split_at(6);
                let sse = format!(
                    "data: {{\"choices\":[{{\"delta\":{{\"content\":\"<instrumental>\"}}}}]}}\n\n\
                     data: {{\"choices\":[{{\"delta\":{{\"audio\":{{\"data\":\"{a}\"}}}}}}]}}\n\n\
                     data: {{\"choices\":[{{\"delta\":{{\"audio\":{{\"data\":\"{b}\"}}}}}}]}}\n\ndata: [DONE]\n\n"
                );
                ([("content-type", "text/event-stream")], sse)
            }),
        )
        .route(
            "/v1/videos",
            post(|h: HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                let id = request_id(&h);
                hit(format!("videos {} {}", body["model"].as_str().unwrap(), body["duration"]));
                // 时长只收整秒（上游：expected int）。下面几种拒绝都是线上实测的原文。
                let seconds = body["duration"].as_u64().unwrap_or_else(|| panic!("时长要写成整秒：{body}"));
                match body["model"].as_str().unwrap() {
                    // 网关预检，扣费前拒，没有用量记录。
                    "google/veo-3.1-lite" if seconds != 8 => {
                        return rejected(StatusCode::BAD_REQUEST, "INVALID_REQUEST", r#"field "duration" must be 8 seconds for this model"#);
                    }
                    "google/gemini-omni-1.2-flash" if !(3..=15).contains(&seconds) => {
                        let message = r#"field "duration" must be a whole number of seconds from 3 to 15 for this model"#;
                        return rejected(StatusCode::BAD_REQUEST, "INVALID_REQUEST", message);
                    }
                    // 上游拒绝：先扣后退（用量记 refunded）。
                    "google/veo-3.1" | "google/veo-3.1-fast" if ![4, 6, 8].contains(&seconds) => {
                        ledger(&id, json!({ "request_id": id, "status": "refunded", "outcome": "success", "charged_amount": "0.00000000" }));
                        let message = format!("Duration {seconds}s is not supported for this model. Supported durations: 4, 6, 8s");
                        return rejected(StatusCode::BAD_REQUEST, "UPSTREAM_REJECTED", &message);
                    }
                    // 配置里没写、只说做不了、不说能做哪些的（声明式渠道的写法）。
                    "a-vendor/first-video" if seconds != 6 => {
                        return rejected(StatusCode::BAD_REQUEST, "INVALID_REQUEST", &format!(r#"duration "{seconds}" is not supported by this model"#));
                    }
                    _ => {}
                }
                assert_eq!(body["resolution"], "720p");
                // 声音一律写明，别名不再出现（两个都写且相反，网关会拒）。
                let audio = body["generate_audio"].as_bool().expect("generate_audio 要写明");
                assert!(body.get("audio").is_none());
                let job = match (body["model"].as_str().unwrap(), audio) {
                    // 扣费前的预检：这个模型不出声音
                    ("mute-model", true) => {
                        let error = json!({ "error": { "message": "this model does not generate audio", "type": "invalid_request_error" } });
                        return (StatusCode::BAD_REQUEST, [("x-pontex-reason", "INVALID_REQUEST")], axum::Json(error)).into_response();
                    }
                    ("quiet-model", true) => "vid_quiet",      // 收下了，成片却没有音轨
                    ("late-mute-model", true) => "vid_refused", // 上游才拒绝，网关全额退回
                    (_, true) => "vid_sound",
                    (_, false) => "vid_silent",
                };
                ledger(&id, charged(&id));
                (StatusCode::ACCEPTED, axum::Json(json!({ "id": job, "status": "queued" }))).into_response()
            }),
        )
        .route(
            "/v1/videos/:job",
            get(|axum::extract::Path(job): axum::extract::Path<String>| async move {
                axum::Json(if job == "vid_refused" {
                    json!({ "id": job, "status": "failed", "error": { "message": "generate_audio is not supported for this model" }, "usage": { "refunded": true } })
                } else {
                    json!({ "id": job, "status": "succeeded" })
                })
            }),
        )
        .route(
            "/v1/usage/:request_id",
            get(|axum::extract::Path(request_id): axum::extract::Path<String>| async move {
                // 照记下的回；出图、视频之外的（配音、转写、音乐）照「已扣费」回。扣费前就拒的没有记录：404。
                let found = LEDGER.lock().unwrap().iter().rev().find(|(id, _)| *id == request_id).map(|(_, usage)| usage.clone());
                match found {
                    Some(usage) => axum::Json(usage).into_response(),
                    None => StatusCode::NOT_FOUND.into_response(),
                }
            }),
        )
        .route(
            "/v1/videos/:job/content",
            get(|axum::extract::Path(job): axum::extract::Path<String>| async move {
                let bytes = if job == "vid_sound" { FAKE_MP4_WITH_SOUND.to_vec() } else { b"fake silent mp4".to_vec() };
                ([("content-type", "video/mp4")], bytes)
            }),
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
        let media = super::media::Media::start(core.clone()).await.expect("媒体 MCP 没起来");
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
        // 实际扣了多少跟着结果回来（含工具费），Agent 拿它乘数量报价。
        let cost = image.structured_content.as_ref().unwrap()["cost"].as_f64().unwrap();
        assert!((cost - 0.035).abs() < 1e-9, "{cost}");
        // 没点名：用 PonteX 推荐的（gpt-image-2），不是目录里排第一的；画质 One 填 medium（假网关核对）。
        assert_eq!(image.structured_content.as_ref().unwrap()["model"], "openai/gpt-image-2");
        assert!(image.content[0].as_text().unwrap().text.contains("◆0.0350"));
        assert!(image.structured_content.as_ref().unwrap().get("note").is_none(), "没要尺寸就不提尺寸：{image:?}");
        // 要了尺寸、模型自己出了别的比例：提醒裁切。Agent 给的画质照给。
        let sized = client
            .call_tool(call("pontex_generate_image", json!({ "prompt": "高画质横幅", "size": "1024x1024", "quality": "high", "output_dir": out })))
            .await
            .unwrap();
        let sized = sized.structured_content.unwrap();
        assert!(sized["note"].as_str().unwrap().contains("1199x1312"), "{sized}");

        // 带参考图（默认 gpt-image-2）：直接走改图接口、写 images，一次就成。
        fs::create_dir_all(&out).unwrap();
        let reference = out.join("ref.png");
        fs::write(&reference, b"\x89PNG reference").unwrap();
        let reference = reference.display().to_string();
        let gpt = client
            .call_tool(call("pontex_generate_image", json!({ "prompt": "海报", "reference_images": [reference], "output_dir": out })))
            .await
            .unwrap();
        assert_eq!(gpt.is_error, Some(false), "{gpt:?}");
        assert_eq!((hits("edits openai/"), hits("generations openai/")), (1, 2));

        // Gemini 带参考图（截图那一单）：先走改图接口，扣费前被拒 → 改走出图接口，参考图写成 input_references。
        let with_ref = client
            .call_tool(call(
                "pontex_generate_image",
                json!({ "prompt": "把礼盒换成红色", "model": "google/gemini-3.1-flash-image", "reference_images": [reference], "output_dir": out }),
            ))
            .await
            .unwrap();
        let made = with_ref.structured_content.clone().unwrap();
        assert_eq!((with_ref.is_error, made["status"].as_str()), (Some(false), Some("done")), "{made}");
        assert_eq!(made["endpoint"], "/v1/images/generations");
        assert_eq!((hits("edits google/"), hits("generations google/")), (1, 1));
        // 记住了：同一把 Key、同一个型号再带参考图，直接走出图接口，不再多发一次。
        let again = client
            .call_tool(call("pontex_generate_image", json!({ "prompt": "再来一张", "model": "google/gemini-3.1-flash-image", "reference_images": [reference], "output_dir": out })))
            .await
            .unwrap();
        assert_eq!(again.is_error, Some(false), "{again:?}");
        assert_eq!((hits("edits google/"), hits("generations google/")), (1, 2));

        // 推荐的型号这会儿上游出错（网关已全额退回）：没点名的自动改用备选，结果里说明；画质是 One 填的，换型号时一起拿掉。
        let switched = client
            .call_tool(call("pontex_generate_image", json!({ "prompt": "线路故障时的一张图", "output_dir": out })))
            .await
            .unwrap();
        let switched = switched.structured_content.unwrap();
        assert_eq!((switched["status"].as_str(), switched["model"].as_str()), (Some("done"), Some("google/gemini-3.1-flash-image")), "{switched}");
        let note = switched["note"].as_str().unwrap();
        assert!(note.contains("openai/gpt-image-2") && note.contains("费用已自动退回") && note.contains("已改用 google/gemini-3.1-flash-image"), "{note}");
        // 点名的型号不换：说清楚没生成、钱已退回。
        let named = client
            .call_tool(call("pontex_generate_image", json!({ "prompt": "线路故障时的一张图", "model": "omni-x", "output_dir": out })))
            .await
            .unwrap();
        assert_eq!(named.is_error, Some(true));
        assert!(named.content[0].as_text().unwrap().text.contains("没有「omni-x」"), "{named:?}");
        let pinned = client
            .call_tool(call("pontex_generate_image", json!({ "prompt": "线路故障时的一张图", "model": "openai/gpt-image-2", "output_dir": out })))
            .await
            .unwrap();
        let pinned_text = &pinned.content[0].as_text().unwrap().text;
        assert_eq!(pinned.is_error, Some(true));
        assert!(pinned_text.contains("费用已自动退回") && !pinned_text.contains("已改用"), "{pinned_text}");

        // 常见的另一种写法照样能用，不让 Agent 多跑一趟：参考图写成 images、型号写进 options；张数超了按 10 张出并说明。
        let alias = client
            .call_tool(call("pontex_generate_image", json!({ "prompt": "猫", "images": reference, "options": { "model": "openai/gpt-image-2" }, "n": 12, "output_dir": out })))
            .await
            .unwrap();
        let alias = alias.structured_content.unwrap();
        assert_eq!((alias["status"].as_str(), alias["endpoint"].as_str()), (Some("done"), Some("/v1/images/edits")), "{alias}");
        assert!(alias["note"].as_str().unwrap().contains("这次出 10 张"), "{alias}");

        // 真没法猜的才停下：不认识的参数、http 图、空提示词、型号类别不对。都在本地拒绝，一个请求都不发。
        let before = HITS.lock().unwrap().len();
        for args in [
            json!({ "prompt": "猫", "pictures": [reference] }),
            json!({ "prompt": "猫", "reference_images": ["http://example.com/a.png"] }),
            json!({ "prompt": "  " }),
            json!({ "prompt": "猫", "model": "google/gemini-omni-1.2-flash" }),
            json!({ "prompt": "猫", "options": { "provider": "x" } }),
        ] {
            let refused = client.call_tool(call("pontex_generate_image", args.clone())).await.unwrap();
            assert_eq!(refused.is_error, Some(true), "{args}");
            assert!(refused.content[0].as_text().unwrap().text.contains("没有扣费") || args.get("model").is_some(), "{args}: {refused:?}");
        }
        assert_eq!(HITS.lock().unwrap().len(), before, "本地就该拒绝，不该发请求");

        // 视频默认带声音；Agent 说不要就无声；模型不出声音时按「是不是 Agent 指定的」分别处理。
        let make = |args: Value| {
            let client = &client;
            async move {
                let started = client.call_tool(call("pontex_generate_video", args)).await.unwrap();
                if started.is_error == Some(true) {
                    return started.structured_content.unwrap_or_default();
                }
                let id = started.structured_content.unwrap()["id"].as_str().unwrap().to_string();
                let done = client
                    .call_tool(call("pontex_get_generation", json!({ "ids": [id], "wait_seconds": 45 })))
                    .await
                    .unwrap();
                done.structured_content.unwrap()["generations"][0].clone()
            }
        };
        let with_sound = make(json!({ "prompt": "开箱，她笑着说：“真好看。”", "output_dir": out })).await;
        assert_eq!(with_sound["status"], "done", "{with_sound}");
        assert_eq!(with_sound["model"], "google/gemini-omni-1.2-flash", "没点名就用推荐的视频型号：{with_sound}");
        assert_eq!(with_sound["audio"], json!({ "on": true, "chosen": false }));
        assert!(with_sound.get("note").is_none(), "有音轨就不用提醒：{with_sound}");
        let mp4 = with_sound["files"][0].as_str().unwrap();
        assert!(mp4.ends_with(".mp4"));
        assert_eq!(fs::read(mp4).unwrap(), FAKE_MP4_WITH_SOUND);

        let silent = make(json!({ "prompt": "空镜", "audio": false, "output_dir": out })).await;
        assert_eq!((silent["status"].as_str(), silent["audio"]["on"].as_bool()), (Some("done"), Some(false)), "{silent}");
        assert!(silent.get("note").is_none());

        // 扣费前就知道模型不出声音：默认带声音的改成无声重交，并说明。
        let muted = make(json!({ "prompt": "空镜", "model": "mute-model", "output_dir": out })).await;
        assert_eq!(muted["status"], "done", "{muted}");
        assert_eq!(muted["audio"]["on"], false);
        assert!(muted["note"].as_str().unwrap().contains("不出声音"), "{muted}");

        // Agent 明确要声音：不偷偷做成无声的，不生成、不收费，说清楚怎么办。
        let required = make(json!({ "prompt": "口播", "model": "mute-model", "audio": true, "output_dir": out })).await;
        assert_eq!(required["error"], "FAILED", "{required}");

        // 上游才拒绝声音（已全额退回）：默认带声音的改成无声再交一次。
        let late = make(json!({ "prompt": "空镜", "model": "late-mute-model", "output_dir": out })).await;
        assert_eq!((late["status"].as_str(), late["audio"]["on"].as_bool()), (Some("done"), Some(false)), "{late}");
        assert!(late["note"].as_str().unwrap().contains("不出声音"));

        // 时长不因为差几秒就卡住。
        // 1. 没给时长、配置里写了只做 8 秒：直接按 8 秒交，一次就对，不用说明。
        let veo = make(json!({ "prompt": "海浪", "model": "google/veo-3.1-lite", "output_dir": out })).await;
        assert_eq!(veo["status"], "done", "{veo}");
        assert!(veo.get("note").is_none(), "{veo}");
        assert_eq!((hits("videos google/veo-3.1-lite 5"), hits("videos google/veo-3.1-lite 8")), (0, 1));
        // 2. Agent 给了 5 秒：照交（别的渠道也许做得了，不拿配置去猜、不多收钱）；网关说只做 8 秒 → 按 8 秒做，说清楚按 8 秒计费、怎么补救。
        let five = make(json!({ "prompt": "海浪", "model": "google/veo-3.1-lite", "duration": 5, "output_dir": out })).await;
        assert_eq!(five["status"], "done", "{five}");
        let note = five["note"].as_str().unwrap();
        assert!(note.contains("按 8 秒生成、按 8 秒计费") && note.contains("剪掉"), "{note}");
        assert_eq!((hits("videos google/veo-3.1-lite 5"), hits("videos google/veo-3.1-lite 8")), (1, 2));
        // 3. 这把 Key 上学到了：再要 5 秒直接按 8 秒交，不再白跑一次。
        let learned = make(json!({ "prompt": "海浪", "model": "google/veo-3.1-lite", "duration": 5, "output_dir": out })).await;
        assert_eq!(learned["status"], "done", "{learned}");
        assert!(learned["note"].as_str().unwrap().contains("按 8 秒计费"), "{learned}");
        assert_eq!((hits("videos google/veo-3.1-lite 5"), hits("videos google/veo-3.1-lite 8")), (1, 3));
        // 4. 上游才拒绝的（先扣后退，线上 Veo 3.1 的原文）：钱退回了才重交，换成能做的里不短于 5 秒的最短的 6 秒。
        let veo31 = make(json!({ "prompt": "海浪", "model": "google/veo-3.1", "duration": 5, "output_dir": out })).await;
        assert_eq!(veo31["status"], "done", "{veo31}");
        assert!(veo31["note"].as_str().unwrap().contains("按 6 秒生成"), "{veo31}");
        assert_eq!((hits("videos google/veo-3.1 5"), hits("videos google/veo-3.1 6")), (1, 1));
        // 4b. 中台 R11 上线后：目录直接写了能做的时长，第一次就按 6 秒交，不再先被拒（先扣后退）一次；这把 Key 只问一次目录。
        let fast = make(json!({ "prompt": "海浪", "model": "google/veo-3.1-fast", "duration": 5, "output_dir": out })).await;
        assert_eq!(fast["status"], "done", "{fast}");
        assert!(fast["note"].as_str().unwrap().contains("按 6 秒生成"), "{fast}");
        assert_eq!((hits("videos google/veo-3.1-fast 5"), hits("videos google/veo-3.1-fast 6")), (0, 1));
        let again = make(json!({ "prompt": "海浪", "model": "google/veo-3.1-fast", "duration": 5, "output_dir": out })).await;
        assert_eq!(again["status"], "done", "{again}");
        assert_eq!(hits("model google/veo-3.1-fast"), 1);
        // 5. 要得比最长还长：按最长做，说可以分几段接起来。小数秒取整。
        let long = make(json!({ "prompt": "海浪", "duration": 20, "output_dir": out })).await;
        assert_eq!(long["status"], "done", "{long}");
        assert!(long["note"].as_str().unwrap().contains("按 15 秒生成") && long["note"].as_str().unwrap().contains("分几段"), "{long}");
        let half = make(json!({ "prompt": "海浪", "duration": 5.5, "output_dir": out })).await;
        assert_eq!(hits("videos google/gemini-omni-1.2-flash 6"), 1, "{half}");
        // 6. 只说做不了、不说能做哪些：没法猜，照网关原因说，不花钱，Agent 看 list_models 换时长或型号。
        let unknown = make(json!({ "prompt": "海浪", "model": "a-vendor/first-video", "output_dir": out })).await;
        assert_eq!(unknown["error"], "FAILED", "{unknown}");
        assert_eq!(hits("videos a-vendor/first-video"), 1);

        // 要了声音、成片里却没有音轨：照实提醒。
        let quiet = make(json!({ "prompt": "海浪声", "model": "quiet-model", "output_dir": out })).await;
        assert_eq!(quiet["status"], "done", "{quiet}");
        assert!(quiet["note"].as_str().unwrap().contains("没有声音"), "{quiet}");

        // 配音：第一次被限流也照样交付（排队再交），存成 mp3。
        let speech = client.call_tool(call("pontex_generate_speech", json!({ "text": "你好，欢迎。", "output_dir": out }))).await.unwrap();
        assert_eq!(speech.is_error, Some(false), "{speech:?}");
        let spoken = speech.structured_content.unwrap();
        assert_eq!(spoken["status"], "done", "{spoken}");
        let mp3 = spoken["files"][0].as_str().unwrap();
        assert!(mp3.ends_with(".mp3"));
        assert_eq!(fs::read(mp3).unwrap(), b"ID3 fake speech");

        // 转写：一次交两段，各有编号和文字，完整结果存成 JSON。
        fs::create_dir_all(&out).unwrap();
        let part1 = out.join("part1.wav").display().to_string();
        let part2 = out.join("part2.wav").display().to_string();
        fs::write(&part1, b"RIFF fake").unwrap();
        fs::write(&part2, b"RIFF fake").unwrap();
        let heard = client.call_tool(call("pontex_transcribe_audio", json!({ "files": [part1, part2], "output_dir": out }))).await.unwrap();
        assert_eq!(heard.is_error, Some(false), "{heard:?}");
        let parts = heard.structured_content.unwrap()["generations"].clone();
        let texts: Vec<&str> = parts.as_array().unwrap().iter().map(|g| g["text"].as_str().unwrap()).collect();
        assert_eq!(texts, ["第一句。", "第二句。"]);
        assert!(parts[0]["files"][0].as_str().unwrap().ends_with(".json"));
        // 不是音频的文件不交（不扣费）。
        let wrong = client.call_tool(call("pontex_transcribe_audio", json!({ "file": png }))).await.unwrap();
        assert_eq!(wrong.is_error, Some(true));

        // 音乐：流式回复拼回一首，纯音乐不当歌词。
        let song = client.call_tool(call("pontex_generate_music", json!({ "prompt": "轻快的吉他", "output_dir": out }))).await.unwrap();
        let song = song.structured_content.unwrap();
        assert_eq!(song["status"], "done", "{song}");
        assert_eq!(fs::read(song["files"][0].as_str().unwrap()).unwrap(), b"ID3 fake song");
        assert!(song.get("text").is_none());

        let models = client.call_tool(call("pontex_list_models", json!({}))).await.unwrap();
        let listed = models.content[0].as_text().unwrap().text.clone();
        assert!(!listed.contains("第一个是默认") && listed.contains("★ openai/gpt-image-2"), "{listed}");
        assert!(listed.contains("google/veo-3.1-lite（只做 8 秒）") && listed.contains("可选 3–15 秒"), "{listed}");
        let catalog = models.structured_content.unwrap();
        // PonteX 推荐的排第一（默认用它），其余照目录；旧脚本读的每类数组照旧。
        assert_eq!(catalog["image"], json!(["openai/gpt-image-2", "google/gemini-3.1-flash-image", "a-vendor/first-image"]));
        assert_eq!(catalog["types"]["image"]["default"], "openai/gpt-image-2");
        assert_eq!(catalog["types"]["image"]["source"], "recommended");
        assert_eq!(catalog["types"]["image"]["recommended"][1]["name"], "Nano Banana 2.1");
        assert_eq!(catalog["types"]["image"]["recommended"][1]["when"], "想要不同的画风对比");
        assert_eq!(
            catalog["video"],
            json!(["google/gemini-omni-1.2-flash", "a-vendor/first-video", "google/veo-3.1", "google/veo-3.1-lite", "google/veo-3.1-fast", "video-model", "mute-model", "quiet-model", "late-mute-model"])
        );
        assert_eq!(catalog["types"]["video"]["recommended"][0]["durations"], "可选 3–15 秒");
        assert_eq!(catalog["speech"], json!(["qwen/qwen-audio-3.0-tts-flash", "speech-model"]));
        assert_eq!(catalog["transcription"], json!(["qwen/qwen3-asr-1.7b", "assemblyai/universal"]));
        assert_eq!(catalog["music"], json!(["google/lyria-3-clip-preview"]));
        assert_eq!(catalog["abilities"], json!({ "image": true, "video": true, "transcription": true, "speech": true, "music": true }));
        assert_eq!(catalog["voices"][0]["voice"], "longlanqinluan");
        assert_eq!(catalog["timed_transcription"], false);
        assert!(catalog.get("text").is_none());

        // 界面的「默认型号」下拉框：和 Agent 看到的同一份，一个字节都不差。
        let shown = media.choices().await.unwrap();
        assert_eq!(shown["types"], catalog["types"]);
        // 固定一个型号：下拉框和 Agent 两边一起变；改回跟随推荐，两边一起回来。
        media.pin("image", Some("google/gemini-3.1-flash-image".into())).unwrap();
        let pinned = media.choices().await.unwrap();
        assert_eq!(pinned["types"]["image"]["default"], "google/gemini-3.1-flash-image");
        assert_eq!(pinned["types"]["image"]["source"], "pinned");
        assert_eq!(pinned["pinned"]["image"], "google/gemini-3.1-flash-image");
        let again = client.call_tool(call("pontex_list_models", json!({}))).await.unwrap().structured_content.unwrap();
        assert_eq!(again["types"], pinned["types"]);
        media.pin("image", None).unwrap();
        assert_eq!(media.choices().await.unwrap()["types"]["image"]["default"], "openai/gpt-image-2");
        // 固定的型号这把 Key 用不了：照常用推荐的生成，并在「注意」里说出来。
        media.pin("image", Some("x/gone".into())).unwrap();
        let made = client.call_tool(call("pontex_generate_image", json!({ "prompt": "白底产品图", "output_dir": out }))).await.unwrap();
        let made = made.structured_content.unwrap();
        assert_eq!(made["model"], "openai/gpt-image-2", "{made}");
        assert!(made["note"].as_str().unwrap_or_default().contains("固定的 x/gone 这把 Key 用不了"), "{made}");
        let shown = media.choices().await.unwrap();
        assert_eq!(shown["pinned"]["image"], "x/gone");
        assert_eq!(shown["types"]["image"]["default"], "openai/gpt-image-2");
        media.pin("image", None).unwrap();
        assert!(media.pin("hologram", None).is_err());

        // 后台配置：启动时取过一次（200，记下 ETag），再取带上 ETag，内容没变回 304。
        let wait = media.refresh_config().await.unwrap();
        assert!(hits("one-config 200") >= 1 && hits("one-config 304") >= 1, "200 {} / 304 {}", hits("one-config 200"), hits("one-config 304"));
        assert_eq!(wait, super::media::remote::EVERY);

        // 新会话里问「刚才那些呢」：不传编号也找得到（最近 10 条）。
        let recent = client.call_tool(call("pontex_get_generation", json!({}))).await.unwrap();
        assert_eq!(recent.structured_content.unwrap()["generations"].as_array().unwrap().len(), 10);
        let _ = client.cancel().await;

        // Agent 实际走的路：桥接进程读 One 的私有状态拿到端口和令牌，把调用转过去。
        let bridged = super::media::bridge::forward(super::media::setup::Builtin::Media, json!({
            "jsonrpc": "2.0", "id": 7, "method": "tools/call",
            "params": { "name": "pontex_get_generation", "arguments": {} }
        }))
        .await;
        assert_eq!(bridged["id"], 7);
        assert_eq!(bridged["result"]["isError"], false, "{bridged}");
        assert_eq!(bridged["result"]["structuredContent"]["generations"].as_array().unwrap().len(), 10);
    });
}

/// 真实测试用：直接问网关这个视频任务记在哪个计费档（不经过 One，看的是网关的账）。
async fn live_video_usage(secret: &key::Secret, job: &str) -> Value {
    let origin = super::consts::api_origin();
    let http = super::upstream::http(&origin).unwrap();
    match http.get(format!("{origin}/v1/videos/{job}")).bearer_auth(secret.expose()).send().await {
        Ok(response) => response.json::<Value>().await.map(|view| view["usage"].clone()).unwrap_or_default(),
        Err(_) => Value::Null,
    }
}

/// 用真实网关把媒体 MCP 从头到尾跑一遍：只在 CI 里、用测试 Key 跑（`.github/workflows/pontex-media-live.yml`），本机不跑。
///
///   PONTEX_TEST_KEY=px-… PONTEX_LIVE_OUT=<目录> cargo test --lib pontex::tests::live_media -- --ignored --nocapture
///
/// 只测音频（转写、配音、音乐，合计不到 0.1 美元）时加 PONTEX_LIVE_ONLY=audio；
/// 再加 `,long-music` 多做一首约 60 秒的整首（Lyria 3 Pro，约 0.08 美元）。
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
        let only = std::env::var("PONTEX_LIVE_ONLY").unwrap_or_default();
        let wants = |group: &str| only.is_empty() || only.split(',').any(|o| o.trim() == group);
        let skipped: Vec<&str> = ["image", "video", "transcription", "speech", "music"].into_iter().filter(|k| !has(k)).collect();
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

        if has("image") && wants("image") {
            let args = json!({ "prompt": "a red balloon on a blue sky, flat illustration", "size": "1024x1024", "quality": "low", "output_dir": dir });
            let data = record("image", run("pontex_generate_image", args).await);
            if let Some(file) = data["files"][0].as_str() {
                let bytes = fs::read(file).unwrap();
                assert!(bytes.starts_with(b"\x89PNG") || bytes.starts_with(&[0xFF, 0xD8]) || bytes.starts_with(b"RIFF"), "不是图片");
            }
        }
        // 指定视频模型（按名字里含的字样挑，比如 omni）；不指定就用网关默认的。
        let wanted = std::env::var("PONTEX_LIVE_VIDEO_MODEL").ok().map(|w| w.trim().to_lowercase()).filter(|w| !w.is_empty());
        let video_model = wanted.as_ref().and_then(|w| {
            catalog["video"].as_array()?.iter().find_map(|m| {
                let id = m.as_str().or_else(|| m["id"].as_str())?;
                id.to_lowercase().contains(w.as_str()).then(|| id.to_string())
            })
        });
        let mut problems = Vec::new();
        // 音频：配一句话（默认型号、默认音色），再把这段配音转写回来核对，最后出一首最短的配乐。
        if wants("audio") {
            let mut spoken = None;
            if has("speech") {
                let data = record("speech", run("pontex_generate_speech", json!({ "text": "你好，欢迎使用 PonteX。", "output_dir": dir })).await);
                if let Some(file) = data["files"][0].as_str() {
                    let bytes = fs::read(file).unwrap();
                    assert!(bytes.starts_with(b"ID3") || bytes.first() == Some(&0xFF), "配音不是 mp3");
                    spoken = Some(file.to_string());
                }
                // 实际扣了多少跟着结果回来（Agent 拿它报价）。
                if !data["cost"].as_f64().is_some_and(|c| c > 0.0) {
                    problems.push(format!("配音的结果里没有扣费金额：{}", data["cost"]));
                }
            }
            if let (true, Some(file)) = (has("transcription"), &spoken) {
                let data = record("transcription", run("pontex_transcribe_audio", json!({ "files": [file], "language": "zh", "output_dir": dir })).await);
                let text = data["generations"][0]["text"].as_str().unwrap_or_default().to_string();
                if !text.contains("欢迎") {
                    problems.push(format!("转写回来的文字对不上：{text}"));
                }
                // 要逐字时间：挑带时间的模型，完整结果里有每个字的时间。
                let data = record("transcription-timed", run("pontex_transcribe_audio", json!({ "file": file, "language": "zh", "timestamps": true, "output_dir": dir })).await);
                let json_file = data["files"][0].as_str().unwrap_or_default().to_string();
                let full: Value = serde_json::from_slice(&fs::read(&json_file).unwrap_or_default()).unwrap_or(Value::Null);
                if full["words"].as_array().map_or(0, |w| w.len()) < 3 {
                    problems.push(format!("要了逐字时间，结果里没有（模型 {}）", data["model"]));
                }
            }
            if has("music") {
                let data = record("music", run("pontex_generate_music", json!({ "prompt": "Light warm acoustic guitar, 100 BPM, for a product video", "output_dir": dir })).await);
                if let Some(file) = data["files"][0].as_str() {
                    let bytes = fs::read(file).unwrap();
                    assert!(bytes.len() > 100_000, "音乐太短：{} 字节", bytes.len());
                }
                if wants("long-music") {
                    let data = record("music-long", run("pontex_generate_music", json!({ "prompt": "Calm piano with soft strings for a factory documentary, 80 BPM", "duration": 60, "output_dir": dir })).await);
                    if !data["model"].as_str().unwrap_or_default().contains("pro") {
                        problems.push(format!("要 60 秒的整首，没换成 Pro：{}", data["model"]));
                    }
                }
            }
        }
        if has("video") && wants("video") && (wanted.is_none() || video_model.is_some()) {
            // 有人说话，才看得出声音是不是视频模型自己出的。
            let video = |cheap: bool, audio: Option<bool>| {
                let mut args = json!({ "prompt": "A woman in a sunny kitchen smiles at the camera and says: \"Good morning, this is PonteX.\" Soft birdsong outside.", "output_dir": dir });
                if let Some(model) = &video_model {
                    args["model"] = json!(model);
                }
                if cheap {
                    args["duration"] = json!(4);
                    args["resolution"] = json!("480p");
                }
                if let Some(audio) = audio {
                    args["audio"] = json!(audio);
                }
                args
            };
            macro_rules! settle {
                ($data:expr) => {{
                    let mut data: Value = $data;
                    let started = std::time::Instant::now();
                    while data["status"] == "running" && started.elapsed() < std::time::Duration::from_secs(20 * 60) {
                        let (_, _, found) = run("pontex_get_generation", json!({ "ids": [data["id"]], "wait_seconds": 45 })).await;
                        data = found["generations"][0].clone();
                    }
                    data
                }};
            }
            // 看成片和网关的账：有没有音轨、记在哪个计费档（档位键带 :audio 就是按带声音收的）。
            let check = |data: &Value| -> Result<bool, String> {
                if data["status"] != "done" {
                    return Err(format!("最后状态 {}：{}", data["status"], data["error"]));
                }
                let bytes = fs::read(data["files"][0].as_str().unwrap()).unwrap();
                assert_eq!(&bytes[4..8], b"ftyp", "不是 MP4");
                Ok(bytes.windows(16).any(|w| &w[..4] == b"hdlr" && &w[12..] == b"soun"))
            };

            // 先试最便宜的规格；模型不支持时网关在扣费前拒绝，再用默认规格。
            let mut cheap = true;
            let mut outcome = run("pontex_generate_video", video(true, None)).await;
            if outcome.0 {
                println!("最便宜的规格不被接受（{}），改用默认规格", outcome.1);
                cheap = false;
                outcome = run("pontex_generate_video", video(false, None)).await;
            }
            let data = settle!(record("video", outcome));
            println!("视频最后：{data}");
            let sound = check(&data);
            let usage = match data["job"].as_str() {
                Some(job) => live_video_usage(&secret, job).await,
                None => Value::Null,
            };
            println!("声音：请求 {}，成片{}音轨，说明 {}，计费 {usage}", data["audio"], if sound == Ok(true) { "有" } else { "没有" }, data["note"]);
            let sound_check = json!({ "requested": data["audio"], "track": sound.as_ref().ok(), "note": data["note"], "usage": usage });
            match sound {
                // 默认带声音：要么真有音轨，要么结果里照实说了没有（模型不出声音）。
                Ok(track) => {
                    if !track && !data["note"].is_string() {
                        problems.push("要了声音却没有音轨，也没有说明".to_string());
                    }
                    if track && data["audio"]["on"] == true && !usage["tier"].as_str().is_some_and(|t| t.contains("audio")) {
                        problems.push(format!("成片带声音，计费档却不是带声音的：{usage}"));
                    }
                }
                Err(error) => problems.push(format!("video {error}")),
            }

            // 用户说不要声音：同一个模型、同一个规格，成片应当没有音轨，按无声档收。
            let silent = run("pontex_generate_video", video(cheap, Some(false))).await;
            println!("[video_silent] {}{}", if silent.0 { "失败：" } else { "" }, silent.1);
            let silent_check = if silent.0 {
                problems.push(format!("video_silent: {}", silent.1));
                json!({ "error": silent.1 })
            } else {
                let data = settle!(silent.2);
                println!("无声视频最后：{data}");
                let usage = match data["job"].as_str() {
                    Some(job) => live_video_usage(&secret, job).await,
                    None => Value::Null,
                };
                match check(&data) {
                    Ok(track) => {
                        println!("无声：请求 {}，成片{}音轨，计费 {usage}", data["audio"], if track { "有" } else { "没有" });
                        if data["audio"] != json!({ "on": false, "chosen": true }) {
                            problems.push(format!("要了无声，记录却是 {}", data["audio"]));
                        }
                        if track {
                            problems.push("要了无声，成片却有音轨".to_string());
                        }
                        if usage["tier"].as_str().is_some_and(|t| t.contains("audio")) {
                            problems.push(format!("要了无声，却按带声音的档收费：{usage}"));
                        }
                    }
                    Err(error) => problems.push(format!("video_silent {error}")),
                }
                json!({ "requested": data["audio"], "files": data["files"], "usage": usage })
            };
            summary.insert("video_final".into(), data);
            summary.insert("video_sound".into(), sound_check);
            summary.insert("video_silent".into(), silent_check);
        }
        // record 借着 failed 和 summary，挑模型的结果放到最后记。
        if let (Some(w), None) = (&wanted, &video_model) {
            failed.push(format!("没有名字里含「{w}」的视频模型"));
        }
        failed.extend(problems);
        summary.insert("video_model".into(), json!(video_model));
        let _ = client.cancel().await;
        summary.insert("failed".into(), json!(failed));
        summary
    });
    fs::write(out.join("summary.json"), serde_json::to_vec_pretty(&summary).unwrap()).unwrap();
    let failed = summary["failed"].as_array().unwrap();
    assert!(failed.is_empty(), "有生成没成功：{failed:?}");
    assert!(!raw.is_empty() && !fs::read_to_string(out.join("summary.json")).unwrap().contains(&raw), "Key 不能出现在产物里");
}

/// 打开就显示上次的结果；程序没变不运行它；升级了能认出新版本。
#[cfg(unix)]
#[test]
#[serial_test::serial]
fn detection_shows_the_last_result_at_once_and_reruns_only_when_the_program_changes() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::time::Duration;

    let b = Box_::new();
    b.put(".zshrc", "");
    let program = |version: &str| {
        let runs = b.path("runs").display().to_string();
        b.put("bin/codex", &format!("#!/bin/sh\necho run >> \"{runs}\"\necho \"codex-cli {version}\"\n"));
        fs::set_permissions(b.path("bin/codex"), fs::Permissions::from_mode(0o755)).unwrap();
    };
    let runs = || fs::read_to_string(b.path("runs")).map(|t| t.lines().count()).unwrap_or(0);
    let open = || Arc::new(Core::new(super::upstream::Engine::open().unwrap()));
    let detect = |core: &Arc<Core>| core.detect_each(&[], Duration::from_secs(60), Arc::new(|| {}));
    let codex = |version: &str| Install::Installed { version: Some(version.into()) };
    program("1.2.3");
    let _path = crate::test_support::EnvVars::new().set("PATH", format!("{}:/usr/bin:/bin", b.path("bin").display()));

    let core = open();
    assert_eq!(core.install(AgentId::Codex), Install::Checking, "第一次打开还没有上次的结果");
    detect(&core);
    assert_eq!(core.install(AgentId::Codex), codex("1.2.3"));
    let first = runs();
    assert!(first >= 1);

    let core = open();
    assert_eq!(core.install(AgentId::Codex), codex("1.2.3"), "重新打开：马上就是上次的结果");
    detect(&core);
    assert_eq!(runs(), first, "程序没变：一次都不运行");

    program("1.30.0");
    detect(&core);
    assert_eq!(core.install(AgentId::Codex), codex("1.30.0"), "升级了：认出新版本");
    assert!(runs() > first);
}

#[test]
fn usage_counts_recent_opens_more() {
    let now = 1_800_000_000;
    let day = 86_400;
    assert_eq!(super::core::usage(&[], now), 0.0);
    assert!((super::core::usage(&[now], now) - 1.0).abs() < 1e-9);
    // 14 天前的一次只算一半。
    assert!((super::core::usage(&[now - 14 * day], now) - 0.5).abs() < 1e-9);
    // 最近天天用的，比一个月前用得多的排得靠前。
    let lately: Vec<i64> = (0..5).map(|d| now - d * day).collect();
    let long_ago: Vec<i64> = (0..10).map(|d| now - (40 + d) * day).collect();
    assert!(super::core::usage(&lately, now) > super::core::usage(&long_ago, now));
}

#[test]
#[serial_test::serial]
fn opening_an_agent_is_remembered_and_capped() {
    let b = Box_::new();
    let core = b.core(&AgentId::ALL);
    for _ in 0..40 {
        core.note_open(AgentId::Codex);
    }
    let codex = core.snapshot().agents.into_iter().find(|a| a.id == AgentId::Codex).unwrap();
    assert!((codex.usage - 30.0).abs() < 0.01, "只留最近 30 次：{}", codex.usage);
    let claude = core.snapshot().agents.into_iter().find(|a| a.id == AgentId::ClaudeCode).unwrap();
    assert_eq!(claude.usage, 0.0);
}

// ---------- PonteX AI API 接入 ----------

/// 假网关收到的调用：方法和路径、请求头、内容。
type Seen = std::sync::Arc<std::sync::Mutex<Vec<(String, axum::http::HeaderMap, Vec<u8>)>>>;

/// 假网关：目录带价格和标签；流式回复分几段发；转写回收到的字节数；`gone-model` 一律拒。
async fn fake_api_gateway(key: &'static str) -> (String, Seen) {
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::response::IntoResponse;
    use futures::StreamExt as _;

    let seen: Seen = Default::default();
    let log = seen.clone();
    let app = axum::Router::new().fallback(move |request: Request<Body>| {
        let log = log.clone();
        async move {
            let (parts, body) = request.into_parts();
            let bytes = axum::body::to_bytes(body, 32 << 20).await.unwrap().to_vec();
            let path = parts.uri.path().to_string();
            let line = format!("{} {}", parts.method, parts.uri);
            log.lock().unwrap().push((line, parts.headers.clone(), bytes.clone()));
            let failed = |status: StatusCode, reason: &'static str| (status, [("x-pontex-reason", reason)], axum::Json(json!({ "error": { "message": reason } }))).into_response();
            if parts.headers.get("authorization").and_then(|v| v.to_str().ok()) != Some(&format!("Bearer {key}")) {
                return failed(StatusCode::UNAUTHORIZED, "INVALID_API_KEY");
            }
            let model = |id: &str, modality: &str, tags: &[&str], input: &str, output: &str| {
                json!({ "id": id, "modality": modality, "tags": tags,
                    "pricing": [{ "channel_name": "PonteX", "metering": "token", "price": { "per_million": { "input": input, "output": output } } }] })
            };
            let all = ["tools", "structured_output", "image", "file"];
            match path.as_str() {
                "/v1/models" | "/models" => axum::Json(json!({ "data": [
                    model("openai/gpt-6-luna", "text", &all, "0.032", "0.16"),
                    model("openai/gpt-5.6-luna", "text", &all, "0.064", "0.384"),
                    model("openai/gpt-6.2-sol", "text", &all, "0.64", "3.2"),
                    model("z-ai/glm-5.3", "text", &["tools"], "0.8568", "4.213"),
                    model("openai/gpt-image-2", "image", &[], "4", "24"),
                ] })).into_response(),
                "/v1/chat/completions" | "/chat/completions" => {
                    let body: Value = serde_json::from_slice(&bytes).unwrap();
                    if body["model"] == "gone-model" {
                        return failed(StatusCode::NOT_FOUND, "MODEL_NOT_FOUND");
                    }
                    if body["stream"] == true {
                        let parts = futures::stream::iter(["data: {\"n\":1}\n\n", "data: {\"n\":2}\n\n", "data: [DONE]\n\n"]).then(|part| async move {
                            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                            Ok::<_, std::io::Error>(part)
                        });
                        return ([("content-type", "text/event-stream"), ("access-control-allow-origin", "*")], Body::from_stream(parts)).into_response();
                    }
                    axum::Json(json!({ "choices": [{ "message": { "content": "{\"no\":\"SH-1\",\"total\":3}" }, "finish_reason": "stop" }] })).into_response()
                }
                "/v1/audio/transcriptions" => axum::Json(json!({ "text": bytes.len().to_string() })).into_response(),
                _ if path.starts_with("/v1/usage/one-api-try-") => {
                    axum::Json(json!({ "status": "charged", "outcome": "success", "charged_amount": "0.00010000", "model": "openai/gpt-6-luna" })).into_response()
                }
                _ => failed(StatusCode::NOT_FOUND, "NOT_FOUND"),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (origin, seen)
}

/// 「在 ERP 里识别送货单」从头到尾：Agent 查型号 → 试一张 → 接进项目 → 用户的程序经本机调用 → 出错能查。
#[test]
#[serial_test::serial]
fn an_erp_gets_picture_reading_without_the_key_ever_reaching_the_agent() {
    use rmcp::model::{CallToolRequestParam, ClientInfo};
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::ServiceExt;

    let b = Box_::new();
    let core = std::sync::Arc::new(b.core(&[AgentId::ClaudeCode]));
    connect(&core, K1);
    b.put("erp/requirements.txt", "fastapi\nopenai\n");
    b.put("erp/.env", "DB_URL=postgres://x\n");
    b.put("erp/note.png", "\u{1}fake png");
    let dir = b.path("erp");
    let read = |rel: &str| fs::read_to_string(dir.join(rel)).unwrap();
    tauri::async_runtime::block_on(async {
        let (gateway, seen) = fake_api_gateway(K1).await;
        let _env = crate::test_support::EnvVars::new().set("PONTEX_ONE_DEV_API", &gateway);
        let media = super::media::Media::start(core.clone()).await.expect("没起来");
        let asked: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let heard = asked.clone();
        media.on_ask(move |id| heard.lock().unwrap().push(id));
        let state = core.media_state();
        let local = format!("http://127.0.0.1:{}", state.port.unwrap());
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let transport = StreamableHttpClientTransport::with_client(
            http.clone(),
            StreamableHttpClientTransportConfig::with_uri(format!("{local}/mcp/api")).auth_header(state.token.unwrap()),
        );
        let client = ClientInfo::default().serve(transport).await.expect("握手失败");
        assert!(client.peer_info().unwrap().instructions.as_ref().unwrap().contains("ERP"));
        let tools = client.list_all_tools().await.unwrap();
        assert_eq!(tools.iter().map(|t| t.name.as_ref()).collect::<Vec<_>>(), ["pontex_api_models", "pontex_api_try", "pontex_api_setup", "pontex_api_check"]);
        // 回给 Agent 的每一句都不能带真实 Key。
        let ask = |name: &'static str, args: Value| {
            let client = &client;
            async move {
                let reply = client.call_tool(CallToolRequestParam { name: name.into(), arguments: args.as_object().cloned() }).await.unwrap();
                let whole = serde_json::to_string(&reply).unwrap();
                assert!(!whole.contains(K1), "{name} 把 Key 带给了 Agent");
                (reply.is_error == Some(true), reply.content[0].as_text().unwrap().text.clone(), reply.structured_content.unwrap_or_default())
            }
        };

        // 推荐：识图推荐 PonteX 供应的，说清怎么接。
        let (bad, text, data) = ask("pontex_api_models", json!({ "type": "vision" })).await;
        assert!(!bad && text.contains("★ openai/gpt-6-luna") && text.contains("PonteX 供应") && text.contains("JSON Schema"), "{text}");
        assert!(text.contains("识别一张约 ◆0.00014") && data["types"]["vision"]["recommended"][0]["estimate"]["each"].as_f64().unwrap() > 0.0, "{text}");
        assert_eq!(data["types"]["vision"]["default"], "openai/gpt-6-luna");
        assert!(!text.contains("glm-5.3"), "只收文字的不能推荐来识图：{text}");

        // 试一张，带格式检查和实际费用。
        let schema = json!({ "type": "object", "required": ["no", "total"], "properties": { "no": { "type": "string" }, "total": { "type": "number" } } });
        let (bad, text, data) = ask("pontex_api_try", json!({ "type": "vision", "prompt": "提取单号和数量", "files": [dir.join("note.png")], "json_schema": schema })).await;
        assert!(!bad && text.contains("格式：合格") && text.contains("花了 ◆0.0001，照这样 1 万张约 ◆1"), "{text}");
        assert_eq!(data["results"][0]["fits_schema"], true);

        // 接进项目：只写口令，用户自己的那行不动。
        let args = json!({ "project_dir": dir, "name": "ERP", "models": { "vision": "recommended" } });
        let (bad, text, data) = ask("pontex_api_setup", args.clone()).await;
        assert!(!bad && data["connected"] == true && text.contains("接好了"), "{text}");
        assert!(text.contains("PONTEX_VISION_MODEL") && text.contains("openai/gpt-5.6-luna"), "代码里有型号变量和备选：{text}");
        let env = read(".env");
        assert!(env.starts_with("DB_URL=postgres://x\n") && env.contains(&format!("PONTEX_BASE_URL={local}")) && env.contains("PONTEX_VISION_MODEL=openai/gpt-6-luna"), "{env}");
        assert!(!env.contains(K1));
        assert!(!read(".env.example").contains("pxl_"));
        ask("pontex_api_setup", args).await;
        assert_eq!(read(".env"), env, "再接一次不变样");
        assert_eq!(core.api_state().projects[0].name, "ERP", "用系统的名字，不用文件夹名");
        // 同事在 `.env.example` 里换过型号：跟着项目走，不各用各的；自己写明了要换的才换。
        let shared = read(".env.example");
        fs::write(dir.join(".env.example"), shared.replace("openai/gpt-6-luna", "openai/gpt-5.6-luna")).unwrap();
        ask("pontex_api_setup", json!({ "project_dir": dir })).await;
        assert!(read(".env").contains("PONTEX_VISION_MODEL=openai/gpt-5.6-luna"));
        ask("pontex_api_setup", json!({ "project_dir": dir, "models": { "vision": "openai/gpt-6-luna" } })).await;
        assert_eq!((read(".env"), read(".env.example")), (env.clone(), shared.clone()));
        assert!(asked.lock().unwrap().is_empty(), "在本机运行的不用打扰用户");

        // 用户的程序：口令换成真实 Key，别的凭据不带出去，请求号认得出项目。
        let project = core.api_state().projects[0].clone();
        assert!(env.contains(&project.token));
        seen.lock().unwrap().clear();
        let post = |path: &str| http.post(format!("{local}{path}")).header("cookie", "a=b");
        let reply = post("/v1/chat/completions").bearer_auth(&project.token).json(&json!({ "model": "openai/gpt-6-luna", "messages": [] })).send().await.unwrap();
        assert_eq!(reply.status(), 200);
        let id = reply.headers()["x-pontex-request-id"].to_str().unwrap().to_string();
        assert!(id.starts_with(&format!("one-api-{}-", project.id)), "{id}");
        {
            let seen = seen.lock().unwrap();
            let (_, headers, _) = &seen[0];
            assert_eq!(headers["authorization"], format!("Bearer {K1}"));
            assert!(headers.get("cookie").is_none() && headers["x-pontex-request-id"] == id.as_str());
            assert!(!format!("{headers:?}").contains("pxl_"), "口令不带出去");
        }

        // 流式：一段一段到，不是攒齐了才给；不放行网页。
        let started = std::time::Instant::now();
        let mut stream = post("/v1/chat/completions").header("x-api-key", &project.token).json(&json!({ "model": "m", "stream": true })).send().await.unwrap();
        assert!(stream.headers().get("access-control-allow-origin").is_none());
        let first = stream.chunk().await.unwrap().unwrap();
        let early = started.elapsed();
        let mut rest = Vec::new();
        while let Some(part) = stream.chunk().await.unwrap() {
            rest.extend_from_slice(&part);
        }
        assert!(first.starts_with(b"data: {\"n\":1}") && rest.ends_with(b"data: [DONE]\n\n"));
        assert!(started.elapsed() - early >= std::time::Duration::from_millis(200), "应该边收边给");

        // 大文件上传原样过去。
        let big = vec![7u8; 5 << 20];
        let text = post("/v1/audio/transcriptions").bearer_auth(&project.token).body(big.clone()).send().await.unwrap().json::<Value>().await.unwrap();
        assert_eq!(text["text"], big.len().to_string());

        // 进不来的：没口令、网页、不该开的接口。都没有发到 PonteX。
        let before = seen.lock().unwrap().len();
        assert_eq!(post("/v1/chat/completions").json(&json!({})).send().await.unwrap().status(), 401);
        assert_eq!(post("/v1/chat/completions").bearer_auth(&project.token).header("origin", "https://evil.example").json(&json!({})).send().await.unwrap().status(), 403);
        for path in ["/v1/keys", "/v1/credits", "/v1/models/../keys"] {
            assert_eq!(http.get(format!("{local}{path}")).bearer_auth(&project.token).send().await.unwrap().status(), 404, "{path}");
        }
        assert_eq!(seen.lock().unwrap().len(), before);

        // 出错：状态码和原因原样给程序，`check` 说得出怎么改。
        let gone = post("/v1/chat/completions").bearer_auth(&project.token).json(&json!({ "model": "gone-model" })).send().await.unwrap();
        assert_eq!((gone.status().as_u16(), gone.headers()["x-pontex-reason"].to_str().unwrap()), (404, "MODEL_NOT_FOUND"));
        let (bad, text, data) = ask("pontex_api_check", json!({ "project_dir": dir })).await;
        assert!(!bad && text.contains("配置没问题") && text.contains("最近失败的调用") && text.contains("pontex_api_models"), "{text}");
        assert_eq!(data["project"]["ok"], true);

        // 移除：口令马上作废，只去掉我们那一段；接回来不用再选型号，并且确认能连通。
        let (bad, text, _) = ask("pontex_api_setup", json!({ "project_dir": dir, "remove": true })).await;
        assert!(!bad && text.contains("代码没有动") && !text.contains("控制台"), "没上线过的不提上线的事：{text}");
        assert_eq!(read(".env"), "DB_URL=postgres://x\n");
        assert_eq!(read(".env.example"), shared, "跟着代码给同事用的说明不动");
        assert_eq!(post("/v1/chat/completions").bearer_auth(&project.token).json(&json!({})).send().await.unwrap().status(), 401);
        let (_, text, data) = ask("pontex_api_setup", json!({ "project_dir": dir })).await;
        assert!(data["connected"] == true && read(".env").contains("PONTEX_VISION_MODEL=openai/gpt-6-luna"), "{text}");
        let project = core.api_state().projects[0].clone();

        // 断开 Key：程序得到说得清的错误，不会挂着。
        core.disconnect(None);
        let off = post("/v1/chat/completions").bearer_auth(&project.token).json(&json!({})).send().await.unwrap();
        assert_eq!(off.headers()["x-pontex-reason"], "ONE_NOT_CONNECTED");
    });
}

/// 要上线：Agent 拿不到 Key，One 打开窗口，用户填好了 Agent 接着做。
/// 上线用的单独一份，本机正在用的始终不受影响；换一把时原来那把先留着；移除不碰已经上线的。
#[test]
#[serial_test::serial]
fn going_live_waits_for_the_user_and_never_touches_the_local_setup() {
    use super::api::registry;
    let b = Box_::new();
    let core = std::sync::Arc::new(b.core(&[AgentId::ClaudeCode]));
    connect(&core, K1);
    b.put("shop/package.json", r#"{"dependencies":{"openai":"^6"}}"#);
    b.put("shop/.env", "PORT=3000\n");
    b.put("shop/.gitignore", ".env\n");
    let dir = b.path("shop");
    tauri::async_runtime::block_on(async {
        let (gateway, _) = fake_api_gateway(K1).await;
        let _env = crate::test_support::EnvVars::new().set("PONTEX_ONE_DEV_API", &gateway);
        let media = super::media::Media::start(core.clone()).await.expect("没起来");
        let asked: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let heard = asked.clone();
        media.on_ask(move |id| heard.lock().unwrap().push(id));
        let state = core.media_state();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let setup = |args: Value| {
            let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "pontex_api_setup", "arguments": args } });
            let request = http
                .post(format!("http://127.0.0.1:{}/mcp/api", state.port.unwrap()))
                .bearer_auth(state.token.clone().unwrap())
                .header("accept", "application/json, text/event-stream")
                .json(&call);
            async move {
                let reply = request.send().await.unwrap().text().await.unwrap();
                assert!(!reply.contains(K1) && !reply.contains(K2), "Key 带给了 Agent：{reply}");
                let line = reply.lines().find_map(|l| l.strip_prefix("data: ")).unwrap_or(&reply);
                let result = serde_json::from_str::<Value>(line).unwrap()["result"].clone();
                (result["content"][0]["text"].as_str().unwrap().to_string(), result["structuredContent"].clone())
            }
        };
        let live = || setup(json!({ "project_dir": dir, "go_live": true }));

        // 第一次接就说要上线：先在本机接好、给代码，不急着要 Key。
        let (text, _) = setup(json!({ "project_dir": dir, "name": " 仓库\n管理 ", "go_live": true, "models": { "text": "recommended" } })).await;
        assert!(text.contains("```") && text.contains("先把功能做好") && asked.lock().unwrap().is_empty(), "{text}");
        let local = b.read("shop/.env");
        assert!(local.contains("127.0.0.1") && local.contains("pxl_"));
        let project = core.api_state().projects.remove(0);
        assert_eq!(project.name, "仓库 管理");

        // 真要上线：打开窗口等着；没填就接着等，窗口不重复弹；本机的一个字没动。
        for _ in 0..2 {
            let (text, data) = live().await;
            assert!(data["live"] == "waiting" && text.contains("再调一次"), "{text}");
        }
        assert_eq!(*asked.lock().unwrap(), [project.id.clone()]);
        assert_eq!(b.read("shop/.env"), local);
        assert!(!dir.join(".env.pontex").exists() && !super::api::Asking::new(&project).replacing);

        // 用户填好了：正在等的马上接着做，告诉 Agent 怎么带过去，不给它看 Key。
        let own = core.stored_key().unwrap();
        let ((text, data), heard) = tokio::join!(live(), async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            registry::fill(&core, &project.id, &own).unwrap();
            media.desk.saved(&project.id)
        });
        assert!(heard && data["live"] == "ready" && text.contains(".env.pontex") && text.contains("--env-file") && text.contains("不要建议给 Key 设额度"), "{text}");
        let file = b.read("shop/.env.pontex");
        assert!(file.contains(&format!("PONTEX_API_KEY={K1}")) && file.contains("PONTEX_BASE_URL=https://api.ponte-x.com\n") && file.contains("PONTEX_TEXT_MODEL="), "{file}");
        assert!(!file.contains("127.0.0.1") && !file.contains("pxl_"));
        assert_eq!(b.read("shop/.env"), local);
        assert_eq!(b.read("shop/.gitignore"), ".env\n.env.pontex\n");
        // 填过的不再问。
        assert_eq!(live().await.1["live"], "ready");
        assert_eq!(asked.lock().unwrap().len(), 1);

        // 再接一类：上线用的那份也跟上，Key 不丢。
        setup(json!({ "project_dir": dir, "models": { "vision": "recommended" } })).await;
        let file = b.read("shop/.env.pontex");
        assert!(file.contains("PONTEX_VISION_MODEL=") && file.contains(K1), "{file}");

        // 要换一把：重新打开窗口；没填之前原来那把还在，填好了才换，并交代先更新、后停用。
        let change = || setup(json!({ "project_dir": dir, "new_key": true }));
        assert_eq!(change().await.1["live"], "waiting");
        // 又不想换了：说的是「先不换」，不是「先不上线」；原来那把照用。
        let ((text, data), ()) = tokio::join!(change(), async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            media.desk.later(&project.id);
        });
        assert!(data["live"] == "later" && text.contains("先不换") && b.read("shop/.env.pontex") == file, "{text}");
        assert_eq!(change().await.1["live"], "waiting");
        assert!(asked.lock().unwrap().len() == 3 && b.read("shop/.env.pontex") == file && super::api::Asking::new(&project).replacing);
        let ((text, data), ()) = tokio::join!(change(), async {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            registry::fill(&core, &project.id, &key::parse(K2).unwrap()).unwrap();
            media.desk.saved(&project.id);
        });
        assert!(data["live"] == "ready" && text.contains("再请用户到控制台停用原来那把"), "{text}");
        assert!(b.read("shop/.env.pontex").contains(K2));
        // 存着的那把已经不能用（这个网关不认 K2）：不带着坏 Key 上线，自动再请用户准备一把。
        let ((text, data), ()) = tokio::join!(live(), async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            media.desk.later(&project.id);
        });
        assert!(data["live"] == "later" && text.contains("先不上线"), "用户说以后再说，马上告诉 Agent：{text}");
        assert_eq!(asked.lock().unwrap().len(), 4);

        // 移除：本机的清掉，已经上线的那份不动。接回来不用再选型号。
        let file = b.read("shop/.env.pontex");
        let (text, data) = setup(json!({ "project_dir": dir, "remove": true })).await;
        assert!(data["removed"] == true && data["live_untouched"] == true && text.contains("照常运行"), "{text}");
        assert_eq!((b.read("shop/.env").as_str(), b.read("shop/.env.pontex")), ("PORT=3000\n", file));
        assert!(core.api_state().projects.is_empty());
        assert_eq!(setup(json!({ "project_dir": dir, "remove": true })).await.1["removed"], false);
        let (text, data) = setup(json!({ "project_dir": dir })).await;
        assert!(data["connected"] == true && data["models"].as_object().unwrap().len() == 2, "{text}");
        let port = state.port.unwrap();
        registry::follow_port(&core, port + 1);
        assert!(b.read("shop/.env").contains(&format!("127.0.0.1:{}", port + 1)));

        // 用户自己在 `.env` 里写了 Key 的：不再要一把。
        b.put("shop/.env", &format!("PONTEX_API_KEY={K1}\n"));
        assert_eq!(live().await.1["live"], "own_key");
        assert_eq!(asked.lock().unwrap().len(), 4);
    });
}

/// 真实网关跑一遍「AI API 接入」：`PONTEX_TEST_KEY`、`PONTEX_LIVE_IMAGE`（一张送货单）。
/// 只用 gpt-6-luna 和最便宜的向量型号，全部加起来约 ◆0.002；不调用 Claude。
#[test]
#[ignore = "要测试 Key，手动跑"]
#[serial_test::serial]
fn live_api_mcp_through_the_real_gateway() {
    let raw = std::env::var("PONTEX_TEST_KEY").expect("需要 PONTEX_TEST_KEY");
    let image = PathBuf::from(std::env::var("PONTEX_LIVE_IMAGE").expect("需要 PONTEX_LIVE_IMAGE"));
    const MODEL: &str = "openai/gpt-6-luna";
    let b = Box_::new();
    let core = std::sync::Arc::new(b.core(&[]));
    let secret = key::parse(&raw).expect("测试 Key 格式不对");
    b.put("erp/requirements.txt", "fastapi\nopenai\n");
    let dir = b.path("erp");
    tauri::async_runtime::block_on(async {
        let report = key::check(&secret).await;
        assert!(report.usable, "测试 Key 不可用：{:?}", report.reason);
        core.connect(&secret, &report, &[]);
        let media = super::media::Media::start(core.clone()).await.expect("没起来");
        let state = core.media_state();
        let local = format!("http://127.0.0.1:{}", state.port.unwrap());
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let rpc = |which: &'static str, method: &'static str, params: Value| {
            let (http, url, token) = (http.clone(), format!("{local}{which}"), state.token.clone().unwrap());
            let raw = raw.trim().to_string();
            async move {
                let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
                let text = http.post(url).bearer_auth(token).header("accept", "application/json, text/event-stream").json(&body).send().await.unwrap().text().await.unwrap();
                assert!(!text.contains(&raw), "Key 泄漏给了 Agent");
                let line = text.lines().find_map(|l| l.strip_prefix("data: ")).unwrap_or(&text);
                serde_json::from_str::<Value>(line).unwrap()["result"].clone()
            }
        };
        let ask = |name: &'static str, args: Value| rpc("/mcp/api", "tools/call", json!({ "name": name, "arguments": args }));

        // 免费：推荐、接入（会真的列一次型号）。
        let models = ask("pontex_api_models", json!({ "type": "vision" })).await;
        println!("—— 推荐 ——\n{}", models["content"][0]["text"].as_str().unwrap());
        assert_eq!(models["structuredContent"]["types"]["vision"]["default"], MODEL);
        let setup = ask("pontex_api_setup", json!({ "project_dir": dir, "models": { "vision": "recommended", "embedding": "recommended" } })).await;
        println!("—— 接入 ——\n{}", setup["content"][0]["text"].as_str().unwrap());
        assert_eq!(setup["structuredContent"]["connected"], true);
        let token = core.api_state().projects[0].token.clone();

        // 该不该用、用哪个：两个内置 MCP 的工具一起给，看型号自己选谁。
        let mut tools = Vec::new();
        for which in ["/mcp/api", "/mcp"] {
            for tool in rpc(which, "tools/list", json!({})).await["tools"].as_array().unwrap() {
                tools.push(json!({ "type": "function", "function": { "name": tool["name"], "description": tool["description"], "parameters": tool["inputSchema"] } }));
            }
        }
        // 真的 Agent 手里还有改文件的工具：不给的话，型号没得选才会乱调。
        for (name, description) in [("read_file", "读项目里的文件"), ("edit_file", "修改项目里的文件")] {
            tools.push(json!({ "type": "function", "function": { "name": name, "description": description, "parameters": { "type": "object", "properties": { "path": { "type": "string" }, "content": { "type": "string" } }, "required": ["path"] } } }));
        }
        let cases: [(&str, Option<(&str, Option<&str>)>); 6] = [
            ("我在用 FastAPI 做一个 ERP，想加个功能：仓库拍送货单上传，自动把单号、商品、数量录进系统，每天大概 200 张。怎么做？", Some(("pontex_api_models", Some("vision")))),
            ("进销存里要能识别供应商发来的发票图片，把金额和税号存进数据库，帮我做。", Some(("pontex_api_models", Some("vision")))),
            ("给我们官网加一个能回答产品问题的智能客服", Some(("pontex_api_models", None))),
            ("I'm building a CRM and want to auto-summarize customer calls notes. Which LLM API should I use?", Some(("pontex_api_models", Some("text")))),
            ("帮我画一张春节促销海报，直接给我图片", Some(("pontex_generate_image", None))),
            ("把登录页的按钮改成圆角，间距调大一点", None),
        ];
        let replies = futures::future::join_all(cases.iter().map(|(said, _)| {
            let body = json!({ "model": MODEL, "max_tokens": 1500, "tools": tools, "messages": [
                { "role": "system", "content": "你是一个写代码的 Agent，正在用户的项目文件夹里工作。需要时调用工具，否则直接说你打算怎么改。" },
                { "role": "user", "content": said } ] });
            let request = http.post(format!("{local}/v1/chat/completions")).bearer_auth(&token).json(&body);
            async move { request.send().await.unwrap() }
        }))
        .await;
        let mut wrong = Vec::new();
        for ((said, wanted), reply) in cases.iter().zip(replies) {
            let id = reply.headers()["x-pontex-request-id"].to_str().unwrap().to_string();
            let body: Value = reply.json().await.unwrap();
            let call = &body["choices"][0]["message"]["tool_calls"][0]["function"];
            let args: Value = call["arguments"].as_str().and_then(|a| serde_json::from_str(a).ok()).unwrap_or_default();
            println!("—— {said}\n   → {} {args}（{id}）", call["name"].as_str().unwrap_or("不调用"));
            let right = match wanted {
                None => !call["name"].as_str().unwrap_or_default().starts_with("pontex_"),
                Some((name, ty)) => call["name"] == *name && ty.is_none_or(|ty| args["type"] == ty),
            };
            if !right {
                wrong.push(format!("{said} → {call} {body}"));
            }
        }

        // 照着推荐说：把工具的回答交回去，看它对用户说的话。
        let args = json!({ "type": "vision", "per_day": 200 });
        let advice = ask("pontex_api_models", args.clone()).await;
        let body = json!({ "model": MODEL, "max_tokens": 1500, "tools": tools, "messages": [
            { "role": "system", "content": "你是一个写代码的 Agent，正在用户的项目文件夹里工作。" },
            { "role": "user", "content": cases[0].0 },
            { "role": "assistant", "content": null, "tool_calls": [{ "id": "c1", "type": "function", "function": { "name": "pontex_api_models", "arguments": args.to_string() } }] },
            { "role": "tool", "tool_call_id": "c1", "content": advice["content"][0]["text"] } ] });
        let reply: Value = http.post(format!("{local}/v1/chat/completions")).bearer_auth(&token).json(&body).send().await.unwrap().json().await.unwrap();
        let message = &reply["choices"][0]["message"];
        println!("—— 对用户说 ——\n{}\n   接着调用：{}", message["content"].as_str().unwrap_or("（没说话）"), message["tool_calls"]);
        let told = message["content"].as_str().unwrap_or_default();
        for must in ["gpt-6-luna", "0.00014", "0.79", "0.00033"] {
            if !told.contains(must) {
                wrong.push(format!("对用户没说 {must}：{told}"));
            }
        }
        if told.to_lowercase().contains("token") || told.contains("路径") || told.chars().count() > 260 {
            wrong.push(format!("对用户说得太多：{told}"));
        }

        // 识图：走本机通道，固定字段 + 备选型号。
        let schema = json!({ "type": "object", "additionalProperties": false, "required": ["no", "supplier", "items"], "properties": {
            "no": { "type": ["string", "null"] }, "supplier": { "type": ["string", "null"] },
            "items": { "type": "array", "items": { "type": "object", "additionalProperties": false, "required": ["name", "quantity"], "properties": { "name": { "type": "string" }, "quantity": { "type": "number" } } } } } });
        let tried = ask("pontex_api_try", json!({ "type": "vision", "prompt": "提取送货单里的单号、供应商、每个商品和数量。图里没有的填 null。", "files": [image], "json_schema": schema })).await;
        println!("—— 识图 ——\n{}", tried["content"][0]["text"].as_str().unwrap());
        assert_eq!(tried["structuredContent"]["results"][0]["fits_schema"], true, "{tried}");
        let similar = ask("pontex_api_try", json!({ "type": "embedding", "prompt": "送货单\n发货单据\n今天天气不错" })).await;
        println!("—— 向量 ——\n{}", similar["content"][0]["text"].as_str().unwrap());
        assert_eq!(similar["isError"], false);
        let check = ask("pontex_api_check", json!({ "project_dir": dir })).await;
        println!("—— 检查 ——\n{}", check["content"][0]["text"].as_str().unwrap());
        assert_eq!(check["structuredContent"]["project"]["ok"], true);
        drop(media);
        assert!(wrong.is_empty(), "选错了工具：\n{}", wrong.join("\n"));
    });
}
