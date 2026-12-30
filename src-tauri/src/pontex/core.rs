//! 连接、切换、换 Key、断开。每个 Agent 独立一步、独立结果。
//!
//! 写之前的固定顺序：读现场 → 该留底就留底 → **先把留底记录落盘** → 才调上游引擎写文件。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::agents::{self, AgentId, Install};
use super::baseline;
use super::detect::{self, Entry};
use super::consts::{NATIVE_ID, PREVIOUS_ID, PROVIDER_ID};
use super::key::{KeyReport, Secret};
use super::live::{self, Route};
use super::models;
use super::overrides::{self, Override};
use super::status::{self, Status};
use super::store::{AgentState, MediaState, Prefs, Store, Target, Verify};
use super::templates;
use super::tune;
use super::upstream::{self, Engine};

pub struct Core {
    engine: Engine,
    store: Mutex<Store>,
    installs: RwLock<HashMap<AgentId, Install>>,
    overrides: RwLock<HashMap<AgentId, Vec<Override>>>,
    updates: Mutex<BTreeMap<AgentId, String>>,
    /// 上次的检测结果和指纹（存在本机，打开就能显示）。
    seen: Mutex<detect::Cache>,
    /// 正在真的检测的：同一个 Agent 同一时间只跑一次。
    probing: Mutex<BTreeSet<AgentId>>,
    /// 连接、切换、断开一次只做一个。
    pub op: tokio::sync::Mutex<()>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    pub agent: AgentId,
    pub result: &'static str,
    pub error: Option<String>,
    /// Codex：切换后另一组会话会变成只读，值是受影响的会话数。
    pub locked_sessions: Option<usize>,
}

impl Outcome {
    fn new(agent: AgentId, result: &'static str) -> Self {
        Self { agent, result, error: None, locked_sessions: None }
    }
    fn failed(agent: AgentId, error: String) -> Self {
        Self { error: Some(error), ..Self::new(agent, "failed") }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentView {
    pub id: AgentId,
    pub label: &'static str,
    pub install: Install,
    pub route: Route,
    pub current: Option<Target>,
    pub switchable: bool,
    /// 用户原来的别家网关；有就多一格「原配置」。
    pub previous: Option<String>,
    pub status: Status,
    pub model: Option<String>,
    pub options: Vec<String>,
    pub overrides: Vec<Override>,
    pub verify: Option<Verify>,
    pub connected: bool,
    /// 没装、而且我们能装。
    pub installable: bool,
    /// 自己动手时用的镜像安装命令。
    pub mirror: Option<String>,
    /// 由我们装着的版本。
    pub managed: Option<String>,
    /// 我们装的、有新版。
    pub update: Option<String>,
    /// Codex 桌面版：装着的版本。
    pub app: Option<String>,
    /// Codex 桌面版：这台电脑能装、还没装。
    pub app_installable: bool,
    /// 常用程度：最近从 One 打开的次数，越近越算数（14 天折一半）。界面拿它排序。
    pub usage: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub version: String,
    pub engine: &'static str,
    pub connected: bool,
    pub key_hint: Option<String>,
    pub agents: Vec<AgentView>,
    pub prefs: Prefs,
    pub cc_switch_present: bool,
    pub data_dir: String,
    /// PonteX One 自己的更新。
    pub update: super::update::Status,
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Choice {
    pub agent: AgentId,
    pub apply: bool,
}

impl Core {
    pub fn new(engine: Engine) -> Self {
        // 先摆上上次的结果：界面一打开就是它，后台再核对。
        let seen = detect::load();
        let installs = seen.agents.iter().map(|(id, e)| (*id, e.install.clone())).collect();
        let overrides = seen.agents.iter().map(|(id, e)| (*id, e.overrides.clone())).collect();
        Self {
            engine,
            store: Mutex::new(Store::load()),
            installs: RwLock::new(installs),
            overrides: RwLock::new(overrides),
            updates: Mutex::default(),
            seen: Mutex::new(seen),
            probing: Mutex::default(),
            op: tokio::sync::Mutex::new(()),
        }
    }

    fn locked(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn store(&self) -> Store {
        self.locked().clone()
    }

    fn edit(&self, change: impl FnOnce(&mut Store)) -> Result<(), String> {
        let mut store = self.locked();
        let mut next = store.clone();
        change(&mut next);
        next.save()?;
        *store = next;
        Ok(())
    }

    /// 上游引擎：AI 工具箱的 MCP 走它。写之前先拿 `op` 锁（和切换写同一批文件）。
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// 这次启动：返回上次有没有跑稳，并记成「还没跑稳」。
    pub fn begin_run(&self) -> bool {
        let last = self.locked().ran_ok;
        let _ = self.edit(|store| store.ran_ok = false);
        last
    }

    /// 一分钟后还在跑，就记成「跑稳了」。
    pub fn ran_ok_after_a_minute(self: &Arc<Self>) {
        let core = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            let _ = core.edit(|store| store.ran_ok = true);
        });
    }

    /// 这台电脑的随机编号（第一次用时生成）。
    pub fn install_id(&self) -> String {
        if let Some(id) = self.locked().install_id.clone() {
            return id;
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let fresh = id.clone();
        let _ = self.edit(move |store| {
            store.install_id.get_or_insert(fresh);
        });
        self.locked().install_id.clone().unwrap_or(id)
    }

    pub fn prefs(&self) -> Prefs {
        self.locked().prefs.clone()
    }

    /// 连着 Key（至少有一个 Agent 接入过、没有全部断开）。
    pub fn connected(&self) -> bool {
        self.locked().key_hint.is_some()
    }

    pub fn media_state(&self) -> MediaState {
        self.locked().media.clone()
    }

    /// 用户让这个 Agent 接入了 PonteX：主模型正走 PonteX（WorkBuddy 是添加了 PonteX 模型），
    /// 或者接入时勾了它、它还没装好或还在等模型开通。PonteX 内置工具只替这些 Agent 打开。
    pub fn joined(&self, id: AgentId) -> bool {
        let state = self.store().agent(id);
        state.wants || state.no_model || live::read(id).is_pontex()
    }

    pub fn edit_media(&self, change: impl FnOnce(&mut MediaState)) -> Result<(), String> {
        self.edit(|store| change(&mut store.media))
    }

    pub fn api_state(&self) -> super::store::ApiState {
        self.locked().api.clone()
    }

    pub fn edit_api<T>(&self, change: impl FnOnce(&mut super::store::ApiState) -> T) -> Result<T, String> {
        let mut out = None;
        self.edit(|store| out = Some(change(&mut store.api)))?;
        out.ok_or_else(|| "STATE".into())
    }

    pub fn codex_zh_state(&self) -> super::store::CodexZhState {
        self.locked().codex_zh.clone()
    }

    pub fn edit_codex_zh(&self, change: impl FnOnce(&mut super::store::CodexZhState)) -> Result<(), String> {
        self.edit(|store| change(&mut store.codex_zh))
    }

    /// 改 Codex 的 `config.toml` 里不归我们管的一项（界面语言）。这个文件要是接入后没人动过，改完照样算没人动过：
    /// 断开时仍按字节还原，也不会被当成用户改过的现场重新留底。返回有没有写。调用前先拿 `op` 锁。
    pub fn touch_codex_config(&self, write: impl FnOnce() -> Result<bool, String>) -> Result<bool, String> {
        let path = upstream::codex_config();
        let key = path.display().to_string();
        let untouched = self.store().agent(AgentId::Codex).applied.get(&key).is_some_and(|recorded| *recorded == live::digest(&path));
        let wrote = write()?;
        if wrote && untouched {
            let digest = live::digest(&path);
            self.edit(|store| {
                store.agent_mut(AgentId::Codex).applied.insert(key, digest);
            })?;
        }
        Ok(wrote)
    }

    /// 已经在后台安静地装过的版本。
    pub fn quiet_update(&self) -> Option<String> {
        self.locked().quiet_update.clone()
    }

    pub fn set_quiet_update(&self, version: Option<String>) -> Result<(), String> {
        self.edit(|store| store.quiet_update = version)
    }

    pub fn set_prefs(&self, prefs: Prefs) -> Result<(), String> {
        self.edit(|store| store.prefs = prefs)
    }

    // ---------- 检测 ----------

    pub fn update(&self, id: AgentId) -> Option<String> {
        self.updates.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned()
    }

    pub fn set_update(&self, id: AgentId, version: Option<String>) {
        let mut updates = self.updates.lock().unwrap_or_else(|e| e.into_inner());
        match version {
            Some(version) => updates.insert(id, version),
            None => updates.remove(&id),
        };
    }

    /// 第一次打开时为真，只真一次。
    pub fn first_autostart(&self) -> bool {
        !self.locked().autostart_set && self.edit(|store| store.autostart_set = true).is_ok()
    }

    fn seen(&self) -> MutexGuard<'_, detect::Cache> {
        self.seen.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 登录 shell 的 PATH：存过就用存过的（打开就能算指纹）；从来没有就现读一次。只在后台线程调用。
    pub fn shell_path(&self) -> Option<String> {
        if let Some(path) = self.seen().shell_path.clone() {
            return Some(path);
        }
        let found = upstream::login_path()?;
        let mut seen = self.seen();
        seen.shell_path = Some(found.clone());
        detect::save(&seen);
        Some(found)
    }

    /// 这次打开读到的登录 shell PATH 和存着的不一样（用户改了 .zshrc、装了 nvm）：存下新的，返回 true。
    /// 每个进程只读一次登录 shell（和 MCP 检查共用），只在后台线程调用。
    pub fn refresh_shell_path(&self) -> bool {
        let Some(found) = upstream::login_path() else { return false };
        let mut seen = self.seen();
        let before = seen.shell_path.replace(found.clone());
        if before.as_deref() == Some(found.as_str()) {
            return false;
        }
        detect::save(&seen);
        before.is_some()
    }

    /// 检测全部 Agent，每个一条线程、各自完成，结果一变就调 `changed`（刷新界面）。
    /// 指纹没变的沿用上次的结果，不启动任何进程；`force` 里的不看指纹。
    /// 最多等 `wait`：卡住的那个留在后台继续，结果出来照样会调 `changed`。
    pub fn detect_each(
        self: &Arc<Self>,
        force: &[AgentId],
        wait: Duration,
        changed: Arc<dyn Fn() + Send + Sync>,
    ) {
        let started = Instant::now();
        let (done, finished) = std::sync::mpsc::channel();
        for id in AgentId::ALL {
            let (core, changed, done, force) = (self.clone(), changed.clone(), done.clone(), force.contains(&id));
            std::thread::spawn(move || {
                if core.detect_one(id, force) {
                    changed();
                }
                let _ = done.send(id);
            });
        }
        drop(done);
        let deadline = started + wait;
        let mut left: BTreeSet<AgentId> = AgentId::ALL.into_iter().collect();
        while !left.is_empty() {
            match finished.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(id) => {
                    left.remove(&id);
                }
                Err(_) => break,
            }
        }
        if !left.is_empty() {
            let names: Vec<&str> = left.iter().map(|id| id.key()).collect();
            log::warn!("[PONTEX] 检测 {} 超过 {} 秒，先不等它，结果出来再刷新", names.join("、"), wait.as_secs());
        }
        log::info!("[PONTEX] 检测一轮：{} ms", started.elapsed().as_millis());
    }

    /// 一个 Agent。返回界面要不要刷新。会启动子进程，只在后台线程调用。
    fn detect_one(&self, id: AgentId, force: bool) -> bool {
        let started = Instant::now();
        let found = overrides::scan(id);
        let mut changed = self.set_overrides(id, found.clone());
        // WorkBuddy 只看文件和注册表，本来就快，不需要指纹。
        let cheap = id == AgentId::Workbuddy;
        let stamp = if cheap { String::new() } else { detect::stamp(id, self.shell_path().as_deref()) };
        let kept = self.seen().agents.get(&id).cloned();
        if let Some(kept) = kept.as_ref().filter(|k| !force && !cheap && k.still(&stamp, detect::now())) {
            if kept.overrides != found {
                self.remember(id, Entry { overrides: found, ..kept.clone() });
            }
            return changed;
        }
        if !self.probing.lock().unwrap_or_else(|e| e.into_inner()).insert(id) {
            return changed;
        }
        let install = agents::detect(id);
        self.probing.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        changed |= self.set_install(id, install.clone());
        let at = if cheap { 0 } else { detect::now() };
        self.remember(id, Entry { install: install.clone(), overrides: found, stamp, at });
        if !cheap {
            log::info!("[PONTEX] 检测 {}：{install:?}，{} ms", id.key(), started.elapsed().as_millis());
        }
        changed
    }

    /// 记下这次的结果；和存着的一样就不写盘。
    fn remember(&self, id: AgentId, entry: Entry) {
        let mut seen = self.seen();
        if seen.agents.get(&id) == Some(&entry) {
            return;
        }
        seen.agents.insert(id, entry);
        detect::save(&seen);
    }

    fn set_overrides(&self, id: AgentId, list: Vec<Override>) -> bool {
        let mut all = self.overrides.write().unwrap_or_else(|e| e.into_inner());
        all.insert(id, list.clone()).as_ref() != Some(&list)
    }

    pub fn set_install(&self, id: AgentId, install: Install) -> bool {
        let mut installs = self.installs.write().unwrap_or_else(|e| e.into_inner());
        installs.insert(id, install.clone()).as_ref() != Some(&install)
    }

    pub fn install(&self, id: AgentId) -> Install {
        self.installs
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned()
            .unwrap_or(Install::Checking)
    }

    // ---------- 读 ----------

    pub fn snapshot(&self) -> Snapshot {
        let store = self.store();
        let connected = store.key_hint.is_some();
        let views = AgentId::ALL
            .into_iter()
            .map(|id| self.view(id, &store))
            .collect();
        Snapshot {
            version: String::new(),
            engine: upstream::VERSION,
            connected,
            key_hint: store.key_hint.clone(),
            agents: views,
            prefs: store.prefs,
            cc_switch_present: upstream::home()
                .join(".cc-switch/cc-switch.db")
                .exists(),
            data_dir: upstream::device_dir().display().to_string(),
            update: super::update::status(),
        }
    }

    fn view(&self, id: AgentId, store: &Store) -> AgentView {
        let state = store.agent(id);
        let install = self.install(id);
        let app = (id == AgentId::Codex).then(super::agents::app_version).flatten();
        let route = live::read(id);
        let found = self
            .overrides
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned()
            .unwrap_or_default();
        let mut status = status::derive(&status::Facts {
            id,
            install: &install,
            route: &route,
            state: &state,
            overrides: &found,
            key_hint: store.key_hint.as_deref(),
        });
        // Gemini 模型这把 Key 有，只是没有 Gemini CLI 能用的渠道：说清楚去哪里开，别说成「没开通模型」。
        if status.code == status::Code::NoModel && id == AgentId::GeminiCli && gemini_channel_missing(store) {
            status.detail = Some(GEMINI_CHANNEL.into());
        }
        let previous = match (&state.previous, &route) {
            (_, Route::Other { name }) => Some(name.clone()),
            (Some(kept), _) => match &kept.route {
                Route::Other { name } => Some(name.clone()),
                _ => None,
            },
            _ => None,
        };
        let model = match &route {
            Route::Pontex { model, .. } => model.clone(),
            _ => state.model.clone(),
        };
        let options = models::usable(id, &store.models, store.gemini.as_deref())
            .into_iter()
            .map(|m| m.id.clone())
            .collect();
        AgentView {
            id,
            label: id.label(),
            current: status::current(&route),
            switchable: id.switchable(),
            previous,
            status,
            model,
            options,
            overrides: found,
            verify: state.verify,
            connected: self.engine.row_exists(id, PROVIDER_ID),
            installable: install == Install::Missing && super::installer::supported(id),
            mirror: super::installer::spec::spec(id).map(|s| s.mirror_command()),
            managed: super::installer::layout::Layout::new(upstream::device_dir()).managed(id),
            update: self.update(id),
            app: app.clone(),
            app_installable: app.is_none() && id == AgentId::Codex && super::installer::app_supported(),
            usage: usage(store.opens.get(&id).map(Vec::as_slice).unwrap_or_default(), chrono::Utc::now().timestamp()),
            install,
            route,
        }
    }

    /// 已连接的 Key，从 PonteX 行里取。
    pub fn stored_key(&self) -> Option<Secret> {
        AgentId::ALL.into_iter().find_map(|id| {
            let s = self.engine.row_settings(id, PROVIDER_ID)?;
            let text = |pointer: &str| s.pointer(pointer).and_then(Value::as_str).map(str::to_string);
            let key = match id {
                AgentId::ClaudeCode => text("/env/ANTHROPIC_AUTH_TOKEN"),
                AgentId::Codex => text("/auth/OPENAI_API_KEY"),
                AgentId::GeminiCli => text("/env/GEMINI_API_KEY"),
                AgentId::GrokBuild => text("/config").and_then(|config| {
                    let doc: toml_edit::DocumentMut = config.parse().ok()?;
                    let profiles = doc.get("model")?.as_table_like()?;
                    let key = profiles.iter().next()?.1.get("api_key")?.as_str()?;
                    Some(key.to_string())
                }),
                AgentId::Workbuddy => text("/apiKey"),
            }?;
            super::key::parse(&key).ok()
        })
    }

    // ---------- 写 ----------

    /// 写之前留底。现场是我们自己上次写下的就不用再留。
    fn keep_user_state(&self, id: AgentId) -> Result<(), String> {
        let route = live::read(id);
        if let Route::Unreadable { file } = route {
            return Err(format!("UNREADABLE:{file}"));
        }
        let Some(slot) = baseline::slot_of(&route) else {
            return Ok(());
        };
        let state = self.store().agent(id);
        let kept = match slot {
            Target::Previous => &state.previous,
            _ => &state.native,
        };
        if kept.is_some() && self.unchanged_files(id, &state).len() == live::managed_files(id).len() {
            return Ok(());
        }
        let taken = baseline::capture(&self.engine, id, slot, route)?;
        self.edit(|store| {
            let agent = store.agent_mut(id);
            agent.origin.get_or_insert(slot);
            match slot {
                Target::Previous => agent.previous = Some(taken),
                _ => agent.native = Some(taken),
            }
        })
    }

    /// 我们写完之后没人动过的文件。
    fn unchanged_files(&self, id: AgentId, state: &AgentState) -> Vec<PathBuf> {
        live::managed_files(id)
            .into_iter()
            .filter(|path| {
                state
                    .applied
                    .get(&path.display().to_string())
                    .is_some_and(|recorded| *recorded == live::digest(path))
            })
            .collect()
    }

    fn record(&self, id: AgentId, target: Option<Target>) -> Result<(), String> {
        let applied: BTreeMap<String, Option<String>> = live::managed_files(id)
            .into_iter()
            .map(|path| (path.display().to_string(), live::digest(&path)))
            .collect();
        self.edit(|store| {
            let agent = store.agent_mut(id);
            agent.applied = applied;
            agent.target = target;
            agent.error = None;
            agent.wants = false;
        })
    }

    /// 建或更新 PonteX 行，不碰任何 Agent 的文件。
    fn stage(&self, id: AgentId, key: &Secret, resolved: &models::Resolved) -> Result<(), String> {
        let store = self.store();
        let mut row = templates::build(id, key, resolved, &store.models);
        if id == AgentId::Workbuddy {
            drop_taken_models(&mut row.settings)?;
        }
        self.engine.put_row(id, row)
    }

    /// 单独还原过的 Agent 没有 PonteX 行了，用已连接的 Key 重新备一份。
    fn restage(&self, id: AgentId) -> Result<(), String> {
        let key = self.stored_key().ok_or("NOT_CONNECTED")?;
        let store = self.store();
        let list = (!store.models.is_empty()).then_some(store.models.as_slice());
        let chosen = store.agent(id).model;
        let resolved = models::resolve(id, list, store.gemini.as_deref(), chosen.as_deref())
            .ok_or("NO_MODELS")?;
        self.stage(id, &key, &resolved)
    }

    fn write_pontex(&self, id: AgentId) -> Result<Option<usize>, String> {
        if !self.install(id).usable() {
            return Err("NOT_INSTALLED".into());
        }
        // 行里备着的只是清单上的候选模型，这把 Key 用不了：开通之前不切过去。
        if self.store().agent(id).no_model {
            return Err("NO_MODEL".into());
        }
        if !self.engine.row_exists(id, PROVIDER_ID) {
            self.restage(id)?;
        }
        self.keep_user_state(id)?;
        let locked = self.engine.switch(id, PROVIDER_ID)?;
        if !live::read(id).is_pontex() {
            return Err("NOT_EFFECTIVE".into());
        }
        // 在记下文件哈希之前写：哈希里要包含这几项，否则下次会当成用户改过。
        self.tune(id);
        self.record(id, Some(Target::Pontex))?;
        Ok(locked)
    }

    /// 回到用户自己的配置。`purge` 见 [`baseline::restore_key_fields`]。
    fn write_user(&self, id: AgentId, target: Target, purge: bool) -> Result<Option<usize>, String> {
        let official = upstream::official_row(id).ok_or("NOT_SWITCHABLE")?;
        self.keep_user_state(id)?;
        let state = self.store().agent(id);
        let (kept, row) = match target {
            Target::Previous => (state.previous, PREVIOUS_ID),
            _ => (state.native, NATIVE_ID),
        };
        if target == Target::Previous && kept.is_none() {
            return Err("NO_PREVIOUS".into());
        }
        let row = match &kept {
            Some(kept) if kept.has_row => row,
            _ => official,
        };
        let locked = self.engine.switch(id, row)?;
        if let Some(kept) = &kept {
            baseline::restore_key_fields(&self.engine, id, kept, purge)?;
        }
        // 放在引擎之后：文件没人动过时引擎按字节还原，这几项随原文件一起没了；还原不了的再逐项撤。
        self.untune(id);
        if live::read(id).is_pontex() {
            return Err("NOT_EFFECTIVE".into());
        }
        self.record(id, Some(target))?;
        Ok(locked)
    }

    /// 从 One 打开了一次这个 Agent（终端里启动、打开桌面版）。只留最近的 30 次。
    pub fn note_open(&self, id: AgentId) {
        let now = chrono::Utc::now().timestamp();
        if let Err(error) = self.edit(|store| {
            let list = store.opens.entry(id).or_default();
            list.push(now);
            let extra = list.len().saturating_sub(KEEP_OPENS);
            list.drain(..extra);
        }) {
            log::warn!("[PONTEX] 记不下打开次数: {error}");
        }
    }

    /// 走 PonteX 时另写的几项（见 `tune`）。写不进去不挡切换：Agent 照样能用，只是少了这些照顾。
    fn tune(&self, id: AgentId) {
        if !matches!(id, AgentId::GeminiCli | AgentId::GrokBuild) {
            return;
        }
        let Route::Pontex { model: Some(main), .. } = live::read(id) else {
            return;
        };
        let store = self.store();
        let ctx = tune::Ctx {
            main: &main,
            native: store.gemini.as_deref(),
            managed: super::installer::layout::Layout::new(upstream::device_dir()).managed(id).is_some(),
        };
        let before = store.agent(id).tuned;
        match tune::apply(id, &ctx, before.as_ref()) {
            Ok(kept) => {
                if let Err(error) = self.edit(|store| store.agent_mut(id).tuned = kept) {
                    log::warn!("[PONTEX] 记不下 {} 另写的设置: {error}", id.key());
                }
            }
            Err(error) => log::warn!("[PONTEX] {} 另写的设置没写进去: {error}", id.key()),
        }
    }

    /// 撤掉 One 另写的、用户没改过的几项。撤不掉（比如文件被改坏）也照常切走。
    fn untune(&self, id: AgentId) {
        let Some(before) = self.store().agent(id).tuned else {
            return;
        };
        match tune::remove(id, &before) {
            Ok(()) => {
                if let Err(error) = self.edit(|store| store.agent_mut(id).tuned = None) {
                    log::warn!("[PONTEX] 记不下 {} 已撤的设置: {error}", id.key());
                }
            }
            Err(error) => log::warn!("[PONTEX] 撤 {} 另写的设置失败: {error}", id.key()),
        }
    }

    fn finish(&self, id: AgentId, result: &'static str, done: Result<Option<usize>, String>) -> Outcome {
        match done {
            Ok(locked_sessions) => Outcome { locked_sessions, ..Outcome::new(id, result) },
            Err(error) => {
                log::warn!("[PONTEX] {} {result} 失败: {error}", id.key());
                let _ = self.edit(|store| store.agent_mut(id).error = Some(error.clone()));
                Outcome::failed(id, error)
            }
        }
    }

    /// 首次连接或换 Key。调用方已经验证过 Key。
    ///
    /// - `choices` 里勾选的：写成 PonteX；
    /// - 没勾选、但现在就走 PonteX 的：换成新 Key；
    /// - 其余：只把配置备好，不碰文件。
    pub fn connect(&self, key: &Secret, report: &KeyReport, choices: &[Choice]) -> Vec<Outcome> {
        if report.listed {
            let saved = self.edit(|store| {
                store.models = report.models.clone();
                store.gemini = report.gemini.clone();
            });
            if let Err(error) = saved {
                return AgentId::ALL.map(|id| Outcome::failed(id, error.clone())).to_vec();
            }
        }
        let list = report.list();
        let mut outcomes = Vec::new();
        for id in AgentId::ALL {
            let wanted = choices.iter().any(|c| c.agent == id && c.apply);
            let state = self.store().agent(id);
            let Some(resolved) =
                models::resolve(id, list, report.gemini.as_deref(), state.model.as_deref())
            else {
                outcomes.push(self.wait_for_model(id, key, wanted));
                continue;
            };
            if state.no_model {
                let _ = self.edit(|store| store.agent_mut(id).no_model = false);
            }
            if let Err(error) = self.stage(id, key, &resolved) {
                outcomes.push(self.finish(id, "stage", Err(error)));
                continue;
            }
            let usable = self.install(id).usable();
            let in_use = live::read(id).is_pontex();
            outcomes.push(if usable && (wanted || in_use) {
                self.finish(id, "applied", self.write_pontex(id))
            } else {
                let _ = self.edit(|store| {
                    let agent = store.agent_mut(id);
                    // 换 Key 时不带勾选：原来在等的继续等。
                    agent.wants = !usable && (wanted || agent.wants);
                    agent.error = None;
                });
                Outcome::new(id, if usable { "staged" } else { "waiting" })
            });
        }
        let kept = outcomes.iter().any(|o| matches!(o.result, "applied" | "staged" | "waiting" | "no-model"));
        if kept && self.stored_key().is_some() {
            let hint = key.hint();
            let _ = self.edit(|store| {
                store.key_hint = Some(hint);
                store.connected_at = Some(chrono::Utc::now().timestamp());
            });
        }
        outcomes
    }

    /// 这把 Key 现在没有它能用的模型：照常接入，开通后自动接上。Key 先备在行里（清单上有候选的
    /// Agent 才备得了），所以哪怕个个都没模型，Key 也留得住；正在走 PonteX 的先不动。
    fn wait_for_model(&self, id: AgentId, key: &Secret, wanted: bool) -> Outcome {
        let state = self.store().agent(id);
        if let Some(fallback) = models::resolve(id, None, None, state.model.as_deref()) {
            if let Err(error) = self.stage(id, key, &fallback) {
                return self.finish(id, "stage", Err(error));
            }
        }
        let in_use = live::read(id).is_pontex();
        let _ = self.edit(|store| {
            let agent = store.agent_mut(id);
            agent.no_model = wanted || in_use || agent.no_model;
            agent.wants = false;
            agent.error = None;
        });
        Outcome::new(id, "no-model")
    }

    /// 有 Agent 在等模型开通。
    pub fn waiting_for_models(&self) -> bool {
        self.locked().agents.values().any(|agent| agent.no_model)
    }

    /// 这把 Key 现在有模型了：等着的把配置备好，变成「可以切到 PonteX」。只提示，不替用户切。
    /// `report` 是用已连接的 Key 查的。返回备好了的 Agent。
    pub fn models_arrived(&self, report: &KeyReport) -> Vec<AgentId> {
        let (Some(key), Some(list)) = (self.stored_key(), report.list().filter(|_| report.listed)) else {
            return Vec::new();
        };
        let saved = self.edit(|store| {
            store.models = report.models.clone();
            store.gemini = report.gemini.clone();
        });
        if saved.is_err() {
            return Vec::new();
        }
        let mut ready = Vec::new();
        for id in AgentId::ALL.into_iter().filter(|id| self.store().agent(*id).no_model) {
            let chosen = self.store().agent(id).model;
            let Some(resolved) = models::resolve(id, Some(list), report.gemini.as_deref(), chosen.as_deref()) else {
                continue;
            };
            if let Err(error) = self.stage(id, &key, &resolved) {
                log::warn!("[PONTEX] 模型开通了，但备不好 {} 的配置: {error}", id.key());
                continue;
            }
            let _ = self.edit(|store| {
                let agent = store.agent_mut(id);
                agent.no_model = false;
                agent.wants = true;
                agent.error = None;
            });
            ready.push(id);
        }
        ready
    }

    /// 候选清单（`manifest.json` 的 `revision`）比上次备配置时新的 Agent。
    fn outdated(&self) -> Vec<AgentId> {
        let store = self.store();
        AgentId::ALL
            .into_iter()
            .filter(|id| models::manifest(*id).revision > store.revisions.get(id).copied().unwrap_or(1))
            .collect()
    }

    /// 升级后有 Agent 的候选清单换了，要按新清单重备一次配置。
    pub fn models_outdated(&self) -> bool {
        !self.outdated().is_empty()
    }

    /// 升级后候选清单换了：已接入的 Agent 按新清单重备配置，正在走 PonteX 的顺便写进文件。
    /// 例如 WorkBuddy 第 2 版只放 GPT 各价位：One 以前加的 Claude、Gemini 跟着撤掉，用户自己加的
    /// 模型不动；用户在 WorkBuddy 里删掉了 PonteX 模型的，也不替他加回去。
    ///
    /// `report` 是刚用已连接的 Key 查的，查到了就用它挑最新的型号，没查到用上次存下的列表。
    /// 没接入的直接记成新版（以后接入就按新清单备）；失败的不记，下次检测再来。返回改了的 Agent。
    pub fn refresh_models(&self, report: Option<&KeyReport>) -> Vec<AgentId> {
        let pending = self.outdated();
        if pending.is_empty() {
            return Vec::new();
        }
        if let Some(report) = report.filter(|r| r.listed) {
            let _ = self.edit(|store| {
                store.models = report.models.clone();
                store.gemini = report.gemini.clone();
            });
        }
        let key = self.stored_key();
        let mut changed = Vec::new();
        for id in pending {
            let done = match &key {
                Some(key) if self.engine.row_exists(id, PROVIDER_ID) => self.refresh_one(id, key),
                _ => Ok(false),
            };
            match done {
                Ok(was_changed) => {
                    let revision = models::manifest(id).revision;
                    if let Err(error) = self.edit(|store| {
                        store.revisions.insert(id, revision);
                    }) {
                        log::warn!("[PONTEX] 记不下 {} 的候选清单版本: {error}", id.key());
                    }
                    if was_changed {
                        changed.push(id);
                    }
                }
                Err(error) => log::warn!("[PONTEX] 按新候选清单重备 {} 失败，下次再试: {error}", id.key()),
            }
        }
        changed
    }

    /// 一个 Agent 按现在的候选清单重备那一行；行变了、又正走 PonteX，就写进文件。
    fn refresh_one(&self, id: AgentId, key: &Secret) -> Result<bool, String> {
        let store = self.store();
        let list = (!store.models.is_empty()).then_some(store.models.as_slice());
        let mut chosen = store.agent(id).model;
        if chosen.is_none() {
            if let Some(picked) = self.picked_in_agent(id) {
                // 记下来：One 里显示的主模型和文件一致，以后换默认模型也不动它。
                self.edit(|store| store.agent_mut(id).model = Some(picked.clone()))?;
                chosen = Some(picked);
            }
        }
        let Some(resolved) = models::resolve(id, list, store.gemini.as_deref(), chosen.as_deref()) else {
            return self.retire_old_models(id, key);
        };
        let mut row = templates::build(id, key, &resolved, &store.models);
        if id == AgentId::Workbuddy {
            if let Err(error) = drop_taken_models(&mut row.settings) {
                return match error.as_str() {
                    "WORKBUDDY_MODELS_TAKEN" => self.retire_taken_workbuddy(),
                    _ => Err(error),
                };
            }
        }
        let old = self.engine.row_settings(id, PROVIDER_ID);
        if old.as_ref() == Some(&row.settings) {
            return Ok(false);
        }
        self.engine.put_row(id, row)?;
        if live::read(id).is_pontex() && !store.agent(id).no_model {
            // 写不进文件（比如没装、检测不到）：行也换回去，下次检测重来，不留下「行新文件旧」。
            if let Err(error) = self.write_pontex(id) {
                if let Some(old) = old {
                    let _ = self.engine.put_row(id, templates::row(PROVIDER_ID, templates::DISPLAY, "custom", old));
                }
                return Err(error);
            }
        }
        Ok(true)
    }

    /// 用户在 Codex 自己的界面里换过模型（Codex 的模型选择会把 `model` 写进 config.toml，手改也一样）：
    /// 文件正走 PonteX、模型又和 One 备的那一行不一样，就是用户自己选的。换默认模型时当成用户的选择，不覆盖。
    fn picked_in_agent(&self, id: AgentId) -> Option<String> {
        if id != AgentId::Codex {
            return None;
        }
        let Route::Pontex { model: Some(live), .. } = live::read(id) else {
            return None;
        };
        let row = self.engine.row_settings(id, PROVIDER_ID)?;
        let doc: toml_edit::DocumentMut = row.get("config")?.as_str()?.parse().ok()?;
        let staged = doc.get("model")?.as_str()?;
        (live != staged).then_some(live)
    }

    /// 这把 Key 用不了新清单里的任何模型。WorkBuddy：One 以前加的模型照样撤掉（新清单不放的就不该
    /// 留着），变成「等模型开通」，开通后提示添加，和用这把 Key 新接入时一样。别的 Agent 正走着
    /// PonteX，撤了就得改回用户原来的配置，不在升级时替用户做：先不动。
    fn retire_old_models(&self, id: AgentId, key: &Secret) -> Result<bool, String> {
        if id != AgentId::Workbuddy {
            return Ok(false);
        }
        let chosen = self.store().agent(id).model;
        if let Some(fallback) = models::resolve(id, None, None, chosen.as_deref()) {
            // 用户把清单上的型号都占了也不要紧：行里备不上，开通时再备。
            if let Err(error) = self.stage(id, key, &fallback) {
                log::info!("[PONTEX] WorkBuddy 暂时备不了新模型: {error}");
            }
        }
        let added = live::read(id).is_pontex();
        if added {
            self.engine.workbuddy_remove(PROVIDER_ID)?;
        }
        self.edit(|store| {
            let agent = store.agent_mut(id);
            agent.no_model = added || agent.wants || agent.no_model;
            agent.wants = false;
            agent.error = None;
        })?;
        Ok(added)
    }

    /// 新清单上的型号用户自己在 WorkBuddy 里全加过了：One 以前加的撤掉，旧的那行也删掉（留着
    /// 的话，以后点「添加」会把旧模型加回来）。和用这把 Key 新接入时一样：再点添加会说「已有同名
    /// 模型」。Key 只存在这一行里时不删行，免得丢了 Key。
    fn retire_taken_workbuddy(&self) -> Result<bool, String> {
        let id = AgentId::Workbuddy;
        let added = live::read(id).is_pontex();
        if added {
            self.engine.workbuddy_remove(PROVIDER_ID)?;
        }
        let key_elsewhere = AgentId::ALL
            .into_iter()
            .any(|other| other != id && self.engine.row_exists(other, PROVIDER_ID));
        if key_elsewhere {
            self.engine.delete_row(id, PROVIDER_ID)?;
        }
        Ok(added)
    }

    pub fn switch(&self, id: AgentId, target: Target) -> Outcome {
        match target {
            Target::Pontex => self.finish(id, "applied", self.write_pontex(id)),
            other => self.finish(id, "restored", self.write_user(id, other, false)),
        }
    }

    /// 换主模型：更新那一行；正在走 PonteX 才写文件。
    pub fn set_model(&self, id: AgentId, model: &str) -> Outcome {
        let Some(key) = self.stored_key() else {
            return Outcome::failed(id, "NOT_CONNECTED".into());
        };
        let store = self.store();
        let list = (!store.models.is_empty()).then_some(store.models.as_slice());
        let Some(resolved) = models::resolve(id, list, store.gemini.as_deref(), Some(model))
            .filter(|r| r.main() == model)
        else {
            return Outcome::failed(id, "MODEL_NOT_ALLOWED".into());
        };
        let done = self
            .edit(|store| store.agent_mut(id).model = Some(model.to_string()))
            .and_then(|()| self.stage(id, &key, &resolved))
            .and_then(|()| {
                if live::read(id).is_pontex() {
                    self.write_pontex(id)
                } else {
                    Ok(None)
                }
            });
        self.finish(id, "applied", done)
    }

    /// 记下「要用 PonteX」：在这里点了安装的。装好后提示可以切，不替用户切。
    /// 等模型开通的不用记：模型一到就会备好。
    pub fn expect(&self, id: AgentId) {
        if self.locked().key_hint.is_none() || self.store().agent(id).no_model {
            return;
        }
        if let Err(error) = self.edit(|store| store.agent_mut(id).wants = true) {
            log::warn!("[PONTEX] 记录「要用 PonteX」失败: {error}");
        }
    }

    /// 现在要验证的：走 PonteX、用的是已连接的 Key。
    pub fn verify_target(&self, id: AgentId) -> Option<(Secret, String)> {
        let key = self.stored_key()?;
        match live::read(id) {
            Route::Pontex { model: Some(model), key_hint } if key_hint == Some(key.hint()) => {
                Some((key, model))
            }
            _ => None,
        }
    }

    pub fn set_verify(&self, id: AgentId, verify: Verify) {
        let _ = self.edit(|store| store.agent_mut(id).verify = Some(verify));
    }

    /// 断开并还原。`id` 为空是全部；全部断开时从本机删掉 Key。
    pub fn disconnect(&self, only: Option<AgentId>) -> Vec<Outcome> {
        let targets: Vec<AgentId> = AgentId::ALL
            .into_iter()
            .filter(|id| only.is_none_or(|one| one == *id))
            .collect();
        let mut outcomes = Vec::new();
        for id in targets {
            let done = self.disconnect_one(id);
            // 单个还原到接入前：One 自动替它打开的 PonteX 内置工具一起撤掉（全部断开在下面整条删掉）。
            if done.is_ok() && only.is_some() {
                super::media::setup::forget(self, id);
            }
            outcomes.push(self.finish(id, "restored", done.map(|()| None)));
        }
        // 一个个还原到最后一个，和全部断开是一回事。
        let last = !AgentId::ALL.into_iter().any(|id| self.engine.row_exists(id, PROVIDER_ID));
        if last && outcomes.iter().all(|o| o.error.is_none()) {
            super::media::setup::withdraw(self);
            let _ = self.edit(|store| {
                store.key_hint = None;
                store.connected_at = None;
                store.models.clear();
                store.gemini = None;
            });
            forget_backups();
        }
        outcomes
    }

    /// 升级前就走着 PonteX 的 Gemini CLI：补上新版才写的那项，不用用户重新切一次。
    pub fn refresh_gemini(&self) {
        let id = AgentId::GeminiCli;
        let state = self.store().agent(id);
        let done = state.tuned.as_ref().is_some_and(tune::ignores_project_env);
        if done || state.target != Some(Target::Pontex) || !live::read(id).is_pontex() {
            return;
        }
        let untouched = self.unchanged_files(id, &state).len() == live::managed_files(id).len();
        self.tune(id);
        // 用户改过文件的不重新记：还要认得出是他改的。
        if untouched {
            if let Err(error) = self.record(id, Some(Target::Pontex)) {
                log::warn!("[PONTEX] 记不下 Gemini CLI 的配置: {error}");
            }
        }
    }

    /// Codex 的旧会话跟着切换走：官方和 PonteX 共用一组（做法照搬 CC Switch）。没接入过 Codex 的不动；
    /// 没有要迁的只查一下数量。没迁成（比如 Codex 正在写）下次切换、打开、启动时接着迁。
    pub fn align_codex_history(&self) {
        if !self.engine.row_exists(AgentId::Codex, PROVIDER_ID) {
            return;
        }
        match self.engine.codex_history_align() {
            Ok(0) => {}
            Ok(moved) => log::info!("[PONTEX] Codex 旧会话已跟着切换：{moved} 个"),
            Err(error) => log::warn!("[PONTEX] Codex 旧会话这次没迁完，下次接着迁: {error}"),
        }
        if live::codex_is_unified() {
            if let Err(error) = self.engine.codex_official_models() {
                log::warn!("[PONTEX] Codex 会话的模型名没改成官方的: {error}");
            }
        }
    }

    /// 还原 Codex：官方线路去掉「共用一组」的写法，迁过的会话按备份还回去。
    fn restore_codex_history(&self) -> Result<(), String> {
        if live::codex_is_unified() {
            self.engine.write(AgentId::Codex, &[baseline::plain_codex()])?;
            self.record(AgentId::Codex, Some(Target::Native))?;
        }
        // 会话没还回去不挡断开：配置已经是用户自己的了。
        if let Err(error) = self.engine.codex_history_restore() {
            log::warn!("[PONTEX] Codex 会话没有还回原来那组: {error}");
        }
        Ok(())
    }

    fn disconnect_one(&self, id: AgentId) -> Result<(), String> {
        let state = self.store().agent(id);
        let route = live::read(id);
        let had_codex = id == AgentId::Codex && self.engine.row_exists(id, PROVIDER_ID);
        if id == AgentId::Workbuddy {
            self.engine.workbuddy_remove(PROVIDER_ID)?;
        } else if route.is_pontex() {
            let origin = state.origin.unwrap_or(Target::Native);
            // 我们写完之后没人动过的文件，字段级还原完再按字节盖回去。Claude 例外：开着的会话
            // 要靠引擎先写空值再删，整份盖回去它们就收不到。
            let untouched = match state.target {
                Some(Target::Pontex) if id != AgentId::ClaudeCode => self.unchanged_files(id, &state),
                _ => Vec::new(),
            };
            self.write_user(id, origin, true)?;
            let kept = match origin {
                Target::Previous => state.previous.as_ref(),
                _ => state.native.as_ref(),
            };
            if let Some(kept) = kept {
                baseline::restore_bytes(&self.engine, id, kept, &untouched)?;
                self.record(id, Some(origin))?;
            }
        }
        if had_codex {
            self.restore_codex_history()?;
        }
        self.engine.delete_row(id, PROVIDER_ID)?;
        self.edit(|store| {
            let agent = store.agent_mut(id);
            agent.verify = None;
            agent.wants = false;
            agent.no_model = false;
            agent.error = None;
            agent.target = None;
        })
    }
}

/// WorkBuddy 里同一个模型 id 只能有一条，别人的不覆盖。
fn drop_taken_models(settings: &mut Value) -> Result<(), String> {
    let taken: Vec<String> = upstream::workbuddy_owners()?
        .into_iter()
        .filter(|(_, owner)| owner.as_deref() != Some(PROVIDER_ID))
        .map(|(id, _)| id)
        .collect();
    let Some(list) = settings.get_mut("models").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    list.retain(|m| {
        m.get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| !taken.iter().any(|t| t == id))
    });
    if list.is_empty() {
        return Err("WORKBUDDY_MODELS_TAKEN".into());
    }
    Ok(())
}

/// 数据库升级前的备份里也有 Key。
fn forget_backups() {
    let dir = upstream::backups_dir();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "db") {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub type Shared = Arc<Core>;


/// 每个 Agent 记几次打开：再多也只是把很久以前的加进来，几乎不影响排序。
const KEEP_OPENS: usize = 30;
/// 多少天前的一次打开只算一半。两周：换着用一阵子就能排上来，偶尔一天没用不掉下去。
const HALF_LIFE_DAYS: f64 = 14.0;

/// 常用程度：每次打开按「过了几个半衰期」折算后相加（和 Firefox 的 frecency 同一个思路）。
pub fn usage(opens: &[i64], now: i64) -> f64 {
    opens
        .iter()
        .map(|at| {
            let days = (now - at).max(0) as f64 / 86_400.0;
            0.5_f64.powf(days / HALF_LIFE_DAYS)
        })
        .sum()
}

/// `Status.detail` 和 `KeyReport.reason` 里的说法：这把 Key 的 Gemini 模型没有 Gemini CLI 能用的渠道。
pub const GEMINI_CHANNEL: &str = "GEMINI_CHANNEL";

/// 目录里有 Gemini 的文本模型，Gemini 原生入口却一个都调不了（查到了原生列表才算数）。
pub fn gemini_channel_missing(store: &Store) -> bool {
    let Some(native) = store.gemini.as_deref() else {
        return false;
    };
    let has_gemini = store
        .models
        .iter()
        .any(|m| m.is_text() && m.id.starts_with("google/gemini-") && !m.id.contains("embedding"));
    has_gemini && !store.models.iter().any(|m| native.contains(&m.id) && m.id.starts_with("google/gemini-"))
}
