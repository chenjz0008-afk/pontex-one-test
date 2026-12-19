//! PonteX One 自己的自动更新。
//!
//! 后台每 6 小时查一次 `downloads/one/update/stable.json`（Tauri 更新清单 + 我们的三项：
//! `rollout` 推送比例、`min_version` 最低可用版本、`blocked` 撤回的版本）。有新版就在后台下好、
//! 核对签名（公钥编进程序，私钥只在发布者自己的电脑上），然后安静地提示「重启更新」：
//!   · 点「重启更新」：macOS 换掉 .app 再重开；Windows 交给 MSI 带进度条安装，装完由安装监工重开。
//!   · 不点也行（「自动更新」开着时，两个平台一样）：主窗口收在菜单栏 / 托盘里超过 `QUIET_AFTER`、
//!     手上没有活儿（没在装 Agent、没在切换、媒体 MCP 没有调用和生成在跑）时安静地装上，
//!     装好后照样只留在菜单栏 / 托盘里，不弹窗口（Windows 无界面安装）。同一个版本只这样试一次，
//!     没装上就改回弹窗问。One 大多一直开在后台，不能只靠「退出时装」。
//!   · macOS 退出时也会装好，下次打开就是新版（Sparkle 的做法）。Windows 不在退出时装：
//!     关机时系统会中断安装程序。
//!   · Windows 上各 Agent 里的媒体 MCP 是 `pontex-one.exe --pontex-mcp` 进程，一直占着程序文件。
//!     安装前先把程序改名让开、再复制一份回原位（`windows::unlock`）：安装时没有文件被占用，
//!     不结束任何进程、不用重启电脑，Agent 里的媒体 MCP 不断。让开的那份当安装监工
//!     （`windows::supervise`）：跑安装程序、等它装完、再把 One 打开，装没装上 One 都会回来。
//! 只换 PonteX One 自己，不碰任何 Agent 的配置。

use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri::AppHandle;
use tauri_plugin_updater::{Update, UpdaterExt};

/// 主窗口收起来多久之后才在后台安静地装（刚收起时用户可能马上又打开）。
pub const QUIET_AFTER: Duration = Duration::from_secs(3 * 60);
/// 多久看一次能不能安静地装。
pub const QUIET_TICK: Duration = Duration::from_secs(30);
/// 安静地装好后重开时带着它：新进程照样只留在菜单栏 / 托盘里。macOS 的重开继承环境变量；
/// Windows 由安装监工重开，改用 `--hidden` 参数。
pub const RELAUNCH_HIDDEN: &str = "PONTEX_RELAUNCH_HIDDEN";

/// 正式的更新清单。
pub const MANIFEST: &str = "https://docs.ponte-x.com/downloads/one/update/stable.json";
/// 启动后多久第一次查。
pub const FIRST_CHECK: Duration = Duration::from_secs(30);

pub fn first_check() -> Duration {
    if e2e().is_some() {
        Duration::from_secs(3)
    } else {
        FIRST_CHECK
    }
}
/// 之后多久查一次。
pub const INTERVAL: Duration = Duration::from_secs(6 * 3600);

/// 端到端测试里把等待缩短到几秒。
pub fn quiet_after() -> Duration {
    if e2e().is_some() {
        Duration::from_secs(5)
    } else {
        QUIET_AFTER
    }
}

pub fn quiet_tick() -> Duration {
    if e2e().is_some() {
        Duration::from_secs(2)
    } else {
        QUIET_TICK
    }
}

/// 现在能不能在后台安静地装 `version`：这个版本还没这样试过，主窗口已经收起 `quiet_after` 以上，手上没有活儿。
pub fn can_install_quietly(version: &str, tried: Option<&str>, hidden_for: Option<Duration>, busy: bool, after: Duration) -> bool {
    tried != Some(version) && hidden_for.is_some_and(|d| d >= after) && !busy
}

/// 下好了、等着装的版本。
pub fn ready_version() -> Option<String> {
    match status().view {
        View::Ready { version, .. } => Some(version),
        _ => None,
    }
}

/// 这次启动是不是安静更新后的重开（只认一次：读完就清掉，不传给 One 之后打开的终端和 Agent）。
pub fn take_relaunch_hidden() -> bool {
    let set = std::env::var_os(RELAUNCH_HIDDEN).is_some();
    if set {
        std::env::remove_var(RELAUNCH_HIDDEN);
    }
    set
}

/// 给界面的样子。
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum View {
    #[default]
    Idle,
    Checking,
    /// 已是最新。
    Latest { at: i64 },
    Downloading { version: String, received: u64, total: Option<u64> },
    /// 下好、签名对了，等重启。`notes` 中文、`notes_en` 英文的更新说明（发布时写的几条）。
    Ready { version: String, current: String, notes: Option<String>, notes_en: Option<String> },
    Installing { version: String },
    Failed { reason: String },
    /// 这个平台 / 这种安装方式不能自动更新（开发版、Linux）。
    Unsupported,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Status {
    #[serde(flatten)]
    pub view: View,
    /// 低于清单里的 `min_version`：要尽快更新。
    pub required: Option<String>,
}

struct Pending {
    update: Update,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct State {
    status: Status,
    pending: Option<Pending>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(State::default))
}

pub fn status() -> Status {
    with(|s| s.status.clone())
}

fn set(view: View) {
    with(|s| s.status.view = view);
}

/// 能不能自动更新：只有正式打包的 macOS 和 Windows 版。
pub fn supported() -> bool {
    cfg!(any(target_os = "macos", target_os = "windows")) && !cfg!(debug_assertions) || e2e().is_some()
}

/// 端到端测试：编译时打开 `PONTEX_UPDATE_E2E`，运行时才能把清单指到本机。正式版没有这个入口。
pub fn e2e() -> Option<String> {
    option_env!("PONTEX_UPDATE_E2E")?;
    std::env::var("PONTEX_UPDATE_ENDPOINT").ok().filter(|u| u.starts_with("http://127.0.0.1:"))
}

/// 比较 `1.2.3` 这样的版本号（预发布后缀忽略）。
pub fn newer(a: &str, b: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.trim_start_matches('v')
            .split(['-', '+'])
            .next()
            .unwrap_or_default()
            .split('.')
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    };
    let (a, b) = (parse(a), parse(b));
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x > y;
        }
    }
    false
}

/// 这台电脑在这个版本的推送里排第几（0–99）。每个版本重新抽，不会总是同一批人先拿到。
pub fn bucket(install_id: &str, version: &str) -> u8 {
    let hash = Sha256::digest(format!("{install_id}:{version}").as_bytes());
    (u16::from_be_bytes([hash[0], hash[1]]) % 100) as u8
}

/// 清单里我们自己的三项。
#[derive(Debug, Default, PartialEq)]
pub struct Policy {
    pub rollout: u8,
    pub min_version: Option<String>,
    pub blocked: Vec<String>,
}

pub fn policy(raw: &serde_json::Value) -> Policy {
    Policy {
        rollout: raw.get("rollout").and_then(|v| v.as_u64()).map(|v| v.min(100) as u8).unwrap_or(100),
        min_version: raw.get("min_version").and_then(|v| v.as_str()).map(str::to_string),
        blocked: raw
            .get("blocked")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default(),
    }
}

/// 要不要给这台电脑这个版本。低于最低可用版本的不看推送比例。
pub fn eligible(policy: &Policy, current: &str, offered: &str, install_id: &str) -> bool {
    if policy.blocked.iter().any(|v| v == offered) || !newer(offered, current) {
        return false;
    }
    let required = policy.min_version.as_deref().is_some_and(|min| newer(min, current));
    required || bucket(install_id, offered) < policy.rollout
}

/// 查一次；有新版就下载、核对签名，准备好等重启。`manual`：用户点的「检查更新」，失败要说出来。
pub async fn check(app: &AppHandle, install_id: &str, manual: bool) -> Status {
    if !supported() {
        set(View::Unsupported);
        return status();
    }
    if matches!(status().view, View::Downloading { .. } | View::Installing { .. } | View::Ready { .. }) {
        return status();
    }
    set(View::Checking);
    let result = find(app, install_id).await;
    match result {
        Ok(None) => set(View::Latest { at: chrono::Utc::now().timestamp() }),
        Ok(Some(update)) => download(update).await,
        Err(reason) => {
            log::warn!("[PONTEX] 检查 PonteX One 更新失败: {reason}");
            // 自动检查失败不打扰：回到空闲，下次再查。
            set(if manual { View::Failed { reason } } else { View::Idle });
        }
    }
    status()
}

async fn find(app: &AppHandle, install_id: &str) -> Result<Option<Update>, String> {
    let endpoint = e2e().unwrap_or_else(|| MANIFEST.to_string());
    let url = endpoint.parse().map_err(|e: url::ParseError| e.to_string())?;
    let updater = app
        .updater_builder()
        .endpoints(vec![url])
        .map_err(|e| e.to_string())?
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let Some(update) = updater.check().await.map_err(|e| e.to_string())? else {
        with(|s| s.status.required = None);
        return Ok(None);
    };
    let policy = policy(&update.raw_json);
    let current = update.current_version.clone();
    let required = policy.min_version.clone().filter(|min| newer(min, &current));
    with(|s| s.status.required = required);
    Ok(eligible(&policy, &current, &update.version, install_id).then_some(update))
}

async fn download(update: Update) {
    let version = update.version.clone();
    set(View::Downloading { version: version.clone(), received: 0, total: None });
    let mut received = 0u64;
    let result = update
        .download(
            |chunk, total| {
                received += chunk as u64;
                set(View::Downloading { version: version.clone(), received, total });
            },
            || {},
        )
        .await;
    match result {
        // download() 里已经核对过签名：对不上会报错，不会走到这里。
        Ok(bytes) => {
            let notes = update.body.clone().filter(|n| !n.trim().is_empty());
            let notes_en = update.raw_json.get("notes_en").and_then(|v| v.as_str()).map(str::to_string).filter(|n| !n.trim().is_empty());
            let current = update.current_version.clone();
            with(|s| {
                s.pending = Some(Pending { update, bytes });
                s.status.view = View::Ready { version, current, notes, notes_en };
            });
        }
        Err(error) => {
            log::warn!("[PONTEX] 下载 PonteX One 更新失败: {error}");
            set(View::Failed { reason: error.to_string() });
        }
    }
}

/// 装上下好的新版。macOS 换好 .app，调用方再重开；Windows 交给安装监工，调用方马上退出（装完由监工重开）。
/// `quiet`：后台安静地装（Windows 无界面、装好后只留在托盘里）。
pub fn install(quiet: bool) -> Result<String, String> {
    let pending = with(|s| s.pending.take()).ok_or("UPDATE_NOT_READY")?;
    let version = pending.update.version.clone();
    set(View::Installing { version: version.clone() });
    #[cfg(windows)]
    match windows::start(&pending.bytes, &version, quiet) {
        Ok(()) => return Ok(version),
        Err(reason) => {
            log::warn!("[PONTEX] 交给 Windows Installer 失败: {reason}");
            // 安静地装不了就算了，之后弹窗问；用户自己点的，退回更新插件的装法（会结束占着程序的进程）。
            if quiet {
                with(|s| {
                    s.pending = Some(pending);
                    s.status.view = View::Failed { reason: reason.clone() };
                });
                return Err(reason);
            }
        }
    }
    #[cfg(not(windows))]
    let _ = quiet;
    match pending.update.install(&pending.bytes) {
        Ok(()) => Ok(version),
        Err(error) => {
            let reason = error.to_string();
            log::warn!("[PONTEX] 安装 PonteX One 更新失败: {reason}");
            // 没装上：留着包，界面说清楚，用户可以再点一次或去官网下载。
            with(|s| {
                s.pending = Some(pending);
                s.status.view = View::Failed { reason: reason.clone() };
            });
            Err(reason)
        }
    }
}

/// 准备好了要不要弹窗：这个版本没弹过，或者上次点「稍后」已经过了一天。
pub fn should_prompt(version: &str, last: Option<&(String, i64)>, now: i64) -> bool {
    match last {
        Some((v, at)) if v == version => now - at >= 24 * 3600,
        _ => true,
    }
}

/// macOS 退出时：有下好的就装上（不重开）。
pub fn install_on_exit() {
    if !cfg!(target_os = "macos") || !with(|s| s.pending.is_some()) {
        return;
    }
    match install(false) {
        Ok(version) => log::info!("[PONTEX] 退出时装好了 PonteX One {version}"),
        Err(reason) => log::warn!("[PONTEX] 退出时没装上更新: {reason}"),
    }
}

/// 安装前让开的旧程序叫 `pontex-one.exe.<时间>.old`。
const ASIDE: &str = ".old";

fn aside_name(exe: &std::path::Path, stamp: u128) -> std::path::PathBuf {
    let name = exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    exe.with_file_name(format!("{name}.{stamp}{ASIDE}"))
}

/// 让开的旧程序对应的原位置；不是让开的就原样返回。Agent 里还在跑的旧桥接进程要打开 One 时，开原位置上的（新版）。
pub fn original(exe: &std::path::Path) -> std::path::PathBuf {
    let Some(name) = exe.file_name().and_then(|n| n.to_str()) else { return exe.to_path_buf() };
    let Some(rest) = name.strip_suffix(ASIDE) else { return exe.to_path_buf() };
    match rest.rsplit_once('.') {
        Some((base, stamp)) if !base.is_empty() && !stamp.is_empty() && stamp.chars().all(|c| c.is_ascii_digit()) => exe.with_file_name(base),
        _ => exe.to_path_buf(),
    }
}

/// 启动时清掉以前更新时让开的旧程序（还有 Agent 在用的删不掉，下次再清）。
pub fn sweep_aside() {
    if !cfg!(windows) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    let exe = original(&exe);
    let (Some(dir), Some(name)) = (exe.parent(), exe.file_name().and_then(|n| n.to_str())) else { return };
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path != exe && original(&path) == exe && path.file_name().is_some_and(|n| n.to_string_lossy().starts_with(name)) {
            match std::fs::remove_file(&path) {
                Ok(()) => log::info!("[PONTEX] 清掉了更新时让开的旧程序 {}", path.display()),
                Err(error) => log::info!("[PONTEX] 让开的旧程序还在用，下次再清: {error}"),
            }
        }
    }
}

/// 安装监工的参数：`<让开的旧程序> --pontex-install <安装包> <quiet|passive> <版本> <发起更新的 One 的进程号>`（Windows）。
pub const INSTALL_ARG: &str = "--pontex-install";
/// 监工记下安装程序的退出码，One 下次启动写进日志后删掉。
const INSTALL_RESULT: &str = "PonteX-One-update-result.txt";

/// Windows 安装监工的进程入口（见 `windows::supervise`），返回退出码。
pub fn supervise() -> i32 {
    #[cfg(windows)]
    return windows::supervise();
    #[cfg(not(windows))]
    1
}

/// Windows Installer 正忙着装别的（比如系统更新）：不算没装上，过会儿再安静地试。
pub const INSTALLER_BUSY: i32 = 1618;

/// 启动时把上次安装程序的结果写进日志（只有 Windows 有），返回版本和退出码。
pub fn report_last_install() -> Option<(String, i32)> {
    let file = std::env::temp_dir().join(INSTALL_RESULT);
    let text = std::fs::read_to_string(&file).ok()?;
    let _ = std::fs::remove_file(&file);
    let mut parts = text.split_whitespace();
    let (version, code) = (parts.next()?.to_string(), parts.next()?.parse().ok()?);
    // 0：装好了；3010：装好了、要重启电脑才完全生效（不该出现：安装时没有文件被占用）；1618：安装程序正忙。
    log::info!("[PONTEX] 上次更新到 {version}：安装程序退出码 {code}");
    Some((version, code))
}

#[cfg(windows)]
mod windows {
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

    fn detached(command: &mut Command) -> &mut Command {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
    }

    fn msi_path(version: &str) -> PathBuf {
        std::env::temp_dir().join(format!("PonteX-One-{version}.msi"))
    }

    /// 写出（已核对过签名的）安装包、让开正在用的程序，由让开的那份当监工去装。成功返回后调用方要马上退出。
    pub fn start(msi_bytes: &[u8], version: &str, quiet: bool) -> Result<(), String> {
        let msi = msi_path(version);
        std::fs::write(&msi, msi_bytes).map_err(|e| format!("write {}: {e}", msi.display()))?;
        let exe = super::original(&std::env::current_exe().map_err(|e| e.to_string())?);
        let aside = unlock(&exe)?;
        detached(
            Command::new(&aside)
                .arg(super::INSTALL_ARG)
                .arg(&msi)
                .arg(if quiet { "quiet" } else { "passive" })
                .arg(version)
                .arg(std::process::id().to_string()),
        )
            .spawn()
            .map_err(|e| format!("start installer supervisor: {e}"))?;
        log::info!("[PONTEX] 交给安装监工装 {version}（{}）", if quiet { "无界面" } else { "带进度条" });
        Ok(())
    }

    /// 监工：跑 Windows Installer、等它装完，再把 One 打开（安静地装的只留在托盘里）。
    /// 装好开的是新版，没装上开的还是原位上完整的旧版：不管怎样 One 都会回来，不靠安装包自己重开。
    /// 监工跑的是让开的那份程序，不占着要换的文件，进程名也不是 `pontex-one.exe`，安装包不会去关它。
    pub fn supervise() -> i32 {
        let args: Vec<String> = std::env::args().collect();
        let (Some(msi), Some(mode), Some(version)) = (args.get(2), args.get(3), args.get(4)) else { return 2 };
        let Ok(me) = std::env::current_exe() else { return 2 };
        let exe = super::original(&me);
        // 只接受自己写出的安装包、只从让开的程序里跑：不是这条路进来的一律不做。
        let plain = !version.is_empty() && version.chars().all(|c| c.is_ascii_digit() || c == '.');
        if exe == me || !plain || Path::new(msi) != msi_path(version) || !Path::new(msi).is_file() {
            return 2;
        }
        let quiet = mode == "quiet";
        // 等发起更新的 One 退干净（它交出任务后马上退出），重开时不会撞上单实例。
        if let Some(pid) = args.get(5).and_then(|p| p.parse::<u32>().ok()) {
            wait_for_exit(pid, 30_000);
        }
        let msiexec = std::env::var_os("SYSTEMROOT")
            .map(|root| PathBuf::from(root).join("System32").join("msiexec.exe"))
            .unwrap_or_else(|| PathBuf::from("msiexec.exe"));
        let log = std::env::temp_dir().join("PonteX-One-update.log");
        let ui = if quiet { "/quiet" } else { "/passive" };
        let code = Command::new(&msiexec)
            .raw_arg(format!("/i \"{msi}\" {ui} /norestart /l*v \"{}\"", log.display()))
            .status()
            .ok()
            .and_then(|status| status.code())
            .unwrap_or(-1);
        let _ = std::fs::write(std::env::temp_dir().join(super::INSTALL_RESULT), format!("{version} {code}"));
        let _ = std::fs::remove_file(msi);
        let mut relaunch = Command::new(&exe);
        if quiet {
            relaunch.arg(super::super::autostart::HIDDEN);
        }
        let _ = detached(&mut relaunch).spawn();
        0
    }

    /// 等这个进程退出，最多等 `timeout_ms`。已经退了（打不开）就不等。
    fn wait_for_exit(pid: u32, timeout_ms: u32) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
        // SAFETY: 只用打开的句柄等待一次，随后关掉；打不开时返回空指针，不使用。
        unsafe {
            let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if !handle.is_null() {
                WaitForSingleObject(handle, timeout_ms);
                CloseHandle(handle);
            }
        }
    }

    /// Windows 不让覆盖或删除正在运行的程序，但允许给它改名。改名让开后再复制一份回原位：
    /// 正在跑的 One 和 Agent 里的桥接进程继续用让开的那份，原位那份没人占着，安装程序直接换掉，
    /// 不必结束任何进程，也不会因为文件被占用要求重启电脑。安装失败时原位还是完整的旧版。
    fn unlock(exe: &Path) -> Result<PathBuf, String> {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default();
        let aside = super::aside_name(exe, stamp);
        std::fs::rename(exe, &aside).map_err(|e| format!("rename {}: {e}", exe.display()))?;
        if let Err(error) = std::fs::copy(&aside, exe) {
            let _ = std::fs::remove_file(exe);
            let _ = std::fs::rename(&aside, exe);
            return Err(format!("copy back {}: {error}", exe.display()));
        }
        Ok(aside)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_by_number_not_text() {
        assert!(newer("0.12.0", "0.11.9"));
        assert!(newer("0.11.10", "0.11.9"));
        assert!(newer("1.0.0", "0.99.99"));
        assert!(!newer("0.11.1", "0.11.1"));
        assert!(!newer("0.11.0", "0.11.1"));
        assert!(newer("v0.11.2", "0.11.1-e2e"));
    }

    #[test]
    fn rollout_buckets_are_stable_and_spread() {
        assert_eq!(bucket("abc", "0.12.0"), bucket("abc", "0.12.0"));
        let ids: Vec<String> = (0..2000).map(|i| format!("install-{i}")).collect();
        let under_ten = ids.iter().filter(|id| bucket(id, "0.12.0") < 10).count();
        assert!((120..=280).contains(&under_ten), "10% 推送实际落到 {under_ten}/2000");
        // 换一个版本会重新抽
        let same = ids.iter().filter(|id| (bucket(id, "0.12.0") < 10) == (bucket(id, "0.13.0") < 10)).count();
        assert!(same < 2000);
    }

    #[test]
    fn the_window_pops_once_per_version_then_again_a_day_later() {
        let now = 1_000_000;
        assert!(should_prompt("0.12.0", None, now));
        let shown = ("0.12.0".to_string(), now);
        assert!(!should_prompt("0.12.0", Some(&shown), now + 3600));
        assert!(should_prompt("0.12.0", Some(&shown), now + 24 * 3600));
        assert!(should_prompt("0.12.1", Some(&shown), now + 60));
    }

    #[test]
    fn installs_quietly_only_in_the_background_with_nothing_running_and_once_per_version() {
        let after = QUIET_AFTER;
        let long = Some(after + Duration::from_secs(1));
        assert!(can_install_quietly("0.15.2", None, long, false, after));
        assert!(can_install_quietly("0.15.2", Some("0.15.1"), long, false, after), "上一个版本试过不影响这个版本");
        assert!(!can_install_quietly("0.15.2", Some("0.15.2"), long, false, after), "同一个版本没装上就不再安静地试");
        assert!(!can_install_quietly("0.15.2", None, None, false, after), "窗口开着不装");
        assert!(!can_install_quietly("0.15.2", None, Some(after - Duration::from_secs(1)), false, after), "刚收起来不装");
        assert!(!can_install_quietly("0.15.2", None, long, true, after), "手上有活儿不装");
    }

    #[test]
    fn the_moved_aside_program_points_back_to_where_it_was() {
        let exe = std::path::Path::new("C:/Users/a/AppData/Local/Programs/PonteX One/pontex-one.exe");
        let aside = aside_name(exe, 1734567890123456789);
        assert_eq!(aside.file_name().unwrap(), "pontex-one.exe.1734567890123456789.old");
        assert_eq!(original(&aside), exe);
        assert_eq!(original(exe), exe);
        for other in ["pontex-one.exe.old", "pontex-one.exe.x1.old", "notes.old", ".1.old"] {
            let path = exe.with_file_name(other);
            assert_eq!(original(&path), path, "{other}");
        }
    }

    #[test]
    fn policy_decides_who_gets_the_update() {
        let raw = serde_json::json!({ "version": "0.12.0", "rollout": 0, "min_version": null, "blocked": ["0.12.1"] });
        let p = policy(&raw);
        assert_eq!(p.rollout, 0);
        // 推送比例 0：谁都不给
        assert!(!eligible(&p, "0.11.1", "0.12.0", "anyone"));
        // 低于最低可用版本：不看推送比例
        let forced = Policy { min_version: Some("0.11.5".into()), ..p };
        assert!(eligible(&forced, "0.11.1", "0.12.0", "anyone"));
        // 撤回的版本不给
        assert!(!eligible(&forced, "0.11.1", "0.12.1", "anyone"));
        // 不往回装
        assert!(!eligible(&Policy { rollout: 100, ..Policy::default() }, "0.12.0", "0.11.9", "x"));
        // 缺省是全量
        assert_eq!(policy(&serde_json::json!({})).rollout, 100);
    }
}
