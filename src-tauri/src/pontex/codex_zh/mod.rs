//! Codex 桌面版的中文界面。
//!
//! Codex 自带完整的简体中文，但只在 OpenAI 实验服务下发 `enable_i18n = true` 时才用（国内连不上，一直是英文）。
//! 从 One 打开 Codex 时：
//! 1. 在 Codex 自己的设置里把界面语言设成中文（`~/.codex/config.toml` 的 `[desktop] localeOverride`，
//!    和用户在 Codex「设置 → 应用语言」里选的是同一项；菜单栏只看它）；
//! 2. 带一个随机的本机调试端口打开 Codex，在页面跑起来之前放进 `inject.js`，把那个开关当作开（见 `cdp`）。
//!
//! 打开的就是用户装着的那个原版 Codex：macOS 先验 OpenAI 的签名（被改过的一律不碰，照原样打开），
//! Windows 按商店包的应用 ID 激活（包由 Windows 验过商店签名）。不改 Codex 的文件，不碰账号和 Key，
//! 只动 Codex 自己的 `config.toml` 里界面语言这一项。用户直接点 Codex 图标打开的，照旧是英文。

mod cdp;
mod ws;

use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use toml_edit::{DocumentMut, Item, Table};

use super::app::Runtime;
use super::core::Core;
use super::upstream;

const SCRIPT: &str = include_str!("inject.js");
/// 后台用来远程关掉这项功能的开关名（`/v1/one/config` 的 `features`，写 `false` 才关）。
const FEATURE: &str = "codex_zh";
const LOCALE: &str = "zh-CN";
/// 告诉界面的事件：这一版 Codex 用不了中文界面。
pub const EVENT: &str = "px://codex-zh";
/// 请 Codex 退出后最多等多久：它有进行中的任务时会先问用户，给用户留出决定的时间。
const QUIT_WAIT: Duration = Duration::from_secs(60);

/// 由 One 带中文打开、还开着的那个 Codex 的调试端口（0 = 没有）。
static OURS: AtomicU16 = AtomicU16::new(0);
/// 最近一次由 One 带端口启动的时刻：刚点了「打开」、Codex 还在启动（端口还没起来）时再点一次，也算是我们的。
static LAUNCHED: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
const STARTING: Duration = Duration::from_secs(30);
/// 已经说过「这次没有切换中文」的那个 Codex（主进程号）：同一个开着的 Codex 只说一次，再点「打开」只把它叫到前面。
static TOLD: AtomicU32 = AtomicU32::new(0);
/// 打开、重开一次只做一个：两个入口几乎同时点，不能各带一个端口启动两次（第二个会被 Codex 的单实例转给第一个，
/// 记下的端口就错了，之后会误报「已在运行，还是英文」）。
static OPENING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 打开 Codex 的结果，界面据此决定说什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Opened {
    /// 用中文界面打开了（或者已经开着的就是我们带中文打开的）。
    Chinese,
    /// Codex 已经开着、不是从 One 带中文打开的：这次只是把它叫到前面，没有切换中文。同一个开着的 Codex 只返回一次。
    AlreadyOpen,
    /// 照原样打开：没勾、One 是英文界面、后台关了，或者装着的 Codex 不是原版（签名对不上）。
    Plain,
}

/// 这次打开要不要用中文界面。
fn wanted(app: &AppHandle, core: &Core) -> bool {
    let prefs = core.prefs();
    if !prefs.codex_zh || !super::app::chinese(&prefs) {
        return false;
    }
    if app.state::<Runtime>().media().is_some_and(|m| m.switched_off(FEATURE)) {
        log::info!("[PONTEX] Codex 中文界面：后台已关闭");
        return false;
    }
    !chose_other_language()
}

/// Codex 桌面版开着没有。
pub async fn is_open() -> bool {
    matches!(blocking(platform::running).await, Ok(Some(_)))
}

/// 从 One 打开 Codex 桌面版（「打开 Codex」和 Agent 那一行的「打开」都走这里）。
pub async fn open(app: &AppHandle) -> Result<Opened, String> {
    let _one = OPENING.lock().await;
    let core = app.state::<Runtime>().core()?;
    if !wanted(app, &core) {
        blocking(super::installer::desktop::open).await??;
        return Ok(Opened::Plain);
    }
    if let Some(pid) = blocking(platform::running).await? {
        let ours = ours().await || reconnect(app, &core).await;
        blocking(super::installer::desktop::open).await??;
        return Ok(match ours {
            true => Opened::Chinese,
            false if TOLD.swap(pid, Ordering::SeqCst) == pid => Opened::Plain,
            false => Opened::AlreadyOpen,
        });
    }
    let Some(native) = blocking(platform::genuine).await? else {
        blocking(super::installer::desktop::open).await??;
        return Ok(Opened::Plain);
    };
    {
        // 和接入、媒体 MCP 写同一个文件：拿同一把锁。
        let _op = core.op.lock().await;
        if let Err(e) = set_locale(&core) {
            // 写不进去（文件坏了等）照样打开：中文系统上 Codex 本来就按系统语言选中文。
            log::warn!("[PONTEX] Codex 中文界面：语言没写进去：{e}");
        }
    }
    let port = free_port()?;
    OURS.store(port, Ordering::SeqCst);
    *LAUNCHED.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
    if let Err(e) = blocking(move || platform::launch(&native, port)).await? {
        // 带端口打不开（比如 Windows 的激活接口超时）：照平常的方式打开，Codex 一定要能打开，中文是锦上添花。
        log::warn!("[PONTEX] Codex 中文界面：带端口打开失败，改为照原样打开：{e}");
        OURS.store(0, Ordering::SeqCst);
        *LAUNCHED.lock().unwrap_or_else(|e| e.into_inner()) = None;
        blocking(super::installer::desktop::open).await??;
        return Ok(Opened::Plain);
    }
    let _ = core.edit_codex_zh(|s| s.port = Some(port));
    watch(app.clone(), port, true);
    Ok(Opened::Chinese)
}

/// Codex 已经开着（英文）：请它退出（有进行中的任务时它自己会问用户），退出后带中文重新打开。
/// 用户在 Codex 里选了不退出，就什么都不做。只有 macOS 能这样请它退出。
/// 等它退出时不占着「打开」：用户在 Codex 的确认框里选了不退出，再点「打开」也不会干等。
pub async fn reopen(app: &AppHandle) -> Result<Opened, String> {
    if !blocking(platform::quit).await?? {
        return open(app).await;
    }
    let until = tokio::time::Instant::now() + QUIT_WAIT;
    while tokio::time::Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(300)).await;
        if blocking(platform::running).await?.is_none() {
            // 让它把自己的单实例锁放干净再开。
            tokio::time::sleep(Duration::from_millis(500)).await;
            return open(app).await;
        }
    }
    Ok(Opened::AlreadyOpen)
}

/// 开着的这个 Codex 是不是 One 带中文打开的：刚启动、还在起来的路上，或者它的调试端口确实在答话。
/// 用户退出后又直接点图标打开的（没有端口），不算。
async fn ours() -> bool {
    let port = OURS.load(Ordering::SeqCst);
    if port == 0 {
        return false;
    }
    let starting = LAUNCHED.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|at| at.elapsed() < STARTING);
    starting || cdp::codex_at(port).await.is_some()
}

/// 开着的 Codex 是不是 One 上次带中文打开的（One 重启过、还没来得及连上）：端口确实是 Codex 才算，是就接着守。
/// 这个端口已经有人在守（或在等它重启回来）就不再开第二个。
async fn reconnect(app: &AppHandle, core: &Core) -> bool {
    let Some(port) = core.codex_zh_state().port else { return false };
    if cdp::codex_at(port).await.is_none() {
        return false;
    }
    if OURS.swap(port, Ordering::SeqCst) != port {
        watch(app.clone(), port, false);
    }
    true
}

/// One 启动时：上次带中文打开的 Codex 还开着，就重新连上它（One 退出期间新开的窗口才能也是中文）；
/// 顺手在后台验一次 Codex 的签名，第一次点「打开」就不用等。
pub fn resume(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let Ok(core) = app.state::<Runtime>().core() else { return };
        if wanted(&app, &core) {
            let _ = blocking(platform::genuine).await;
        }
        reconnect(&app, &core).await;
    });
}

/// 取消勾选：把 One 改过的界面语言改回去（之后用户自己改过的不动）。
pub async fn forget(core: &Core) -> Result<(), String> {
    let _op = core.op.lock().await;
    restore_locale(core)
}

/// 连上并一直守着，到 Codex 退出为止；自检说这一版不行就记下来、告诉界面。
fn watch(app: AppHandle, port: u16, fresh: bool) {
    tauri::async_runtime::spawn(async move {
        keep(&app, port, fresh).await;
        let _ = OURS.compare_exchange(port, 0, Ordering::SeqCst, Ordering::SeqCst);
    });
}

async fn keep(app: &AppHandle, port: u16, fresh: bool) {
    // 刚打开的 Codex 要一会儿才开始听端口（更新后第一次打开，系统还要先验一遍，可能要几十秒）：最多等两分钟。
    // 等不到不下「不支持」的结论，免得误报。
    let mut wait = Duration::from_secs(120);
    let mut fresh = fresh;
    loop {
        if !port_up(port, wait).await {
            if fresh {
                log::warn!("[PONTEX] Codex 中文界面：调试端口 {port} 没起来");
            }
            return;
        }
        let reporter = app.clone();
        let result = cdp::guard(port, fresh, SCRIPT, move |report| {
            log::info!("[PONTEX] Codex 中文界面自检：{report:?}");
            if report == cdp::Report::Unsupported {
                unsupported(&reporter);
            }
        })
        .await;
        if let Err(e) = result {
            log::info!("[PONTEX] Codex 中文界面：和 Codex 的连接断了：{e}");
        }
        // Codex 自己重启（自动更新、在它的设置里改了语言）时，带着原来的启动参数、也就是同一个端口回来：
        // 再等它一会儿，回来了就接着守（连上时主界面已经开了就重载一次，见 `cdp`）。真退出了就到此为止。
        wait = Duration::from_secs(30);
        fresh = true;
    }
}

/// 端口在 `wait` 之内有没有出现 Codex 的调试服务。每 200 毫秒看一次。
async fn port_up(port: u16, wait: Duration) -> bool {
    let until = tokio::time::Instant::now() + wait;
    loop {
        if cdp::get(port, "/json/version").await.is_ok() {
            return true;
        }
        if tokio::time::Instant::now() > until {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// 这一版 Codex 用不了：告诉界面，同一版只说一次。下次照样试（自检万一误判，也不会就此关掉）。
fn unsupported(app: &AppHandle) {
    let version = super::installer::desktop::installed();
    if let Ok(core) = app.state::<Runtime>().core() {
        if core.codex_zh_state().unsupported == version && version.is_some() {
            return;
        }
        let _ = core.edit_codex_zh(|s| s.unsupported = version);
    }
    let _ = app.emit(EVENT, "unsupported");
}

fn free_port() -> Result<u16, String> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
    listener.local_addr().map(|a| a.port()).map_err(|e| e.to_string())
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| e.to_string())
}

// ---------- 界面语言（Codex 的 config.toml） ----------

/// 用户在 Codex 设置里没选过语言（自动检测）时，替他选上中文；选过的（英文、日文……）一律以 Codex 里的为准，不动。
fn set_locale(core: &Core) -> Result<(), String> {
    let path = upstream::codex_config();
    let wrote = core.touch_codex_config(|| {
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let Some(next) = with_chinese(&text)? else { return Ok(false) };
        upstream::write_private(&path, next.as_bytes())?;
        Ok(true)
    })?;
    if wrote && !core.codex_zh_state().wrote {
        core.edit_codex_zh(|s| s.wrote = true)?;
    }
    Ok(())
}

/// 取消勾选：语言还是我们写的中文，就删掉这一项（回到 Codex 的自动检测）；用户之后自己选过别的就不动。
fn restore_locale(core: &Core) -> Result<(), String> {
    if !core.codex_zh_state().wrote {
        return Ok(());
    }
    let path = upstream::codex_config();
    core.touch_codex_config(|| {
        let Ok(text) = std::fs::read_to_string(&path) else { return Ok(false) };
        let Some(next) = without_ours(&text)? else { return Ok(false) };
        upstream::write_private(&path, next.as_bytes())?;
        Ok(true)
    })?;
    core.edit_codex_zh(|s| s.wrote = false)
}

/// Codex 设置里的界面语言没选过（没有这一项，或者是空的，即 Codex 的「自动检测」）才填上中文，返回新内容；
/// 选过任何语言都不动，返回 `None`。只加这一项，别的原样。
fn with_chinese(text: &str) -> Result<Option<String>, String> {
    let mut doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| e.to_string())?;
    if chosen(&doc).is_some() {
        return Ok(None);
    }
    let desktop = doc.entry("desktop").or_insert_with(|| Item::Table(Table::new()));
    let table = desktop.as_table_like_mut().ok_or("[desktop] is not a table")?;
    table.insert("localeOverride", toml_edit::value(LOCALE));
    Ok(Some(doc.to_string()))
}

/// 还原：现在还是我们写的 `zh-CN` 才删掉这一项（`[desktop]` 因此空了也删掉）；用户之后自己改过就不动，返回 `None`。
fn without_ours(text: &str) -> Result<Option<String>, String> {
    let mut doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| e.to_string())?;
    if locale_of(&doc).as_deref() != Some(LOCALE) {
        return Ok(None);
    }
    let Some(table) = doc.get_mut("desktop").and_then(Item::as_table_like_mut) else { return Ok(None) };
    table.remove("localeOverride");
    if table.is_empty() {
        doc.remove("desktop");
    }
    Ok(Some(doc.to_string()))
}

/// 用户在 Codex 里选定的界面语言（空的等于没选）。
fn chosen(doc: &DocumentMut) -> Option<String> {
    locale_of(doc).filter(|l| !l.trim().is_empty())
}

/// 用户在 Codex 设置里选了中文以外的语言：以 Codex 为准，One 照平常打开，不注入、不提示。
/// 读不到、写坏了都当没选（照常处理，写坏的文件后面 `set_locale` 也不碰）。
fn chose_other_language() -> bool {
    std::fs::read_to_string(upstream::codex_config()).is_ok_and(|text| other_language(&text))
}

fn other_language(text: &str) -> bool {
    text.parse::<DocumentMut>().is_ok_and(|doc| chosen(&doc).is_some_and(|l| !l.to_lowercase().starts_with("zh")))
}

fn locale_of(doc: &DocumentMut) -> Option<String> {
    doc.get("desktop")?.get("localeOverride")?.as_str().map(str::to_string)
}

// ---------- 平台 ----------

/// 一组同一程序的进程（进程号，父进程号）里的主进程：父进程不在这一组里的那个。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn main_process(found: &[(u32, u32)]) -> Option<u32> {
    found.iter().find(|(_, parent)| !found.iter().any(|(pid, _)| pid == parent)).map(|(pid, _)| *pid)
}

/// Windows：这个进程映像是不是 Codex 主程序（不是包里的后台服务、命令行工具）。`family` 是小写的包名。
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn windows_main(image: &str, family: &str) -> bool {
    let image = image.to_lowercase();
    image.contains(&format!("\\windowsapps\\{family}_")) && image.ends_with("\\app\\chatgpt.exe")
}

#[cfg(target_os = "macos")]
mod platform {
    use std::path::{Path, PathBuf};

    use objc2_app_kit::NSRunningApplication;
    use objc2_foundation::NSString;

    use super::super::installer::desktop::BUNDLE_ID;

    /// 装着的、OpenAI 签名完好的那份 Codex。
    pub fn genuine() -> Option<PathBuf> {
        super::super::installer::desktop::genuine()
    }

    fn apps() -> objc2::rc::Retained<objc2_foundation::NSArray<NSRunningApplication>> {
        NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(BUNDLE_ID))
    }

    /// 开着的 Codex 的主进程号。在后台线程里调 AppKit：包一层 autoreleasepool，临时对象当场释放。
    pub fn running() -> Option<u32> {
        // `processIdentifier` 在这个工程打开的 objc2-app-kit 功能里没有导出：直接发消息，不为它改依赖。
        objc2::rc::autoreleasepool(|_| {
            apps().iter().find(|app| !app.isTerminated()).map(|app| {
                let pid: i32 = unsafe { objc2::msg_send![&*app, processIdentifier] };
                pid as u32
            })
        })
    }

    /// 和在 Codex 里按 ⌘Q 一样：有进行中的任务时 Codex 会先问用户。不需要「控制其他 App」的授权。
    pub fn quit() -> Result<bool, String> {
        Ok(objc2::rc::autoreleasepool(|_| apps().iter().fold(false, |asked, app| app.terminate() | asked)))
    }

    /// 经系统打开刚验过的那一份（和平时点图标一样），只多一个本机调试端口。
    pub fn launch(app: &Path, port: u16) -> Result<(), String> {
        let status = std::process::Command::new("/usr/bin/open")
            .arg("-a")
            .arg(app)
            .args(["--args", &format!("--remote-debugging-port={port}")])
            .status()
            .map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err(super::super::installer::MISSING.into())
        }
    }
}

#[cfg(target_os = "windows")]
mod platform {
    //! 商店版（MSIX）的 Codex 只能按应用 ID 激活，带参数要走 `IApplicationActivationManager`（资源管理器那条路传不了参数）。
    //! 用到的 `windows` 功能（Win32_UI_Shell、Win32_System_Com、ToolHelp、Threading）由 tao / wry / process-wrap 打开，
    //! 不另改 Cargo.toml；哪天它们不再打开，这里会编不过，不会悄悄出错。
    use std::time::Duration;

    use windows::core::{HSTRING, PWSTR};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::Shell::{ApplicationActivationManager, IApplicationActivationManager, AO_NONE};

    use super::super::installer::desktop::FAMILY;

    /// Codex 主程序（`…\WindowsApps\OpenAI.Codex_…\app\ChatGPT.exe`，它的子进程也是这个文件）在不在跑。
    /// 只认主程序：包里的后台安全服务、别的账户的进程（打不开）都不算，不然会一直误报「已在运行」。
    /// 关掉 Codex 窗口它并不退出（Windows 上收进任务栏右下角），这时也算在跑。
    /// 返回主进程号：子进程（渲染、GPU）也是同一个文件，父进程不在其中的那个才是主进程。
    pub fn running() -> Option<u32> {
        let family = FAMILY.split('_').next().unwrap_or("OpenAI.Codex").to_lowercase();
        let mut found: Vec<(u32, u32)> = Vec::new();
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
            let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
            while more {
                if let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, entry.th32ProcessID) {
                    let mut buf = [0u16; 1024];
                    let mut len = buf.len() as u32;
                    if QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok()
                        && super::windows_main(&String::from_utf16_lossy(&buf[..len as usize]), &family)
                    {
                        found.push((entry.th32ProcessID, entry.th32ParentProcessID));
                    }
                    let _ = CloseHandle(process);
                }
                more = Process32NextW(snapshot, &mut entry).is_ok();
            }
            let _ = CloseHandle(snapshot);
        }
        super::main_process(&found)
    }

    /// 商店包由 Windows 验过签名、按包身份激活，装着就是原版。
    pub fn genuine() -> Option<()> {
        super::super::installer::desktop::installed().map(|_| ())
    }

    /// Windows 上没有能从外面请 Codex 正常退出的办法（关窗口可能只是收进托盘）：不代劳。
    pub fn quit() -> Result<bool, String> {
        Ok(false)
    }

    /// 按应用 ID 带参数激活。这个调用偶尔会卡住（残留的「已挂起」Codex 进程），最多等 20 秒。
    pub fn launch(_: &(), port: u16) -> Result<(), String> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let done = CoCreateInstance::<_, IApplicationActivationManager>(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)
                    .and_then(|manager| {
                        manager.ActivateApplication(
                            &HSTRING::from(format!("{FAMILY}!App")),
                            &HSTRING::from(format!("--remote-debugging-port={port}")),
                            AO_NONE,
                        )
                    })
                    .map(|_| ())
                    .map_err(|e| e.to_string());
                CoUninitialize();
                done
            };
            let _ = tx.send(result);
        });
        rx.recv_timeout(Duration::from_secs(20)).map_err(|_| "ACTIVATE_TIMEOUT".to_string())?
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod platform {
    pub fn running() -> Option<u32> {
        None
    }
    pub fn quit() -> Result<bool, String> {
        Ok(false)
    }
    pub fn genuine() -> Option<()> {
        None
    }
    pub fn launch(_: &(), _port: u16) -> Result<(), String> {
        Err(super::super::installer::UNSUPPORTED.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真机（只在 CI 上跑）：用 One 正式的打开路径（macOS 验过 OpenAI 签名后 `open -a`，Windows 按应用 ID 激活）
    /// 带中文打开刚装好的 Codex，等自检说「成了」（开关读到了、页面语言是中文），然后关掉。
    /// 会改这台机器的 `~/.codex`，所以还要 `PONTEX_CODEX_ZH_E2E=1`。
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[tokio::test]
    #[ignore = "真机：会改 ~/.codex、打开 Codex 桌面版，只在 CI 上跑"]
    async fn real_codex_opens_in_chinese() {
        use std::time::Instant;
        assert_eq!(std::env::var("PONTEX_CODEX_ZH_E2E").as_deref(), Ok("1"), "会改这台机器的 ~/.codex：只在 CI 上跑");
        let native = platform::genuine().expect("没装 Codex 桌面版，或不是 OpenAI 原版");
        assert!(platform::running().is_none(), "Codex 已经开着");
        // 和 PonteX 写的一样走自定义服务商（不停在 ChatGPT 登录页）；不发消息，地址和 Key 用不上。
        let config = upstream::codex_config();
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let base = "model_provider = \"custom\"\nmodel = \"openai/gpt-6.3-astra\"\n\n[model_providers.custom]\nname = \"PonteX\"\n\
                    base_url = \"http://127.0.0.1:9/v1\"\nwire_api = \"responses\"\nexperimental_bearer_token = \"px-e2e-key\"\n";
        std::fs::write(&config, with_chinese(base).unwrap().unwrap()).unwrap();
        std::fs::write(config.with_file_name("auth.json"), r#"{"OPENAI_API_KEY":"px-e2e-placeholder"}"#).unwrap();

        let port = free_port().unwrap();
        let started = Instant::now();
        platform::launch(&native, port).expect("带调试端口打开失败");
        while cdp::get(port, "/json/version").await.is_err() {
            assert!(started.elapsed() < Duration::from_secs(90), "调试端口一直没起来");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        println!("== 调试端口 {:?}", started.elapsed());
        let (tx, rx) = tokio::sync::oneshot::channel();
        let held = tokio::spawn(cdp::guard(port, true, SCRIPT, move |report| {
            let _ = tx.send(report);
        }));
        let report = tokio::time::timeout(Duration::from_secs(150), rx).await;
        let pid = platform::running();
        println!("== 自检 {report:?}，用时 {:?}，主进程 {pid:?}", started.elapsed());
        #[cfg(target_os = "macos")]
        let _ = platform::quit();
        #[cfg(target_os = "windows")]
        if let Some(pid) = pid {
            let _ = std::process::Command::new("taskkill").args(["/F", "/T", "/PID", &pid.to_string()]).status();
        }
        held.abort();
        assert_eq!(report.expect("自检超时").unwrap(), cdp::Report::Working);
    }

    #[test]
    fn fills_in_chinese_only_when_no_language_was_chosen_and_keeps_everything_else() {
        let text = "# 我的设置\nmodel = \"gpt-6.2-sol\"   # 主模型\n\n[desktop]\nselected-avatar-id = \"rocky\"\n\n[mcp_servers.x]\ncommand = \"npx\"\n";
        let next = with_chinese(text).unwrap().unwrap();
        assert_eq!(locale_of(&next.parse().unwrap()).as_deref(), Some("zh-CN"));
        assert!(next.starts_with("# 我的设置\nmodel = \"gpt-6.2-sol\"   # 主模型\n"));
        assert!(next.contains("selected-avatar-id = \"rocky\"") && next.contains("[mcp_servers.x]"));
        // 没有 [desktop]、文件还不存在、空值（Codex 的「自动检测」）：都填上。
        assert!(with_chinese("model = \"m\"\n").unwrap().unwrap().starts_with("model = \"m\"\n"));
        assert!(with_chinese("").unwrap().is_some());
        assert!(with_chinese("[desktop]\nlocaleOverride = \"\"\n").unwrap().is_some());
        // 写坏的文件不碰。
        assert!(with_chinese("model = \n[[").is_err());
    }

    #[test]
    fn a_language_the_user_chose_in_codex_is_never_changed() {
        for chosen in ["en-US", "ja-JP", "zh-TW", "zh-CN"] {
            assert_eq!(with_chinese(&format!("[desktop]\nlocaleOverride = \"{chosen}\"\n")).unwrap(), None, "{chosen}");
        }
    }

    #[test]
    fn only_a_non_chinese_choice_in_codex_means_hands_off() {
        assert!(other_language("[desktop]\nlocaleOverride = \"en-US\"\n"));
        assert!(other_language("[desktop]\nlocaleOverride = \"ja-JP\"\n"));
        for text in ["", "model = \"m\"\n", "[desktop]\nlocaleOverride = \"\"\n", "[desktop]\nlocaleOverride = \"zh-TW\"\n", "[desktop]\nlocaleOverride = \"zh-CN\"\n", "model = \n[["] {
            assert!(!other_language(text), "{text}");
        }
    }

    #[test]
    fn restoring_puts_back_exactly_what_was_there() {
        for original in ["model = \"m\"\n", "[desktop]\nselected-avatar-id = \"rocky\"\n", "model = \"m\"\n\n[desktop]\nx = 1\n"] {
            let ours = with_chinese(original).unwrap().unwrap();
            assert_eq!(without_ours(&ours).unwrap().as_deref(), Some(original));
        }
    }

    #[test]
    fn restoring_leaves_a_language_the_user_picked_afterwards() {
        let ours = with_chinese("model = \"m\"\n").unwrap().unwrap();
        assert_eq!(without_ours(&ours.replace("zh-CN", "ja-JP")).unwrap(), None);
    }

    #[test]
    fn on_windows_only_the_codex_main_program_counts_as_running() {
        let family = "openai.codex";
        assert!(windows_main(r"C:\Program Files\WindowsApps\OpenAI.Codex_26.1215.41732.0_x64__2p2nqsd0c76g0\app\ChatGPT.exe", family));
        assert!(!windows_main(r"C:\Program Files\WindowsApps\OpenAI.Codex_26.1215.41732.0_x64__2p2nqsd0c76g0\app\resources\codex.exe", family));
        assert!(!windows_main(r"C:\Program Files\WindowsApps\OpenAI.Codex_26.1215.41732.0_x64__2p2nqsd0c76g0\service\codex-service.exe", family));
        assert!(!windows_main(r"C:\Users\me\AppData\Local\ChatGPT\app\ChatGPT.exe", family));
        assert!(!windows_main(r"C:\Program Files\WindowsApps\OpenAI.ChatGPT-Desktop_1.0.0.0_x64__2p2nqsd0c76g0\app\ChatGPT.exe", family));
    }

    /// `processIdentifier` 是直接发消息拿的：签名写错要到运行时才炸。拿一直开着的「访达」验一遍
    /// （测试进程自己不是 App，系统给的是 -1，验不出来）。
    #[cfg(target_os = "macos")]
    #[test]
    fn the_process_id_message_reads_the_real_pid() {
        let finder = objc2::rc::autoreleasepool(|_| {
            objc2_app_kit::NSRunningApplication::runningApplicationsWithBundleIdentifier(&objc2_foundation::NSString::from_str("com.apple.finder"))
                .iter()
                .map(|app| {
                    let pid: i32 = unsafe { objc2::msg_send![&*app, processIdentifier] };
                    pid
                })
                .next()
        });
        let Some(pid) = finder else { return }; // 没有图形界面的机器（CI 的某些环境）跳过
        let out = std::process::Command::new("/usr/bin/pgrep").args(["-x", "Finder"]).output().unwrap();
        let pids: Vec<i32> = String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.trim().parse().ok()).collect();
        assert!(pids.contains(&pid), "{pid} not in {pids:?}");
    }

    #[test]
    fn the_main_process_is_the_one_whose_parent_is_outside_the_group() {
        assert_eq!(main_process(&[(30, 10), (10, 4), (40, 10), (50, 30)]), Some(10));
        assert_eq!(main_process(&[]), None);
    }

    #[test]
    fn the_script_only_touches_codex_pages_and_the_one_switch() {
        assert!(SCRIPT.contains("location.protocol !== \"app:\" || location.host !== \"-\""));
        assert!(SCRIPT.contains("const LAYER = \"72216192\""));
        assert!(SCRIPT.contains("const KEY = \"enable_i18n\""));
        assert!(!SCRIPT.contains("fetch(") && !SCRIPT.contains("XMLHttpRequest") && !SCRIPT.contains("sendBeacon"));
    }
}
