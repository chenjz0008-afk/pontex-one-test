//! 打开就显示、后台核对：Agent 装没装、装的哪一版。
//!
//! 照成熟软件的做法（VS Code 解析 shell 环境、JetBrains Toolbox、包管理器的缓存）：
//! - 上次的检测结果存在本机，软件一打开就显示它，不出现「检测中」；
//! - 「指纹」= 能找到这个命令的每一个文件的路径、大小、修改时间，顺着符号链接和 npm 启动脚本
//!   找到真正的程序文件，再加上 PATH 本身。指纹没变就不启动任何进程；
//! - 指纹变了，或者离上次真的检测超过一天，才在后台按原来的方式（运行 `--version`）检测一次；
//! - 图形界面启动的程序拿不到终端里的 PATH（nvm、Homebrew 等）：登录 shell 的 PATH 只取一次、
//!   存下来，之后在后台更新。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant, UNIX_EPOCH};

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::agents::{self, AgentId, Install};
use super::overrides::Override;
use super::upstream;

const FILE: &str = "detect.json";
const VERSION: u32 = 1;
/// 指纹没变也要隔这么久再真的检测一次，兜住指纹看不到的变化。
const MAX_AGE: i64 = 24 * 3600;
/// 读登录 shell 的 PATH 最多等多久。
const SHELL_TIMEOUT: Duration = Duration::from_secs(10);
/// 启动脚本超过这么大就不当文本读。
const SCRIPT_LIMIT: u64 = 64 << 10;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Cache {
    #[serde(default)]
    pub version: u32,
    /// 登录 shell 里的 PATH（macOS、Linux）。
    #[serde(default)]
    pub shell_path: Option<String>,
    #[serde(default)]
    pub agents: BTreeMap<AgentId, Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub install: Install,
    #[serde(default)]
    pub overrides: Vec<Override>,
    pub stamp: String,
    /// 上次真的检测的时间（秒）。
    pub at: i64,
}

impl Entry {
    /// 指纹一样、而且没过期：不用再检测。
    pub fn still(&self, stamp: &str, now: i64) -> bool {
        self.stamp == stamp && (0..MAX_AGE).contains(&(now - self.at))
    }
}

fn path() -> PathBuf {
    upstream::device_dir().join(FILE)
}

/// 读不到、版本不对就当没有：最多是第一次打开时多检测一遍。
pub fn load() -> Cache {
    std::fs::read(path())
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Cache>(&bytes).ok())
        .filter(|cache| cache.version == VERSION)
        .map(|mut cache| {
            cache.agents.retain(|_, e| e.install != Install::Checking);
            cache
        })
        .unwrap_or_default()
}

pub fn save(cache: &Cache) {
    let cache = Cache { version: VERSION, ..cache.clone() };
    let written = serde_json::to_vec_pretty(&cache)
        .map_err(|e| e.to_string())
        .and_then(|bytes| upstream::write_private(&path(), &bytes));
    if let Err(error) = written {
        log::warn!("[PONTEX] 记不下检测结果: {error}");
    }
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/* ───────────────────────── 指纹 ───────────────────────── */

/// 这个 Agent 现在的指纹。只读文件和注册表，不启动进程。
pub fn stamp(id: AgentId, shell_path: Option<&str>) -> String {
    let dirs = search_dirs(shell_path);
    let mut lines = vec![format!("v{VERSION}"), id.key().to_string()];
    lines.extend(dirs.iter().map(|d| format!("dir {}", d.display())));
    if let Some(tool) = upstream::tool_name(id) {
        for file in candidates(tool, &dirs) {
            observe(&file, &mut lines);
        }
        // 我们装的：版本记在 tools.json 里。
        lines.push(format!("managed {}", file_line(&upstream::device_dir().join("tools.json"))));
    }
    if id == AgentId::Codex {
        lines.push(format!("app {:?}", agents::app_version()));
    }
    digest(&lines)
}

fn digest(lines: &[String]) -> String {
    let mut hash = Sha256::new();
    for line in lines {
        hash.update(line.as_bytes());
        hash.update([b'\n']);
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// 路径、大小、修改时间。文件不在也记一笔：从有到无也是变化。
fn file_line(path: &Path) -> String {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or_default();
            format!("{} {} {modified}", path.display(), meta.len())
        }
        Err(_) => format!("{} -", path.display()),
    }
}

/// 一个能执行的文件：它自己、它的启动脚本里写着的程序文件，每个都顺着符号链接找到真正的文件。
fn observe(file: &Path, out: &mut Vec<String>) {
    let mut note = |path: &Path| {
        out.push(file_line(path));
        if let Some(real) = std::fs::canonicalize(path).ok().filter(|real| real != path) {
            out.push(format!("→ {}", file_line(&real)));
        }
    };
    note(file);
    script_targets(file).iter().for_each(|target| note(target));
}

/// 启动脚本（npm 的 .cmd / sh、我们自己的 shim）里写着的程序文件。升级时这些文件会被重写，
/// 而启动脚本本身往往一个字都不变。
fn script_targets(file: &Path) -> Vec<PathBuf> {
    static RELATIVE: LazyLock<Regex> = LazyLock::new(|| {
        // npm cmd-shim：%dp0%\node_modules\…；我们的 Windows shim：%~dp0..\tools\…；npm 的 sh：$basedir/…
        Regex::new(r#"(?:%dp0%|%~dp0|\$basedir)[\\/]?([^"'%\r\n*]+)"#).expect("relative regex")
    });
    static ABSOLUTE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"["'](/[^"'\r\n]+|[A-Za-z]:\\[^"'\r\n]+)["']"#).expect("absolute regex")
    });
    let small = std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() <= SCRIPT_LIMIT);
    let Some(bytes) = small.then(|| std::fs::read(file).ok()).flatten() else {
        return Vec::new();
    };
    if bytes.iter().take(1024).any(|b| *b == 0) {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let base = file.parent().unwrap_or(Path::new(""));
    let mut found: Vec<PathBuf> = Vec::new();
    let mut push = |path: PathBuf| {
        if program(&path) && !found.contains(&path) {
            found.push(path);
        }
    };
    for cap in RELATIVE.captures_iter(&text) {
        let rel = cap[1].trim().replace('\\', std::path::MAIN_SEPARATOR_STR);
        push(base.join(rel.trim_end_matches(['"', ' '])));
    }
    for cap in ABSOLUTE.captures_iter(&text) {
        push(PathBuf::from(&cap[1]));
    }
    found
}

/// 能被启动脚本拿去运行的文件：可执行的，或者 Node 入口、Windows 程序。脚本里顺带写着的
/// 日志、配置文件不算，不然它们一变就会白白重新检测。
fn program(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return false };
    #[cfg(unix)]
    let executable = std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0;
    #[cfg(not(unix))]
    let executable = false;
    let runnable = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ["js", "cjs", "mjs", "exe", "cmd", "bat"].iter().any(|known| ext.eq_ignore_ascii_case(known)));
    meta.is_file() && (executable || runnable)
}

/// 按 PATH 的顺序，所有叫这个名字的可执行文件。
fn candidates(tool: &str, dirs: &[PathBuf]) -> Vec<PathBuf> {
    let names: Vec<String> = if cfg!(windows) {
        ["exe", "cmd", "bat"].iter().map(|ext| format!("{tool}.{ext}")).chain([tool.to_string()]).collect()
    } else {
        vec![tool.to_string()]
    };
    dirs.iter()
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .filter(|path| path.is_file())
        .collect()
}

/// 终端会去找命令的目录，按顺序，不重复。
fn search_dirs(shell_path: Option<&str>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut add = |dir: PathBuf| {
        let text = dir.as_os_str();
        if !text.is_empty() && !windows_apps(&dir) && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    if let Some(shell) = shell_path {
        std::env::split_paths(shell).for_each(&mut add);
    }
    for path in system_paths() {
        std::env::split_paths(&path).for_each(&mut add);
    }
    agents::extra_dirs().into_iter().for_each(&mut add);
    dirs
}

/// 应用执行别名（商店应用的零字节入口），不是命令行工具。
fn windows_apps(dir: &Path) -> bool {
    dir.to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase()
        .trim_end_matches('\\')
        .ends_with("\\microsoft\\windowsapps")
}

/// 这个进程的 PATH；Windows 再加上注册表里用户和系统的 PATH（自更新重启后进程里可能少了用户那份）。
fn system_paths() -> Vec<std::ffi::OsString> {
    #[cfg(windows)]
    let registry: Vec<std::ffi::OsString> = {
        use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
        use winreg::RegKey;
        [
            (HKEY_CURRENT_USER, "Environment"),
            (HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment"),
        ]
        .into_iter()
        .filter_map(|(hive, key)| RegKey::predef(hive).open_subkey(key).ok()?.get_value::<String, _>("Path").ok())
        .map(|raw| expand(&raw).into())
        .collect()
    };
    #[cfg(not(windows))]
    let registry = Vec::new();
    std::env::var_os("PATH").into_iter().chain(registry).collect()
}

/// `%VAR%` 换成环境变量的值；不认识的原样留着。
#[cfg_attr(not(windows), allow(dead_code))]
fn expand(raw: &str) -> String {
    static VAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"%([^%;]+)%").expect("var regex"));
    VAR.replace_all(raw, |cap: &regex::Captures| {
        std::env::var(&cap[1]).unwrap_or_else(|_| cap[0].to_string())
    })
    .into_owned()
}

/* ───────────────────────── 登录 shell 的 PATH ───────────────────────── */

const MARK: &str = "__PONTEX_PATH__";

/// 在登录 shell 里读一次 PATH。读不到（没有 shell、超时、配置报错）返回 None。
pub fn login_path() -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};
        let shell = std::env::var("SHELL").ok().filter(|s| {
            let name = s.rsplit('/').next().unwrap_or_default();
            s.starts_with('/') && matches!(name, "zsh" | "bash" | "fish" | "sh" | "dash" | "ksh")
        })?;
        let mut command = Command::new(&shell);
        command
            .args(["-ilc", &format!("echo {MARK}; command printenv PATH")])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        // 新会话：脱离控制终端（不会被 SIGTTIN 停住），超时时整组一起结束。
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let started = Instant::now();
        let found = run(command, SHELL_TIMEOUT).and_then(|out| parse_login_path(&String::from_utf8_lossy(&out)));
        log::info!("[PONTEX] 读登录 shell 的 PATH：{} ms，读到了：{}", started.elapsed().as_millis(), found.is_some());
        found
    }
    #[cfg(not(unix))]
    None
}

/// shell 的配置文件可能先打印别的东西：只认标记后面那一行。
fn parse_login_path(stdout: &str) -> Option<String> {
    let (_, after) = stdout.rsplit_once(MARK)?;
    let line = after.lines().map(str::trim).find(|l| !l.is_empty())?;
    line.contains('/').then(|| line.to_string())
}

/// 运行到结束或超时；超时把整组进程结束掉。只返回标准输出。
#[cfg(unix)]
fn run(mut command: std::process::Command, timeout: Duration) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        let _ = send.send(buf);
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            _ => {
                let group = -(child.id() as libc::pid_t);
                unsafe { libc::kill(group, libc::SIGKILL) };
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    // shell 退出了，但它在后台留下的进程可能还开着输出：最多再等一秒。
    receive.recv_timeout(Duration::from_secs(1)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn touch(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn tool_name() -> &'static str {
        if cfg!(windows) { "codex.cmd" } else { "codex" }
    }

    #[test]
    fn the_stamp_changes_only_when_the_program_changes() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let shell = bin.display().to_string();
        touch(&bin.join(tool_name()), "v1");
        let first = stamp(AgentId::Codex, Some(&shell));
        assert_eq!(first, stamp(AgentId::Codex, Some(&shell)), "什么都没变，指纹也不变");
        touch(&bin.join(tool_name()), "v2 longer");
        assert_ne!(first, stamp(AgentId::Codex, Some(&shell)), "程序文件变了");
        fs::remove_file(bin.join(tool_name())).unwrap();
        assert_ne!(first, stamp(AgentId::Codex, Some(&shell)), "卸掉了");
    }

    #[test]
    fn a_new_folder_on_the_path_changes_the_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a").display().to_string();
        let both = std::env::join_paths([dir.path().join("a"), dir.path().join("b")]).unwrap();
        assert_ne!(stamp(AgentId::Codex, Some(&a)), stamp(AgentId::Codex, both.to_str()));
    }

    #[test]
    fn npm_shims_are_followed_to_the_real_program() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let entry = bin.join("node_modules/@openai/codex/bin/codex.js");
        touch(&entry, "console.log('0.1.0')");
        // npm 的两种启动脚本：升级时它们一个字都不变，变的是它们指向的文件。
        touch(&bin.join("codex.cmd"), "@ECHO off\r\n\"%_prog%\"  \"%dp0%\\node_modules\\@openai\\codex\\bin\\codex.js\" %*\r\n");
        touch(&bin.join("codex"), "#!/bin/sh\nbasedir=$(dirname \"$0\")\nexec node  \"$basedir/node_modules/@openai/codex/bin/codex.js\" \"$@\"\n");
        for shim in ["codex.cmd", "codex"] {
            let found = script_targets(&bin.join(shim));
            assert_eq!(found.len(), 1, "{shim}: {found:?}");
            assert_eq!(fs::canonicalize(&found[0]).unwrap(), fs::canonicalize(&entry).unwrap());
        }
        let shell = bin.display().to_string();
        let before = stamp(AgentId::Codex, Some(&shell));
        touch(&entry, "console.log('0.2.0') // upgraded");
        assert_ne!(before, stamp(AgentId::Codex, Some(&shell)));
    }

    #[test]
    fn our_own_shims_are_followed_too() {
        let dir = tempfile::tempdir().unwrap();
        let entry = dir.path().join("tools/codex/1.0.0/bin/codex.js");
        touch(&entry, "x");
        let unix = dir.path().join("bin/codex");
        touch(&unix, &format!("#!/bin/sh\nexec '{}' \"$@\"\n", entry.display()));
        assert_eq!(script_targets(&unix), vec![entry.clone()]);
        let win = dir.path().join("bin/codex.cmd");
        touch(&win, "@echo off\r\nrem Managed by PonteX One\r\nsetlocal\r\n\"%~dp0..\\tools\\codex\\1.0.0\\bin\\codex.js\" %*\r\n");
        let found = script_targets(&win);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(fs::canonicalize(&found[0]).unwrap(), fs::canonicalize(&entry).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_to_a_new_version_changes_the_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        touch(&dir.path().join("versions/1/claude"), "one");
        touch(&dir.path().join("versions/2/claude"), "two");
        fs::create_dir_all(&bin).unwrap();
        std::os::unix::fs::symlink(dir.path().join("versions/1/claude"), bin.join("claude")).unwrap();
        let shell = bin.display().to_string();
        let before = stamp(AgentId::ClaudeCode, Some(&shell));
        fs::remove_file(bin.join("claude")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("versions/2/claude"), bin.join("claude")).unwrap();
        assert_ne!(before, stamp(AgentId::ClaudeCode, Some(&shell)));
    }

    #[test]
    fn files_a_script_only_mentions_are_not_programs() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("runs.log");
        touch(&log, "run");
        let script = dir.path().join("codex");
        touch(&script, &format!("#!/bin/sh\necho run >> \"{}\"\nexec node \"$basedir/codex.js\"\n", log.display()));
        assert!(script_targets(&script).is_empty(), "日志不是程序，codex.js 不存在");
        touch(&dir.path().join("codex.js"), "x");
        assert_eq!(script_targets(&script).len(), 1);
    }

    #[test]
    fn binaries_are_not_read_as_scripts() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("claude");
        fs::write(&file, b"\x7fELF\0\0\0'/etc/passwd'").unwrap();
        assert!(script_targets(&file).is_empty());
    }

    #[test]
    fn the_login_path_survives_noisy_shell_startup() {
        let out = format!("Welcome!\nnvm: using node 22\n{MARK}\n/Users/a/.nvm/versions/node/v22/bin:/usr/bin\n");
        assert_eq!(parse_login_path(&out).as_deref(), Some("/Users/a/.nvm/versions/node/v22/bin:/usr/bin"));
        assert_eq!(parse_login_path("no marker here"), None);
        assert_eq!(parse_login_path(&format!("{MARK}\n\n")), None);
    }

    #[test]
    fn an_entry_expires_after_a_day_or_when_the_clock_goes_back() {
        let entry = Entry { install: Install::Missing, overrides: vec![], stamp: "s".into(), at: 1_000_000 };
        assert!(entry.still("s", 1_000_000 + 60));
        assert!(!entry.still("t", 1_000_000 + 60));
        assert!(!entry.still("s", 1_000_000 + MAX_AGE));
        assert!(!entry.still("s", 999_000));
    }

    #[test]
    fn the_cache_round_trips_every_install_state() {
        let mut cache = Cache::default();
        cache.shell_path = Some("/usr/bin".into());
        for (id, install) in [
            (AgentId::ClaudeCode, Install::Installed { version: Some("2.1.337".into()) }),
            (AgentId::Codex, Install::Installed { version: None }),
            (AgentId::GeminiCli, Install::Broken { path: "/x/gemini".into() }),
            (AgentId::GrokBuild, Install::Missing),
        ] {
            cache.agents.insert(id, Entry { install, overrides: vec![], stamp: "s".into(), at: 1 });
        }
        let bytes = serde_json::to_vec(&Cache { version: VERSION, ..cache.clone() }).unwrap();
        let back: Cache = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(back.agents, cache.agents);
        assert_eq!(back.shell_path, cache.shell_path);
    }
}
