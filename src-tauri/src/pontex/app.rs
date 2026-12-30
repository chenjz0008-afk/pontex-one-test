//! 入口、命令、窗口。界面是一份快照的投影：命令改状态，状态变了广播 `px://state`。

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};

use super::agents::AgentId;
use super::collections;
use super::consts::{api_origin, API_ORIGIN, SCHEME};
use super::core::{Choice, Core, Outcome, Snapshot};
use super::installer::{self, path as install_path, Installer, Phase, Planned, Progress};
use super::key::{self, KeyReport};
use super::links::{self, Link};
use super::media::{self, Media};
use super::skills::{self, Installed, Preview, Ready};
use super::store::{Prefs, Target, Verify};
use super::upstream::{self, Engine};
use super::{autostart, catalog, codex_zh, diagnose, frame, mcp, places, toolbox, tray, update, verify};

const EVENT_STATE: &str = "px://state";
/// 上一次报给界面的最大化状态：只在变了时再报。
static WAS_MAXIMIZED: AtomicBool = AtomicBool::new(false);
/// 有新的安装请求排进来了（技能或合集），界面去取队首。
const EVENT_SKILL: &str = "px://skill";
/// 收到一个不认识的链接（多半是网页比这个版本新）。不带内容。
const EVENT_LINK_UNKNOWN: &str = "px://link-unknown";
/// 安装请求最多排几个：再多丢掉最旧的。
const QUEUE: usize = 5;
const EVENT_INSTALL: &str = "px://install";
const EVENT_UPDATE: &str = "px://update";
/// 多久自己检查一次装没装、配置有没有被改。只读本机，不联网。
const REFRESH: Duration = Duration::from_secs(600);
/// 一轮检测最多等多久再往下走（接入、配媒体 MCP）。卡住的那个留在后台，结果出来照样刷新界面。
const DETECT_WAIT: Duration = Duration::from_secs(12);
/// 有 Agent 在等模型开通时，隔多久查一次这把 Key 的模型。
const MODEL_CHECK: Duration = Duration::from_secs(300);
/// 问一次「我们装的有没有新版」。
const UPDATE_CHECK: Duration = Duration::from_secs(6 * 3600);

pub struct Runtime {
    core: RwLock<Result<Arc<Core>, StartupError>>,
    /// 从网页来的安装请求，按到达顺序；正在确认的窗口不会被下一个打断。
    pending: Mutex<VecDeque<Pending>>,
    ready_skill: Mutex<Option<Ready>>,
    ready_collection: Mutex<Option<collections::Ready>>,
    last_detect: Mutex<Option<Instant>>,
    last_update_check: Mutex<Option<Instant>>,
    last_model_check: Mutex<Option<Instant>>,
    /// 这次运行已经为新的候选清单查过一次模型列表（见 `list_for_new_manifest`）。
    manifest_listed: AtomicBool,
    /// 主窗口从什么时候起一直收着（后台安静更新用）。
    hidden_since: Mutex<Option<Instant>>,
    jobs: Jobs,
    /// 本机媒体 MCP；端口一个都占不到时没有。
    media: OnceLock<Arc<Media>>,
}

/// 安装一次只做一个，其余排队。
#[derive(Default)]
struct Jobs {
    queue: Mutex<VecDeque<AgentId>>,
    running: AtomicBool,
    cancel: Arc<AtomicBool>,
    current: Mutex<Option<AgentId>>,
    progress: Mutex<BTreeMap<AgentId, Progress>>,
    /// 这几个要装桌面版（目前只有 Codex）。
    app: Mutex<BTreeSet<AgentId>>,
}

/// 排进安装请求：同一个请求连点几次只算一次；同一套在网页上换了片型再点，只换片型
/// （一套装一次所有片型都能做，不该弹两个窗口）；排太多就丢最旧的。
fn enqueue(queue: &mut VecDeque<Pending>, request: Pending) {
    let same = |q: &Pending| matches!((q, &request), (Pending::Collection { slug: x, .. }, Pending::Collection { slug: y, .. }) if x == y);
    if let (Pending::Collection { genre, .. }, Some(Pending::Collection { genre: queued, .. })) = (&request, queue.iter_mut().find(|q| same(q))) {
        queued.clone_from(genre);
    } else if !queue.contains(&request) {
        queue.push_back(request);
    }
    while queue.len() > QUEUE {
        queue.pop_front();
    }
}

/// 一个等着用户确认的安装请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Pending {
    Skill { slug: String },
    /// `genre`：套件页上选中的片型，只用来换装好后的那句开场白。
    Collection { slug: String, genre: Option<String> },
    /// 一个项目要上线了：请用户准备一把上线用的 Key。
    ApiKey { project: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct StartupError {
    code: &'static str,
    detail: String,
}

impl Runtime {
    fn started(&self) -> Result<Arc<Core>, StartupError> {
        self.core.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub(crate) fn core(&self) -> Result<Arc<Core>, String> {
        self.started().map_err(|e| e.code.to_string())
    }
    pub(crate) fn media(&self) -> Option<Arc<Media>> {
        self.media.get().cloned()
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn chinese(prefs: &Prefs) -> bool {
    match prefs.language.as_deref() {
        Some(language) => language.starts_with("zh"),
        None => sys_locale::get_locale().is_none_or(|l| l.to_lowercase().starts_with("zh")),
    }
}

/// 界面要的快照。Core 没起来时给出原因。
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum View {
    Ready { snapshot: Box<Snapshot> },
    Failed { error: StartupError },
}

fn snapshot_of(app: &AppHandle, core: &Core) -> Snapshot {
    let mut snapshot = core.snapshot();
    snapshot.version = app.package_info().version.to_string();
    snapshot
}

fn view(app: &AppHandle, runtime: &Runtime) -> View {
    match runtime.started() {
        Ok(core) => View::Ready { snapshot: Box::new(snapshot_of(app, &core)) },
        Err(error) => View::Failed { error },
    }
}

/// 广播现在的状态，主窗口和托盘一起更新。
fn publish(app: &AppHandle) {
    let runtime = app.state::<Runtime>();
    let current = view(app, &runtime);
    let _ = app.emit(EVENT_STATE, &current);
    if let View::Ready { snapshot } = current {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || tray::refresh(&handle, &snapshot));
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| e.to_string())
}

/// 重新检测；装好了等着应用的顺便应用。
async fn refresh(app: &AppHandle, core: &Arc<Core>) {
    refresh_with(app, core, &[]).await;
}

/// `force` 里的 Agent 不看指纹，一定真的检测一次（刚装好、刚卸掉的）。
async fn refresh_with(app: &AppHandle, core: &Arc<Core>, force: &[AgentId]) {
    *lock(&app.state::<Runtime>().last_detect) = Some(Instant::now());
    let (worker, handle, force) = (core.clone(), app.clone(), force.to_vec());
    // 每有一个 Agent 的结果变了就刷新一次界面，不等最慢的那个。
    let changed: Arc<dyn Fn() + Send + Sync> = Arc::new(move || publish(&handle));
    if blocking(move || worker.detect_each(&force, DETECT_WAIT, changed)).await.is_err() {
        return;
    }
    // 联网放在锁外面：查模型的时候不挡切换。
    let models = check_models(app, core).await;
    let fresh = list_for_new_manifest(app, core).await;
    {
        let _guard = core.op.lock().await;
        // 放在检测之后：要先知道 Agent 装没装，才写得了它的文件。
        if core.models_outdated() {
            let worker = core.clone();
            let changed = blocking(move || worker.refresh_models(fresh.as_ref())).await.unwrap_or_default();
            if !changed.is_empty() {
                log::info!("[PONTEX] 按新的候选模型重备了配置：{changed:?}");
            }
        }
        if let Some(report) = models {
            let worker = core.clone();
            let ready = blocking(move || worker.models_arrived(&report)).await.unwrap_or_default();
            if !ready.is_empty() {
                log::info!("[PONTEX] 模型开通了，可以切到 PonteX：{ready:?}");
            }
        }
        configure_media(app).await;
    }
    publish(app);
}

/// 有 Agent 在等模型开通：隔一阵用已连接的 Key 查一次模型。不到时候、没人在等就不联网。
async fn check_models(app: &AppHandle, core: &Arc<Core>) -> Option<KeyReport> {
    if !core.waiting_for_models() {
        return None;
    }
    {
        let runtime = app.state::<Runtime>();
        let mut last = lock(&runtime.last_model_check);
        if last.is_some_and(|at| at.elapsed() < MODEL_CHECK) {
            return None;
        }
        *last = Some(Instant::now());
    }
    let key = core.stored_key()?;
    Some(key::check(&key).await)
}

/// 升级后候选清单换了：用已连接的 Key 查一次最新的模型列表，好按新清单挑到最新的型号。
/// 每次运行只查一次；没查到就用上次存下的列表。
async fn list_for_new_manifest(app: &AppHandle, core: &Arc<Core>) -> Option<KeyReport> {
    if !core.models_outdated() || app.state::<Runtime>().manifest_listed.swap(true, Ordering::SeqCst) {
        return None;
    }
    let key = core.stored_key()?;
    Some(key::check(&key).await)
}

/// 媒体 MCP 配进 Agent：连着 Key 就配上，后装的也配上，用户关掉的不动。调用方先拿 `core.op` 锁。
async fn configure_media(app: &AppHandle) {
    if let Some(media) = app.state::<Runtime>().media.get().cloned() {
        let _ = blocking(move || media.configure()).await;
    }
}

/// 只查由我们装着、而且终端里用的正是这一份的。没有就不联网。
async fn check_updates(app: &AppHandle, core: &Arc<Core>, force: bool) {
    {
        let runtime = app.state::<Runtime>();
        let mut last = lock(&runtime.last_update_check);
        if !force && last.is_some_and(|at| at.elapsed() < UPDATE_CHECK) {
            return;
        }
        *last = Some(Instant::now());
    }
    let Ok(installer) = Installer::system() else { return };
    for id in AgentId::ALL {
        let Some(managed) = installer.layout.managed(id) else {
            core.set_update(id, None);
            continue;
        };
        let ours = matches!(
            core.install(id),
            super::agents::Install::Installed { version: Some(v) } if v.contains(&managed)
        );
        let newer = if ours { installer.newer(id).await } else { None };
        core.set_update(id, newer);
    }
    publish(app);
}

async fn verify_one(app: &AppHandle, core: &Arc<Core>, id: AgentId) -> Option<Verify> {
    let (key, model) = core.verify_target(id)?;
    let result = verify::run(id, &key, &model).await;
    core.set_verify(id, result.clone());
    publish(app);
    Some(result)
}

/// 主窗口和托盘共用的切换。
/// Codex 的旧会话跟着现在的线路走（见 `Core::align_codex_history`）。
async fn align_codex(core: &Arc<Core>) {
    static WAITING: AtomicBool = AtomicBool::new(false);
    let worker = core.clone();
    let _ = blocking(move || worker.align_codex_history()).await;
    // Codex 还开着：它用的还是切换前的线路，这期间新建的对话等它退出后再对一遍。
    if !codex_zh::is_open().await || WAITING.swap(true, Ordering::SeqCst) {
        return;
    }
    let core = core.clone();
    tauri::async_runtime::spawn(async move {
        while codex_zh::is_open().await {
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        WAITING.store(false, Ordering::SeqCst);
        let _ = blocking(move || core.align_codex_history()).await;
    });
}

pub async fn switch(
    app: &AppHandle,
    runtime: &Runtime,
    id: AgentId,
    target: Target,
) -> Result<Outcome, String> {
    let core = runtime.core()?;
    let outcome = {
        let _guard = core.op.lock().await;
        let worker = core.clone();
        blocking(move || worker.switch(id, target)).await?
    };
    if outcome.error.is_none() && id == AgentId::Codex {
        // 迁完再说「切好了」：用户这时重新打开 Codex，旧会话已经跟过来。
        align_codex(&core).await;
    }
    publish(app);
    if outcome.error.is_none() && target == Target::Pontex {
        let (app, core) = (app.clone(), core);
        tauri::async_runtime::spawn(async move {
            verify_one(&app, &core, id).await;
        });
    }
    Ok(outcome)
}

// ---------- 命令 ----------

#[tauri::command]
async fn px_snapshot(app: AppHandle) -> Result<serde_json::Value, String> {
    let handle = app.clone();
    let value = blocking(move || serde_json::to_value(view(&handle, &handle.state::<Runtime>()))).await?;
    value.map_err(|e| e.to_string())
}

#[tauri::command]
async fn px_refresh(app: AppHandle, force: bool, runtime: State<'_, Runtime>) -> Result<(), String> {
    let core = runtime.core()?;
    let recent = lock(&runtime.last_detect).is_some_and(|at| at.elapsed() < Duration::from_secs(30));
    if recent && !force {
        publish(&app);
    } else {
        if force {
            // 用户点了「重新检查」（比如刚在控制台给 Key 开了渠道）：模型也马上查，不等间隔。
            *lock(&runtime.last_model_check) = None;
        }
        refresh_with(&app, &core, if force { &AgentId::ALL } else { &[] }).await;
        if force {
            let (app, core) = (app.clone(), core.clone());
            tauri::async_runtime::spawn(async move { check_updates(&app, &core, true).await });
        }
    }
    Ok(())
}

#[tauri::command]
async fn px_check_key(key: String) -> Result<KeyReport, String> {
    let secret = key::parse(&key).map_err(str::to_string)?;
    Ok(key::check(&secret).await)
}

#[derive(Serialize)]
struct Connected {
    report: KeyReport,
    outcomes: Vec<Outcome>,
}

#[tauri::command]
async fn px_connect(
    app: AppHandle,
    runtime: State<'_, Runtime>,
    key: String,
    choices: Vec<Choice>,
) -> Result<Connected, String> {
    let core = runtime.core()?;
    let secret = key::parse(&key).map_err(str::to_string)?;
    // 以这一刻的检查为准，不采信界面传来的结果。
    let report = key::check(&secret).await;
    if !report.usable {
        return Err(report.reason.unwrap_or_else(|| "KEY_FORMAT".into()));
    }
    let outcomes = {
        let _guard = core.op.lock().await;
        let (worker, checked) = (core.clone(), report.clone());
        let outcomes = blocking(move || worker.connect(&secret, &checked, &choices)).await?;
        // 一连上 Key，媒体 MCP 就配进所有装着的 Agent，不用再点。
        configure_media(&app).await;
        outcomes
    };
    align_codex(&core).await;
    publish(&app);
    let applied: Vec<AgentId> = outcomes
        .iter()
        .filter(|o| o.result == "applied" && o.error.is_none())
        .map(|o| o.agent)
        .collect();
    for id in applied {
        let (app, core) = (app.clone(), core.clone());
        tauri::async_runtime::spawn(async move {
            verify_one(&app, &core, id).await;
        });
    }
    Ok(Connected { report, outcomes })
}

#[tauri::command]
async fn px_switch(
    app: AppHandle,
    runtime: State<'_, Runtime>,
    agent: AgentId,
    target: Target,
) -> Result<Outcome, String> {
    switch(&app, &runtime, agent, target).await
}

#[tauri::command]
async fn px_set_model(
    app: AppHandle,
    runtime: State<'_, Runtime>,
    agent: AgentId,
    model: String,
) -> Result<Outcome, String> {
    let core = runtime.core()?;
    let outcome = {
        let _guard = core.op.lock().await;
        let worker = core.clone();
        blocking(move || worker.set_model(agent, &model)).await?
    };
    publish(&app);
    if outcome.error.is_none() {
        let (app, core) = (app.clone(), core);
        tauri::async_runtime::spawn(async move {
            verify_one(&app, &core, agent).await;
        });
    }
    Ok(outcome)
}

#[tauri::command]
async fn px_verify(
    app: AppHandle,
    runtime: State<'_, Runtime>,
    agent: AgentId,
) -> Result<Option<Verify>, String> {
    let core = runtime.core()?;
    Ok(verify_one(&app, &core, agent).await)
}

#[tauri::command]
async fn px_disconnect(app: AppHandle, agent: Option<AgentId>) -> Result<Vec<Outcome>, String> {
    disconnect(&app, agent).await
}

/// 断开（还原到接入前）。托盘里取消 WorkBuddy 的勾也走这里。
pub async fn disconnect(app: &AppHandle, agent: Option<AgentId>) -> Result<Vec<Outcome>, String> {
    let core = app.state::<Runtime>().core()?;
    let outcomes = {
        let _guard = core.op.lock().await;
        let worker = core.clone();
        blocking(move || worker.disconnect(agent)).await?
    };
    publish(app);
    Ok(outcomes)
}

#[tauri::command]
async fn px_set_prefs(app: AppHandle, runtime: State<'_, Runtime>, prefs: Prefs) -> Result<(), String> {
    paint_window(&app, &prefs);
    let core = runtime.core()?;
    let before = core.prefs();
    let codex_zh = |p: &Prefs| p.codex_zh && chinese(p);
    let turned_off = codex_zh(&before) && !codex_zh(&prefs);
    core.set_prefs(prefs)?;
    // 不要 Codex 中文界面了：把 One 改过的界面语言改回去（开着的 Codex 下次打开起生效）。
    if turned_off {
        if let Err(e) = codex_zh::forget(&core).await {
            log::warn!("[PONTEX] Codex 中文界面：语言没改回去：{e}");
        }
    }
    publish(&app);
    Ok(())
}

/// 系统画的那部分（Windows 的标题栏、滚动条、右键菜单）跟着「外观」走；跟随系统就交还给系统。
fn paint_window(app: &AppHandle, prefs: &Prefs) {
    let theme = match prefs.theme.as_deref() {
        Some("light") => Some(tauri::Theme::Light),
        Some("dark") => Some(tauri::Theme::Dark),
        _ => None,
    };
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_theme(theme);
    }
}

#[tauri::command]
fn px_autostart(enable: Option<bool>) -> Result<bool, String> {
    autostart::set(enable)
}

/// 打开 Codex 桌面版（勾了中文界面就带中文）。结果告诉界面要不要说点什么。
#[tauri::command]
async fn px_open_codex(app: AppHandle) -> Result<codex_zh::Opened, String> {
    if let Ok(core) = app.state::<Runtime>().core() {
        align_codex(&core).await;
    }
    let opened = codex_zh::open(&app).await?;
    if let Ok(core) = app.state::<Runtime>().core() {
        core.note_open(AgentId::Codex);
    }
    Ok(opened)
}

/// Codex 开着、是英文：请它退出后带中文重新打开（只有 macOS 做得到）。
#[tauri::command]
async fn px_codex_reopen(app: AppHandle) -> Result<codex_zh::Opened, String> {
    codex_zh::reopen(&app).await
}

/// 界面只能打开这几个固定的地方，不能传任意地址。
#[tauri::command]
async fn px_open(app: AppHandle, target: String, agent: Option<AgentId>, query: Option<String>) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let search;
    let url = match target.as_str() {
        "key" => "https://docs.ponte-x.com/admin/api-keys",
        "docs" => "https://docs.ponte-x.com",
        "download" => "https://docs.ponte-x.com/pontex-one",
        "console" => API_ORIGIN,
        "skills" => "https://skills.ponte-x.com",
        // 工具箱里没搜到：带着同一个词去技能库搜。词只作为查询参数，地址本身是固定的。
        "skills-search" => {
            let q: String = query.unwrap_or_default().trim().chars().take(80).collect();
            search = tauri::Url::parse_with_params("https://skills.ponte-x.com/skills", [("q", q)]).map_err(|e| e.to_string())?;
            search.as_str()
        }
        // 工具箱里「在网站上查看」：slug 先校验，只能是技能库里的一页。
        "skill-page" | "skill-changes" | "collection-page" => {
            let slug = query.unwrap_or_default();
            if !super::links::valid_slug(&slug) {
                return Err("SKILL_BAD_LINK".into());
            }
            let path = match target.as_str() {
                "skill-page" => format!("/skills/{slug}"),
                "skill-changes" => format!("/skills/{slug}#changes"),
                _ => format!("/collections/{slug}"),
            };
            search = tauri::Url::parse("https://skills.ponte-x.com").and_then(|u| u.join(&path)).map_err(|e| e.to_string())?;
            search.as_str()
        }
        "github-token" => "https://github.com/settings/personal-access-tokens/new",
        "runtime-node" => "https://nodejs.org/zh-cn/download",
        "runtime-uv" => "https://docs.astral.sh/uv/getting-started/installation/",
        "runtime-docker" => "https://docs.docker.com/get-started/get-docker/",
        "install" => agent.ok_or("missing agent")?.install_url(),
        "workbuddy" => {
            upstream::open_workbuddy().await?;
            if let Ok(core) = app.state::<Runtime>().core() {
                core.note_open(AgentId::Workbuddy);
            }
            return Ok(());
        }
        "codex-shortcut" => return blocking(installer::desktop::shortcut).await?,
        "data" => {
            let dir = upstream::device_dir();
            return app
                .opener()
                .open_path(dir.to_string_lossy(), None::<&str>)
                .map_err(|e| e.to_string());
        }
        // 新建的文件夹默认放的地方：还没有就先建出来。
        "folders" => {
            let custom = app.state::<Runtime>().core()?.prefs().folders_dir;
            let dir = places::default_dir(custom.as_deref());
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            return app
                .opener()
                .open_path(dir.to_string_lossy(), None::<&str>)
                .map_err(|e| e.to_string());
        }
        _ => return Err("unknown target".into()),
    };
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

// ---------- 在文件夹里打开 ----------

#[derive(Serialize)]
struct Folders {
    recents: Vec<places::Folder>,
    /// 新建的文件夹默认放在这里。
    default_dir: String,
    /// 这台电脑上能用的终端，第一个是默认的。
    terminals: Vec<&'static str>,
}

#[tauri::command]
async fn px_folders(runtime: State<'_, Runtime>) -> Result<Folders, String> {
    let custom = runtime.core()?.prefs().folders_dir;
    blocking(move || Folders {
        recents: places::list(),
        default_dir: places::default_dir(custom.as_deref()).display().to_string(),
        terminals: places::terminals(),
    })
    .await
}

#[tauri::command]
async fn px_launch(app: AppHandle, agent: AgentId, path: String) -> Result<(), String> {
    launch(&app, agent, path).await
}

/// 先打开文件夹，再打开终端、在里面启动 Agent；记进最近的文件夹。托盘也走这里。
pub async fn launch(app: &AppHandle, agent: AgentId, path: String) -> Result<(), String> {
    let core = app.state::<Runtime>().core()?;
    let prefs = core.prefs();
    let (open_folder, terminal) = (prefs.open_folder, prefs.terminal.clone());
    blocking(move || places::launch(agent, std::path::Path::new(&path), open_folder, terminal.as_deref())).await??;
    core.note_open(agent);
    if !prefs.launched_once {
        core.set_prefs(Prefs { launched_once: true, ..prefs })?;
    }
    publish(app);
    Ok(())
}

/// 在默认位置（或 `parent`）里新建文件夹，返回它的路径。
#[tauri::command]
async fn px_new_folder(runtime: State<'_, Runtime>, name: String, parent: Option<String>) -> Result<String, String> {
    let custom = runtime.core()?.prefs().folders_dir;
    let parent = parent.map(std::path::PathBuf::from).unwrap_or_else(|| places::default_dir(custom.as_deref()));
    blocking(move || places::make(&parent, &name).map(|p| p.display().to_string())).await?
}

/// 系统的「选择文件夹」窗口；取消了返回空。
#[tauri::command]
async fn px_pick_folder(app: AppHandle, start: Option<String>) -> Result<Option<String>, String> {
    use tauri_plugin_dialog::DialogExt;
    blocking(move || {
        let mut dialog = app.dialog().file();
        if let Some(dir) = start.filter(|d| std::path::Path::new(d).is_dir()) {
            dialog = dialog.set_directory(dir);
        }
        dialog
            .blocking_pick_folder()
            .and_then(|picked| picked.into_path().ok())
            .map(|path| path.display().to_string())
    })
    .await
}

#[tauri::command]
async fn px_forget_folder(app: AppHandle, path: String) -> Result<Option<(usize, places::Recent)>, String> {
    let removed = blocking(move || places::forget(&path)).await??;
    publish(&app);
    Ok(removed)
}

#[tauri::command]
async fn px_restore_folder(app: AppHandle, index: usize, recent: places::Recent) -> Result<(), String> {
    blocking(move || places::restore(index, recent)).await??;
    publish(&app);
    Ok(())
}

// ---------- PonteX One 自己的更新 ----------

/// 查一次，有就下好；下载过程中每秒广播一次进度。
async fn self_update(app: &AppHandle, core: &Arc<Core>, manual: bool) -> update::Status {
    let ticker = {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(800)).await;
                publish(&app);
            }
        })
    };
    let status = update::check(app, &core.install_id(), manual).await;
    ticker.abort();
    // 端到端测试：下好就装，验证「装上、重开」整条路。
    if update::e2e().is_some() && matches!(status.view, update::View::Ready { .. }) && std::env::var_os("PONTEX_UPDATE_E2E_INSTALL").is_some() {
        let runtime = app.state::<Runtime>();
        if let Err(error) = restart_to_update(app, &runtime, false).await {
            log::error!("[PONTEX] e2e 更新安装失败: {error}");
        }
    }
    // 准备好了：把主窗口叫出来，弹「有新版本」窗口。每个版本一次，点了「稍后」一天后再弹。
    // 主窗口收着、会在后台安静地装的，不把窗口叫出来打扰（见 `quiet_update`）。
    if let update::View::Ready { version, .. } = &status.view {
        let prefs = core.prefs();
        let now = chrono::Utc::now().timestamp();
        let quiet = prefs.auto_update && core.quiet_update().as_deref() != Some(version.as_str()) && !main_visible(app);
        if !quiet && update::should_prompt(version, prefs.update_prompted.as_ref(), now) {
            let _ = core.set_prefs(Prefs { update_prompted: Some((version.clone(), now)), ..prefs });
            show_main(app);
            let _ = app.emit(EVENT_UPDATE, version);
        }
    }
    publish(app);
    status
}

#[tauri::command]
async fn px_update_check(app: AppHandle, runtime: State<'_, Runtime>) -> Result<update::Status, String> {
    let core = runtime.core()?;
    Ok(self_update(&app, &core, true).await)
}

/// 重启更新。正在装 Agent、正在切换时先不装。
#[tauri::command]
async fn px_update_install(app: AppHandle, runtime: State<'_, Runtime>) -> Result<(), String> {
    restart_to_update(&app, &runtime, false).await
}

/// `quiet`：后台安静地装，装好后只留在菜单栏 / 托盘里。
pub async fn restart_to_update(app: &AppHandle, runtime: &Runtime, quiet: bool) -> Result<(), String> {
    let core = runtime.core()?;
    if runtime.jobs.running.load(Ordering::SeqCst) {
        return Err("UPDATE_BUSY_INSTALLING".into());
    }
    let _guard = core.op.try_lock().map_err(|_| "UPDATE_BUSY_SWITCHING".to_string())?;
    upstream::settle();
    let result = blocking(move || update::install(quiet)).await?;
    publish(app);
    result?;
    if cfg!(windows) {
        // 安装监工已经接手，装完由它重开：马上退出，不占着单实例。
        app.cleanup_before_exit();
        std::process::exit(0);
    }
    // macOS：新的 .app 已经换好，重开就是新版。重开的进程继承环境变量。
    if quiet {
        std::env::set_var(update::RELAUNCH_HIDDEN, "1");
    }
    app.restart();
}

fn main_visible(app: &AppHandle) -> bool {
    app.get_webview_window("main").and_then(|w| w.is_visible().ok()).unwrap_or(false)
}

/// 后台安静更新：「自动更新」开着、下好了、主窗口收着够久、手上没有活儿，就装上，装好后照样留在后台。
/// 同一个版本只试一次：没装上（下次启动还是旧版）就改回弹窗问。
async fn quiet_update(app: &AppHandle, core: &Arc<Core>) {
    let runtime = app.state::<Runtime>();
    let hidden_for = {
        let mut since = runtime.hidden_since.lock().unwrap_or_else(|e| e.into_inner());
        if main_visible(app) {
            *since = None;
            None
        } else {
            Some(since.get_or_insert_with(Instant::now).elapsed())
        }
    };
    let Some(version) = update::ready_version() else { return };
    if !core.prefs().auto_update {
        return;
    }
    let busy = runtime.jobs.running.load(Ordering::SeqCst)
        || core.op.try_lock().is_err()
        || runtime.media.get().is_some_and(|media| media.busy());
    let tried = core.quiet_update();
    if !update::can_install_quietly(&version, tried.as_deref(), hidden_for, busy, update::quiet_after()) {
        return;
    }
    // 先记下：万一装到一半出事，下次启动不会再安静地试同一个版本。
    if let Err(error) = core.set_quiet_update(Some(version.clone())) {
        log::warn!("[PONTEX] 记不下安静更新，这次不装: {error}");
        return;
    }
    log::info!("[PONTEX] 主窗口收在后台，安静地装上 {version}");
    if let Err(error) = restart_to_update(app, &runtime, true).await {
        log::warn!("[PONTEX] 安静更新没装上: {error}");
        // 只是这会儿忙：不算试过，等会儿再来。
        if error.starts_with("UPDATE_BUSY") {
            let _ = core.set_quiet_update(tried);
        }
    }
}

// ---------- AI 工具箱 ----------

#[derive(Serialize)]
struct Toolbox {
    skills: Vec<toolbox::Skill>,
    /// 技能能启用到的 Agent（装着的、有技能目录的）。
    skill_agents: Vec<AgentId>,
    mcps: Vec<upstream::Mcp>,
    /// MCP 能启用到的 Agent（装着的）。
    mcp_agents: Vec<AgentId>,
    /// 这次从各 Agent 里新读进来的 MCP 个数。
    imported: usize,
    /// 技能套件：一组技能在工具箱里收成一行。
    groups: Vec<collections::Group>,
    /// 网站上的分类，按网站的顺序：工具箱按它分组。
    categories: Vec<catalog::Category>,
}

#[tauri::command]
async fn px_toolbox(runtime: State<'_, Runtime>) -> Result<Toolbox, String> {
    let started = Instant::now();
    let core = runtime.core()?;
    let installed: Vec<AgentId> = core.snapshot().agents.iter().filter(|a| a.install.usable()).map(|a| a.id).collect();
    let _guard = core.op.lock().await;
    let waited = started.elapsed();
    let worker = core.clone();
    let toolbox = blocking(move || {
        let engine = worker.engine();
        let imported = engine.mcp_import().unwrap_or_else(|e| {
            log::warn!("[PONTEX] 读入各 Agent 的 MCP 有失败: {e}");
            0
        });
        let skill_agents: Vec<AgentId> = toolbox::AGENTS.into_iter().filter(|a| installed.contains(a)).collect();
        let mut skills = toolbox::list(&skill_agents);
        toolbox::enrich(&mut skills, &catalog::load(), &skills::chosen());
        Ok::<_, String>(Toolbox {
            groups: collections::groups(&skills),
            skills,
            skill_agents,
            mcps: engine.mcp_list()?,
            mcp_agents: installed,
            imported,
            categories: catalog::load().categories,
        })
    })
    .await??;
    // 记下这一份：下次打开软件时工具箱先显示它，再在后台换新（见 `px_toolbox_cached`）。
    if let Err(error) = save_toolbox_cache(&toolbox) {
        log::warn!("[PONTEX] 工具箱记不下: {error}");
    }
    let took = started.elapsed();
    if took > Duration::from_millis(500) {
        log::info!("[PONTEX] 读工具箱 {} ms（等锁 {} ms）", took.as_millis(), waited.as_millis());
    }
    Ok(toolbox)
}

/// 上次读到的工具箱（本机私有文件，和其他状态文件一样只有自己能读）。打开就显示，不等锁、不读各 Agent。
fn toolbox_cache() -> std::path::PathBuf {
    upstream::device_dir().join("toolbox.json")
}

/// 只记技能这一半：MCP 的配置里常有令牌（环境变量、请求头，也可能在参数和网址里），
/// 这个文件夹是「打开数据文件夹」打开的那个，用户可能整个发给客服，所以一个都不记。
/// 记下的标成 `partial`：MCP 页等真的列表到了再显示。
fn toolbox_snapshot(toolbox: &Toolbox) -> Result<serde_json::Value, String> {
    let mut value = serde_json::to_value(toolbox).map_err(|e| e.to_string())?;
    value["mcps"] = serde_json::json!([]);
    value["imported"] = serde_json::json!(0);
    value["partial"] = serde_json::json!(true);
    Ok(value)
}

fn save_toolbox_cache(toolbox: &Toolbox) -> Result<(), String> {
    let bytes = serde_json::to_vec(&toolbox_snapshot(toolbox)?).map_err(|e| e.to_string())?;
    upstream::write_private(&toolbox_cache(), &bytes)
}

#[tauri::command]
async fn px_toolbox_cached() -> Option<serde_json::Value> {
    blocking(|| {
        std::fs::read(toolbox_cache())
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            // 只认标成 partial 的（没带 MCP 配置的那种）；别的样子一律当没有。
            .filter(|value| value["partial"] == serde_json::json!(true))
    })
    .await
    .ok()
    .flatten()
}

#[tauri::command]
async fn px_skill_toggle(dir: String, agent: AgentId, enabled: bool) -> Result<(), String> {
    blocking(move || toolbox::toggle(&dir, agent, enabled)).await?
}

#[tauri::command]
async fn px_mcp_toggle(runtime: State<'_, Runtime>, id: String, agent: AgentId, enabled: bool) -> Result<(), String> {
    let core = runtime.core()?;
    let _guard = core.op.lock().await;
    let worker = core.clone();
    blocking(move || {
        worker.engine().mcp_toggle(&id, agent, enabled)?;
        // 用户动了 PonteX 内置工具的开关：从此归用户管，「还原到接入前」不替用户撤，也不再自动打开。
        if let Some(which) = media::setup::Builtin::of(&id) {
            media::setup::handed_over(&worker, which, agent);
        }
        Ok(())
    })
    .await?
}

#[tauri::command]
async fn px_mcp_save(
    runtime: State<'_, Runtime>,
    id: Option<String>,
    name: String,
    server: serde_json::Value,
    on: Vec<AgentId>,
) -> Result<String, String> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("MCP_NAME_EMPTY".into());
    }
    // 内置的 MCP 由 One 维护地址和凭据，只能按 Agent 开关。
    if id.as_deref().and_then(media::setup::Builtin::of).is_some() {
        return Err("MCP_BUILTIN".into());
    }
    let core = runtime.core()?;
    let _guard = core.op.lock().await;
    let worker = core.clone();
    blocking(move || worker.engine().mcp_save(id, &name, server, &on)).await?
}

#[tauri::command]
async fn px_mcp_delete(runtime: State<'_, Runtime>, id: String) -> Result<(), String> {
    if media::setup::Builtin::of(&id).is_some() {
        return Err("MCP_BUILTIN".into());
    }
    let core = runtime.core()?;
    let _guard = core.op.lock().await;
    let worker = core.clone();
    blocking(move || worker.engine().mcp_delete(&id)).await?
}

/// 内置媒体 MCP 这把 Key 能做哪几类（图片、视频、转写、配音、音乐）。每次现查，管理员刚开通就看得到。
#[tauri::command]
async fn px_media_abilities(runtime: State<'_, Runtime>) -> Result<Option<media::Abilities>, String> {
    match runtime.media.get().cloned() {
        Some(media) => Ok(media.abilities().await),
        None => Ok(None),
    }
}

/// 「默认型号」下拉框：和 Agent 调 `pontex_list_models` 看到的同一份。没连 Key、媒体服务没起来时 `None`。
#[tauri::command]
async fn px_media_choices(runtime: State<'_, Runtime>) -> Result<Option<serde_json::Value>, String> {
    match runtime.media.get().cloned() {
        Some(media) => media.choices().await.map(Some),
        None => Ok(None),
    }
}

/// 固定某一类的默认型号；`model` 为空 = 跟随推荐。
#[tauri::command]
async fn px_media_pin(runtime: State<'_, Runtime>, kind: String, model: Option<String>) -> Result<(), String> {
    let media = runtime.media.get().cloned().ok_or("NOT_CONNECTED")?;
    blocking(move || media.pin(&kind, model)).await?
}

/// 填 Key 的窗口：给哪个系统的，是第一把还是换新的。
#[tauri::command]
async fn px_api_asking(runtime: State<'_, Runtime>, id: String) -> Result<super::api::Asking, String> {
    let core = runtime.core()?;
    blocking(move || super::api::registry::find(&core, &id).map(|p| super::api::Asking::new(&p)).ok_or("PROJECT_GONE".to_string())).await?
}

/// 填好以后窗口里要说的。
#[derive(Serialize)]
struct Filled {
    /// 确认过能用。
    sure: bool,
    /// Agent 正在等：它会接着上线，不用用户回去说。
    heard: bool,
    /// Key 是对的，但有别的事要知道（设了额度、限制了网络……）：原因码。
    note: Option<String>,
}

/// 存上线用的 Key，从用户复制的内容里认：`text` 是用户按粘贴键带来的，没有就读一次剪贴板。
/// 存之前先查：不对的、没查成的都不存，说清下一步怎么做。One 自己这把不收：以后一换 Key，上线的程序就断了。
#[tauri::command]
async fn px_api_fill(runtime: State<'_, Runtime>, id: String, text: Option<String>, name: String) -> Result<Filled, String> {
    let core = runtime.core()?;
    let mine = core.stored_key().ok_or("NOT_CONNECTED")?;
    let project = super::api::registry::find(&core, &id).ok_or("PROJECT_GONE")?;
    let copied = match text {
        Some(text) => text,
        None => blocking(mcp::clipboard_text).await?.unwrap_or_default(),
    };
    let key = super::api::live::pick(&copied, &name)?;
    if key == mine {
        return Err("KEY_IS_ONES".into());
    }
    let (report, cap) = tokio::join!(key::check(&key), super::api::cap(key.clone()));
    let why = report.reason.clone().unwrap_or_default();
    if !report.usable {
        match why.as_str() {
            // 只许服务器的网络用：Key 是对的，在这台电脑上确认不了。
            "IP_NOT_ALLOWED" => {}
            "INVALID_API_KEY" => return Err("KEY_CUT".into()),
            "NETWORK" | "TIMEOUT" | "BAD_RESPONSE" => return Err("KEY_OFFLINE".into()),
            _ => return Err(why),
        }
    }
    let has = |id: &String| report.models.iter().any(|m| m.id == *id || m.aliases.contains(id));
    if let Some(missing) = project.models.values().find(|id| report.listed && !has(id)) {
        return Err(format!("KEY_LACKS_MODEL:{missing}"));
    }
    let (worker, project) = (core.clone(), id.clone());
    blocking(move || super::api::registry::fill(&worker, &project, &key)).await??;
    forget_request(&runtime, &id);
    let heard = runtime.media.get().is_some_and(|media| media.desk.saved(&id));
    let sure = report.usable && report.listed;
    let other = (!sure && !matches!(why.as_str(), "" | "NETWORK" | "TIMEOUT" | "BAD_RESPONSE")).then_some(why);
    Ok(Filled { sure, heard, note: other.or(cap.map(|cap| format!("KEY_CAPPED:{cap}"))) })
}

/// 用户没填就关掉了窗口：正在等的 Agent 马上知道，不再等。
#[tauri::command]
fn px_api_later(runtime: State<'_, Runtime>, id: String) {
    forget_request(&runtime, &id);
    if let Some(media) = runtime.media.get() {
        media.desk.later(&id);
    }
}

/// 这个项目的窗口已经处理过了，排着的不再弹一次。
fn forget_request(runtime: &Runtime, id: &str) {
    lock(&runtime.pending).retain(|p| !matches!(p, Pending::ApiKey { project } if project == id));
}

/// 试着连一下：`ok` 能用、`login` 要先登录、`failed` 连不上（带原因）。
#[tauri::command]
async fn px_mcp_check(runtime: State<'_, Runtime>, ids: Vec<String>) -> Result<Vec<mcp::Health>, String> {
    let core = runtime.core()?;
    let worker = core.clone();
    let servers = blocking(move || {
        ids.into_iter()
            .filter_map(|id| worker.engine().mcp_server(&id).map(|server| (id, server)))
            .collect::<Vec<_>>()
    })
    .await?;
    let (count, started) = (servers.len(), Instant::now());
    let health = mcp::check(servers).await;
    log::info!("[PONTEX] 检查 {count} 个 MCP 能不能连上：{} ms", started.elapsed().as_millis());
    Ok(health)
}

/// 这台电脑上有没有 Node.js、uv、Docker：添加 MCP 时先说缺什么。
#[tauri::command]
async fn px_mcp_runtimes() -> Result<mcp::Runtimes, String> {
    blocking(mcp::runtimes).await
}

/// 添加 MCP 时点「粘贴」才读剪贴板。
#[tauri::command]
async fn px_clipboard_text() -> Result<String, String> {
    blocking(mcp::clipboard_text).await?
}

#[tauri::command]
async fn px_diagnose(app: AppHandle, runtime: State<'_, Runtime>) -> Result<String, String> {
    use tauri_plugin_opener::OpenerExt;
    let (current, version) = (view(&app, &runtime), app.package_info().version.to_string());
    let path = blocking(move || diagnose::write(&version, &current)).await??;
    let _ = app.opener().reveal_item_in_dir(&path);
    Ok(path.display().to_string())
}

/// 启动失败后再试一次。成功了就和正常启动一样往下走。
#[tauri::command]
async fn px_retry(app: AppHandle, runtime: State<'_, Runtime>) -> Result<(), String> {
    if runtime.started().is_err() {
        let started = blocking(start_core).await?;
        *runtime.core.write().unwrap_or_else(|e| e.into_inner()) = started.clone();
        if let Ok(core) = started {
            run_core(&app, core);
        }
    }
    publish(&app);
    Ok(())
}

/// 正开着这一套的窗口时，网页上又点了它（多半换了片型）：把排着的那个取走，交给开着的窗口。
#[tauri::command]
fn px_pending_take(runtime: State<'_, Runtime>, slug: String) -> Option<Pending> {
    let mut queue = lock(&runtime.pending);
    let at = queue.iter().position(|q| matches!(q, Pending::Collection { slug: s, .. } if *s == slug))?;
    queue.remove(at)
}

#[tauri::command]
fn px_pending_next(runtime: State<'_, Runtime>) -> Option<Pending> {
    lock(&runtime.pending).pop_front()
}

#[tauri::command]
async fn px_skill_info(slug: String) -> Result<skills::Info, String> {
    skills::info(&slug).await
}

#[tauri::command]
async fn px_skills() -> Result<Vec<skills::Owned>, String> {
    blocking(skills::owned).await
}

#[tauri::command]
async fn px_skill_prepare(runtime: State<'_, Runtime>, slug: String) -> Result<Preview, String> {
    let core = runtime.core()?;
    let ready = skills::prepare(&slug).await?;
    let preview = ready.preview(|id| core.install(id).usable());
    *lock(&runtime.ready_skill) = Some(ready);
    Ok(preview)
}

/// 只能装刚刚校验过、给用户看过的那一个。
#[tauri::command]
async fn px_skill_commit(
    runtime: State<'_, Runtime>,
    slug: String,
    agents: Vec<AgentId>,
) -> Result<Vec<Installed>, String> {
    let ready = lock(&runtime.ready_skill)
        .take()
        .filter(|ready| ready.slug() == slug)
        .ok_or("SKILL_NOT_READY")?;
    blocking(move || {
        let done = ready.install(&agents);
        // 单独装的记下来：以后移除某个套件时，这个技能留着。
        if done.iter().any(|d| d.ok) {
            if let Err(error) = skills::choose(ready.slug()) {
                log::warn!("[PONTEX] 安装记录写不进去: {error}");
            }
        }
        done
    })
    .await
}

/// 打开工具箱后在后台调：本机的技能目录超过一天就换新。有变化返回 true，界面再取一次工具箱。
#[tauri::command]
async fn px_catalog_refresh() -> Result<bool, String> {
    Ok(catalog::refresh().await)
}

fn skill_agents(runtime: &State<'_, Runtime>) -> Result<Vec<AgentId>, String> {
    let core = runtime.core()?;
    let installed: Vec<AgentId> = core.snapshot().agents.iter().filter(|a| a.install.usable()).map(|a| a.id).collect();
    Ok(toolbox::AGENTS.into_iter().filter(|a| installed.contains(a)).collect())
}

fn listed(agents: &[AgentId]) -> Vec<toolbox::Skill> {
    let mut skills = toolbox::list(agents);
    toolbox::enrich(&mut skills, &catalog::load(), &skills::chosen());
    skills
}

/// 移除一套之前先问：哪些会移除，哪些留着（别的套件在用、您单独装的）。
#[tauri::command]
async fn px_collection_removal(runtime: State<'_, Runtime>, id: String) -> Result<collections::Removal, String> {
    let agents = skill_agents(&runtime)?;
    blocking(move || {
        let skills = listed(&agents);
        collections::removal(&skills, &collections::groups(&skills), &id)
    })
    .await?
}

/// 移除一套：移除的技能挪进备份文件夹，不直接删。
#[tauri::command]
async fn px_collection_remove(runtime: State<'_, Runtime>, id: String) -> Result<collections::Removal, String> {
    let agents = skill_agents(&runtime)?;
    let core = runtime.core()?;
    let _guard = core.op.lock().await;
    blocking(move || collections::remove(&listed(&agents), &id)).await?
}

/// 移除一个单独的技能（所有 Agent 里的都挪进备份文件夹）。
#[tauri::command]
async fn px_skill_delete(runtime: State<'_, Runtime>, dir: String) -> Result<(), String> {
    let core = runtime.core()?;
    let _guard = core.op.lock().await;
    blocking(move || toolbox::delete(&dir).map(|_| ())).await?
}

/// 合集的名字和成员：看过的直接用本机缓存，确认窗一打开就有内容。
#[tauri::command]
async fn px_collection_info(slug: String) -> Result<collections::Manifest, String> {
    collections::info(&slug).await
}

#[tauri::command]
async fn px_collection_prepare(runtime: State<'_, Runtime>, slug: String) -> Result<collections::Preview, String> {
    let core = runtime.core()?;
    let ready = collections::prepare(&slug).await?;
    // 预览要读每个 Agent 的技能目录，放到后台线程。
    let installed = move |id| core.install(id).usable();
    let (preview, ready) = blocking(move || (ready.preview(&installed), ready)).await?;
    *lock(&runtime.ready_collection) = Some(ready);
    Ok(preview)
}

/// 只能装刚刚校验过、给用户看过的那一份；`members` 必须是预览过的成员。
#[tauri::command]
async fn px_collection_commit(
    runtime: State<'_, Runtime>,
    slug: String,
    agents: Vec<AgentId>,
    members: Vec<String>,
) -> Result<Vec<collections::MemberResult>, String> {
    let ready = lock(&runtime.ready_collection)
        .take()
        .filter(|ready| ready.slug() == slug)
        .ok_or(collections::NOT_READY)?;
    blocking(move || ready.install(&agents, &members).map_err(str::to_string)).await?
}

/// 打开工具箱后在后台调：本机缓存超过一天的合集清单换新。有变化返回 true，界面再取一次工具箱。
#[tauri::command]
async fn px_collection_refresh(slugs: Vec<String>) -> Result<bool, String> {
    Ok(collections::refresh(slugs).await)
}

/// 整套启用 / 停用。
#[tauri::command]
async fn px_collection_toggle(runtime: State<'_, Runtime>, id: String, agent: AgentId, enabled: bool) -> Result<(), String> {
    let core = runtime.core()?;
    let installed: Vec<AgentId> = core.snapshot().agents.iter().filter(|a| a.install.usable()).map(|a| a.id).collect();
    blocking(move || {
        let agents: Vec<AgentId> = toolbox::AGENTS.into_iter().filter(|a| installed.contains(a)).collect();
        collections::toggle(&toolbox::list(&agents), &id, agent, enabled)
    })
    .await?
}

#[tauri::command]
async fn px_skill_remove(slug: String, agent: AgentId) -> Result<(), String> {
    blocking(move || skills::remove(&slug, agent)).await?
}

// ---------- 安装 ----------

fn report(app: &AppHandle, progress: Progress) {
    let runtime = app.state::<Runtime>();
    lock(&runtime.jobs.progress).insert(progress.agent, progress.clone());
    let _ = app.emit(EVENT_INSTALL, progress);
}

/// 这几个 Agent 的安装计划：版本、占用、装在哪、会不会改 shell 配置。
#[tauri::command]
async fn px_install_plan(agents: Vec<AgentId>) -> Result<Vec<Planned>, String> {
    let installer = Installer::system()?;
    // PATH 的结论对所有 Agent 一样，只问一次 shell。
    let path = installer.path_plan().await?;
    let each = agents.into_iter().map(|agent| {
        let (installer, path) = (&installer, path.clone());
        async move {
            let want_app = agent == AgentId::Codex && installer::app_supported() && super::agents::app_version().is_none();
            let (cli, app) = futures::future::join(installer.plan(agent, path), async {
                if want_app { Some(installer.app_plan().await) } else { None }
            })
            .await;
            let (plan, error) = match cli {
                Ok(plan) => (Some(plan), None),
                Err(error) => (None, Some(error)),
            };
            let (app, app_error) = match app {
                Some(Ok(plan)) => (Some(plan), None),
                Some(Err(error)) => (None, Some(error)),
                None => (None, None),
            };
            Planned { agent, plan, error, app, app_error }
        }
    });
    Ok(futures::future::join_all(each).await)
}

#[tauri::command]
async fn px_install(
    app: AppHandle,
    runtime: State<'_, Runtime>,
    agents: Vec<AgentId>,
    desktop: Option<bool>,
) -> Result<(), String> {
    let core = runtime.core()?;
    // Codex 装桌面版还是命令行：这一次点的为准。没点 Codex 就不动它（它可能正排着队装桌面版）。
    if agents.contains(&AgentId::Codex) && !lock(&runtime.jobs.queue).contains(&AgentId::Codex) {
        let mut wanted = lock(&runtime.jobs.app);
        wanted.remove(&AgentId::Codex);
        if desktop == Some(true) && installer::app_supported() {
            wanted.insert(AgentId::Codex);
        }
    }
    let mut queued = Vec::new();
    {
        let mut queue = lock(&runtime.jobs.queue);
        for id in agents {
            let busy = queue.contains(&id)
                || lock(&runtime.jobs.progress).get(&id).is_some_and(|p| {
                    !matches!(p.phase, Phase::Done | Phase::Failed)
                });
            // 只装没装的、只更新我们装的。界面可能过时，以这一刻的检测为准。
            let app = lock(&runtime.jobs.app).contains(&id);
            // 命令行已经装着、再要桌面版：只要桌面版还没装，也可以装
            let allowed = core.install(id) == super::agents::Install::Missing
                || core.update(id).is_some()
                || (app && super::agents::app_version().is_none());
            let can = installer::supported(id) || app;
            if !busy && allowed && can {
                queue.push_back(id);
                queued.push(id);
            }
        }
    }
    for id in queued {
        // 在这里点了安装，就是要用 PonteX：装好直接接入。更新已经装着的不算。
        if core.install(id) == super::agents::Install::Missing {
            core.expect(id);
        }
        report(&app, Progress::new(id, Phase::Queued));
    }
    if !runtime.jobs.running.swap(true, Ordering::SeqCst) {
        let app = app.clone();
        tauri::async_runtime::spawn(async move { work(&app, &core).await });
    }
    Ok(())
}

async fn work(app: &AppHandle, core: &Arc<Core>) {
    let runtime = app.state::<Runtime>();
    loop {
        let next = lock(&runtime.jobs.queue).pop_front();
        let Some(id) = next else { break };
        *lock(&runtime.jobs.current) = Some(id);
        runtime.jobs.cancel.store(false, Ordering::SeqCst);
        let result = install_one(app, &runtime, id).await;
        *lock(&runtime.jobs.current) = None;
        match result {
            Ok(version) => {
                core.set_update(id, None);
                log::info!("[PONTEX] 已安装 {} {version}", id.key());
            }
            Err(error) => {
                log::warn!("[PONTEX] 安装 {} 失败: {error}", id.key());
                report(app, Progress { error: Some(error), ..Progress::new(id, Phase::Failed) });
            }
        }
        // 装好一个就认一个：检测、接入、验证都在这里面。
        refresh_with(app, core, &[id]).await;
    }
    runtime.jobs.running.store(false, Ordering::SeqCst);
    // 收尾的瞬间又排进来的，接着做。
    if !lock(&runtime.jobs.queue).is_empty() && !runtime.jobs.running.swap(true, Ordering::SeqCst) {
        Box::pin(work(app, core)).await;
    }
}

async fn install_one(app: &AppHandle, runtime: &Runtime, id: AgentId) -> Result<String, String> {
    let installer = Installer::system()?;
    let handle = app.clone();
    if lock(&runtime.jobs.app).remove(&id) {
        // 桌面版装进系统的应用目录，不经过我们的 bin，也不改 PATH。
        let version = installer.install_app(&runtime.jobs.cancel, &move |p| report(&handle, p)).await?;
        // 在 Codex 那一行下面提醒一次：以后从 PonteX 打开（Windows 上桌面没有它的图标）。
        let core = runtime.core()?;
        core.set_prefs(Prefs { codex_app_hint: true, ..core.prefs() })?;
        return Ok(version);
    }
    let version = installer
        .install(id, &runtime.jobs.cancel, &move |p| report(&handle, p))
        .await?;
    // PATH 放在最后：前面任何一步失败都不会动用户的 shell 配置。
    let (bin, home) = (installer.layout.bin(), installer.home.clone());
    let done = blocking(move || {
        let plan = install_path::plan(&bin, &home);
        install_path::apply(&plan, &bin)
    })
    .await?;
    if let Err(error) = done {
        log::warn!("[PONTEX] 加入 PATH 失败: {error}");
    }
    Ok(version)
}

/// 用户自己去装（复制了镜像命令）：检测到装好就接入。
#[tauri::command]
fn px_expect(runtime: State<'_, Runtime>, agent: AgentId) -> Result<(), String> {
    let core = runtime.core()?;
    if !core.install(agent).usable() {
        core.expect(agent);
    }
    Ok(())
}

/// 只取消这一个；排在后面的照常装。
#[tauri::command]
fn px_install_cancel(app: AppHandle, runtime: State<'_, Runtime>, agent: AgentId) {
    let waiting = {
        let mut queue = lock(&runtime.jobs.queue);
        let before = queue.len();
        queue.retain(|id| *id != agent);
        queue.len() != before
    };
    if waiting {
        lock(&runtime.jobs.app).remove(&agent);
    }
    if waiting {
        report(&app, Progress {
            error: Some(installer::CANCELLED.into()),
            ..Progress::new(agent, Phase::Failed)
        });
    } else if *lock(&runtime.jobs.current) == Some(agent) {
        runtime.jobs.cancel.store(true, Ordering::SeqCst);
    }
}

#[tauri::command]
fn px_install_state(runtime: State<'_, Runtime>) -> Vec<Progress> {
    lock(&runtime.jobs.progress).values().cloned().collect()
}

/// 移除我们装的。先把它的配置还原，再删程序。
#[tauri::command]
async fn px_uninstall(app: AppHandle, runtime: State<'_, Runtime>, agent: AgentId) -> Result<(), String> {
    let core = runtime.core()?;
    {
        let _guard = core.op.lock().await;
        if *lock(&runtime.jobs.current) == Some(agent) {
            return Err("INSTALL_BUSY".into());
        }
        let worker = core.clone();
        blocking(move || {
            let installer = Installer::system()?;
            if installer.layout.managed(agent).is_none() {
                return Err(installer::EXISTS.to_string());
            }
            // 配置还原不了就不删程序：留着还能再试。
            if let Some(error) = worker.disconnect(Some(agent)).into_iter().find_map(|o| o.error) {
                return Err(error);
            }
            installer.uninstall(agent)
        })
        .await??;
    }
    lock(&runtime.jobs.progress).remove(&agent);
    refresh_with(&app, &core, &[agent]).await;
    Ok(())
}

// ---------- 窗口与生命周期 ----------

pub fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        #[cfg(target_os = "macos")]
        let _ = app.set_activation_policy(tauri::ActivationPolicy::Regular);
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// 链接进来：只记下 slug 并请出主窗口，其余一律忽略。
fn on_link(app: &AppHandle, raw: &str) {
    match links::parse(raw) {
        Some(link) => {
            let request = match link {
                Link::InstallSkill { slug } => Pending::Skill { slug },
                Link::InstallCollection { slug, genre } => Pending::Collection { slug, genre },
            };
            log::info!("[PONTEX] 收到安装请求: {request:?}");
            {
                let runtime = app.state::<Runtime>();
                enqueue(&mut lock(&runtime.pending), request);
            }
            show_main(app);
            let _ = app.emit(EVENT_SKILL, ());
        }
        // 只记「收到一个不认识的链接」：链接来自网页，不写进日志、不显示出来。
        None => {
            log::warn!("[PONTEX] 收到一个不认识的链接");
            show_main(app);
            let _ = app.emit(EVENT_LINK_UNKNOWN, ());
        }
    }
}

fn links_in(args: &[String]) -> Option<&String> {
    args.iter().find(|a| a.starts_with(&format!("{SCHEME}:")))
}

/// 数据库打不开的几种常见原因，界面据此说人话。
fn startup_code(detail: &str) -> &'static str {
    let detail = detail.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| detail.contains(w));
    if has(&["is locked", "database is busy"]) {
        "DB_LOCKED"
    } else if has(&["malformed", "not a database", "corrupt"]) {
        "DB_CORRUPT"
    } else if has(&["full", "no space"]) {
        "DB_FULL"
    } else if has(&["unable to open", "permission denied", "readonly", "read-only", "access is denied"]) {
        "DB_ACCESS"
    } else {
        "STARTUP"
    }
}

/// 后台循环：检测、接入、查新版。
fn run_core(app: &AppHandle, core: Arc<Core>) {
    autostart::by_default(&core);
    let (updater, updater_core) = (app.clone(), core.clone());
    let last_run_ok = core.begin_run();
    tauri::async_runtime::spawn(async move {
        // 上次没跑稳（可能是新版本有问题）：马上查更新，好尽快拿到修复版。
        let first = if last_run_ok { update::first_check() } else { Duration::from_secs(3) };
        tokio::time::sleep(first).await;
        updater_core.ran_ok_after_a_minute();
        loop {
            if updater_core.prefs().auto_update {
                self_update(&updater, &updater_core, false).await;
            }
            tokio::time::sleep(update::INTERVAL).await;
        }
    });
    if update::supported() {
        let (quiet_app, quiet_core) = (app.clone(), core.clone());
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(update::quiet_tick()).await;
                quiet_update(&quiet_app, &quiet_core).await;
            }
        });
        let installed_core = core.clone();
        std::thread::spawn(move || {
            // 上次安静地装时安装程序正忙：不算试过，过会儿再安静地装。
            if let Some((version, update::INSTALLER_BUSY)) = update::report_last_install() {
                if installed_core.quiet_update().as_deref() == Some(version.as_str()) {
                    let _ = installed_core.set_quiet_update(None);
                }
            }
            update::sweep_aside();
        });
    }
    // 终端里的 PATH 在后台重读一遍：用户改了 .zshrc、新装了 nvm，就再核对一次。
    let (shell_app, shell_core) = (app.clone(), core.clone());
    tauri::async_runtime::spawn(async move {
        let worker = shell_core.clone();
        if blocking(move || worker.refresh_shell_path()).await == Ok(true) {
            refresh(&shell_app, &shell_core).await;
        }
    });
    let handle = app.clone();
    // 取后台配置时带上 One 自己的版本号（不是上游引擎的）。
    media::remote::set_version(app.package_info().version.to_string());
    // 上次带中文打开的 Codex 还开着：重新连上，之后新开的窗口也是中文。
    codex_zh::resume(app);
    let history = core.clone();
    tauri::async_runtime::spawn(async move {
        {
            let _op = history.op.lock().await;
            let worker = history.clone();
            let _ = blocking(move || worker.refresh_gemini()).await;
        }
        align_codex(&history).await
    });
    tauri::async_runtime::spawn(async move {
        // 本机媒体 MCP 先起来，第一次检测就能把它配进 Agent。
        if let Some(media) = Media::start(core.clone()).await {
            let app = handle.clone();
            media.on_ask(move |project| {
                enqueue(&mut lock(&app.state::<Runtime>().pending), Pending::ApiKey { project });
                show_main(&app);
                let _ = app.emit(EVENT_SKILL, ());
            });
            let _ = handle.state::<Runtime>().media.set(media);
        }
        loop {
            refresh(&handle, &core).await;
            check_updates(&handle, &core, false).await;
            tokio::time::sleep(REFRESH).await;
        }
    });
}

fn start_core() -> Result<Arc<Core>, StartupError> {
    if let Some((found, supported)) = Engine::too_new() {
        return Err(StartupError {
            code: "DB_TOO_NEW",
            detail: format!("{found} > {supported}"),
        });
    }
    Engine::open()
        .map(|engine| Arc::new(Core::new(engine)))
        .map_err(|detail| {
            log::error!("[PONTEX] 启动失败: {detail}");
            StartupError { code: startup_code(&detail), detail }
        })
}

pub fn run() {
    // Windows 更新：让开的旧程序当安装监工（见 `update::supervise`），不起界面、不占单实例。
    if std::env::args().nth(1).as_deref() == Some(update::INSTALL_ARG) {
        std::process::exit(update::supervise());
    }
    // Agent 把 One 当作内置 MCP 启动：只做转发，不起界面、不占单实例。
    if let Some(which) = media::bridge::wanted(std::env::args()) {
        std::process::exit(media::bridge::run(which));
    }
    let dir = upstream::device_dir();
    let _ = std::fs::create_dir_all(&dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }

    tauri::Builder::default()
        // 必须是第一个插件。
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            match links_in(&args) {
                Some(link) => on_link(app, link),
                // 媒体 MCP 在后台唤起 One 时它已经开着：什么都不做，不弹窗口。
                None if args.iter().any(|arg| arg == autostart::HIDDEN) => {}
                None => show_main(app),
            }
        }))
        .plugin(
            tauri_plugin_log::Builder::default()
                .level(log::LevelFilter::Info)
                .clear_targets()
                .target(tauri_plugin_log::Target::new(
                    tauri_plugin_log::TargetKind::Folder {
                        path: diagnose::logs_dir(),
                        file_name: Some("pontex-one".into()),
                    },
                ))
                .max_file_size(2 << 20)
                .rotation_strategy(tauri_plugin_log::RotationStrategy::KeepOne)
                .build(),
        )
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_window_state::Builder::default().with_state_flags(
            tauri_plugin_window_state::StateFlags::POSITION | tauri_plugin_window_state::StateFlags::SIZE,
        ).build())
        .setup(|app| {
            let runtime = Runtime {
                core: RwLock::new(start_core()),
                pending: Mutex::default(),
                ready_skill: Mutex::default(),
                ready_collection: Mutex::default(),
                last_detect: Mutex::default(),
                last_update_check: Mutex::default(),
                last_model_check: Mutex::default(),
                manifest_listed: AtomicBool::new(false),
                hidden_since: Mutex::new(None),
                jobs: Jobs::default(),
                media: OnceLock::new(),
            };
            let core = runtime.started().ok();
            app.manage(runtime);
            log::info!(
                "[PONTEX] PonteX One {} · CC Switch {} · {}",
                app.package_info().version,
                upstream::VERSION,
                api_origin()
            );

            let handle = app.handle().clone();
            {
                use tauri_plugin_deep_link::DeepLinkExt;
                // 开发构建和 Linux 没有安装器替我们注册协议。
                #[cfg(any(target_os = "linux", all(debug_assertions, windows)))]
                let _ = app.deep_link().register_all();
                let on_open = handle.clone();
                app.deep_link().on_open_url(move |event| {
                    for url in event.urls() {
                        on_link(&on_open, url.as_str());
                    }
                });
                let args: Vec<String> = std::env::args().collect();
                if let Some(link) = links_in(&args) {
                    on_link(&handle, link);
                }
            }

            tray::create(&handle)?;
            if let Some(window) = handle.get_webview_window("main") {
                frame::prepare(&window);
            }
            if let Some(core) = &core {
                paint_window(&handle, &core.prefs());
            }
            publish(&handle);
            // 开机自启、媒体 MCP 在后台唤起、后台安静更新后的重开：都只留在菜单栏 / 托盘里。
            let relaunched = update::take_relaunch_hidden();
            if relaunched {
                log::info!("[PONTEX] 安静更新后重开，只留在菜单栏 / 托盘里");
            }
            let hidden = relaunched || std::env::args().any(|a| a == autostart::HIDDEN);
            if hidden {
                // 开机自启只留菜单栏图标，Dock 里不出现。
                #[cfg(target_os = "macos")]
                let _ = handle.set_activation_policy(tauri::ActivationPolicy::Accessory);
            } else {
                show_main(&handle);
            }
            if let Ok(installer) = Installer::system() {
                std::thread::spawn(move || {
                    installer.layout.sweep();
                    installer.refresh_shims();
                });
            }
            if let Some(core) = core {
                run_core(&handle, core);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // 顶栏里的窗口按钮（Windows）跟着变：最大化 ↔ 向下还原，后台时图标变淡。
            match event {
                WindowEvent::Resized(_) => {
                    if let Ok(maximized) = window.is_maximized() {
                        if WAS_MAXIMIZED.swap(maximized, Ordering::Relaxed) != maximized {
                            let _ = window.emit(frame::EVENT_MAXIMIZED, maximized);
                        }
                    }
                }
                WindowEvent::Focused(focused) => {
                    let _ = window.emit(frame::EVENT_FOCUSED, *focused);
                }
                _ => {}
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                let app = window.app_handle();
                let to_tray = app
                    .state::<Runtime>()
                    .started()
                    .is_ok_and(|core| core.prefs().close_to_tray);
                api.prevent_close();
                if to_tray {
                    let _ = window.hide();
                    #[cfg(target_os = "macos")]
                    let _ = app.set_activation_policy(tauri::ActivationPolicy::Accessory);
                } else {
                    app.exit(0);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            frame::px_window,
            frame::px_snap_zone,
            px_snapshot,
            px_refresh,
            px_check_key,
            px_connect,
            px_switch,
            px_set_model,
            px_verify,
            px_disconnect,
            px_set_prefs,
            px_autostart,
            px_open,
            px_open_codex,
            px_codex_reopen,
            px_diagnose,
            px_retry,
            px_pending_next,
            px_collection_info,
            px_collection_prepare,
            px_collection_commit,
            px_collection_refresh,
            px_collection_toggle,
            px_collection_removal,
            px_collection_remove,
            px_catalog_refresh,
            px_skill_delete,
            px_skill_info,
            px_skills,
            px_skill_prepare,
            px_skill_commit,
            px_skill_remove,
            px_install_plan,
            px_install,
            px_expect,
            px_install_cancel,
            px_install_state,
            px_uninstall,
            px_folders,
            px_launch,
            px_new_folder,
            px_pick_folder,
            px_forget_folder,
            px_restore_folder,
            px_toolbox,
            px_toolbox_cached,
            px_skill_toggle,
            px_mcp_toggle,
            px_mcp_save,
            px_mcp_delete,
            px_mcp_check,
            px_media_abilities,
            px_media_choices,
            px_media_pin,
            px_api_asking,
            px_api_fill,
            px_api_later,
            px_pending_take,
            px_mcp_runtimes,
            px_clipboard_text,
            px_update_check,
            px_update_install,
        ])
        .build(tauri::generate_context!())
        .expect("PonteX One failed to start")
        .run(|app, event| match event {
            tauri::RunEvent::Exit => {
                upstream::settle();
                // macOS：退出时把下好的新版装上，下次打开就是新版。
                let auto = app.state::<Runtime>().started().is_ok_and(|core| core.prefs().auto_update);
                if auto {
                    update::install_on_exit();
                }
            }
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => show_main(app),
            _ => {
                let _ = app;
            }
        });
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    fn set(slug: &str, genre: Option<&str>) -> Pending {
        Pending::Collection { slug: slug.into(), genre: genre.map(Into::into) }
    }

    #[test]
    fn another_genre_of_the_same_suite_only_changes_the_genre() {
        let mut queue = VecDeque::new();
        enqueue(&mut queue, set("video-edit", Some("vlog")));
        enqueue(&mut queue, Pending::Skill { slug: "brandkit".into() });
        enqueue(&mut queue, set("video-edit", Some("talking-head")));
        enqueue(&mut queue, set("video-edit", Some("talking-head")));
        enqueue(&mut queue, set("ai-drama", None));
        // 一套一个窗口，片型是最后点的那种；排队顺序不变。
        assert_eq!(queue, [set("video-edit", Some("talking-head")), Pending::Skill { slug: "brandkit".into() }, set("ai-drama", None)]);
    }
}

#[cfg(test)]
mod toolbox_cache_tests {
    use super::*;

    #[test]
    fn the_remembered_toolbox_never_holds_mcp_settings() {
        let toolbox = Toolbox {
            skills: Vec::new(),
            skill_agents: vec![AgentId::ClaudeCode],
            mcps: vec![upstream::Mcp {
                id: "github".into(),
                name: "GitHub".into(),
                server: serde_json::json!({
                    "command": "npx",
                    "args": ["server", "--token", "ghp_secret_in_args"],
                    "env": {"GITHUB_TOKEN": "ghp_secret_in_env"},
                    "url": "https://example.com/mcp?key=secret_in_url",
                }),
                on: vec![AgentId::ClaudeCode],
            }],
            mcp_agents: vec![AgentId::ClaudeCode],
            imported: 3,
            groups: Vec::new(),
            categories: Vec::new(),
        };
        let saved = toolbox_snapshot(&toolbox).unwrap();
        let text = saved.to_string();
        assert!(!text.contains("secret"), "MCP 的令牌不能落进这个文件：{text}");
        assert_eq!(saved["mcps"], serde_json::json!([]));
        assert_eq!(saved["partial"], serde_json::json!(true));
        assert_eq!(saved["imported"], serde_json::json!(0), "「新读进来几个」只在真的读的那次说");
        assert_eq!(saved["mcp_agents"], serde_json::json!(["claude-code"]));
    }
}
