//! 看懂一个项目（语言、SDK、环境变量放哪个文件），以及往里写 One 自己的那一段。
//!
//! 写文件的规矩：
//! - 只写 `.env`（Next.js 是 `.env.local`）、`.env.pontex`（上线用的）、`.env.example`、`.gitignore` 四个文件；
//! - 前三个里只动两行标记之间的内容，用户自己写的一个字不改；用户已经自己定义了同名变量，就用他的，我们不写；
//! - 读不懂的文件（不是 UTF-8、标记只剩一半、链接到项目外面）不写，说清楚为什么。

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const OPEN: &str = "# >>> PonteX One >>>";
const CLOSE: &str = "# <<< PonteX One <<<";
const NOTE: &str = "# 这一段由 PonteX One 维护，请不要手动改。";
const LOCAL_NOTE: &str = "# 只在这台电脑、PonteX One 开着时有效，不是 PonteX Key。上线用 .env.pontex，不要带这一段。";
const LIVE_NOTE: &str = "# 上线时把这个文件整份带过去。里面有 Key，不要提交，也不要发给别人。";
const EXAMPLE_NOTE: &str = "# 在自己电脑上运行：装了 PonteX One 的，让 Agent 接入 PonteX 就行；没装的，填自己在 PonteX 控制台创建的 Key。";

/// 写的是哪一份：说明不一样。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum For {
    Local,
    Live,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Python,
    /// `true` 是 TypeScript。
    Node(bool),
    /// 认出来了但没有现成样例的（Go、Java、PHP……）。
    Other(&'static str),
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sdk {
    OpenAi,
    Anthropic,
    Google,
}

impl Sdk {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "openai" => Sdk::OpenAi,
            "anthropic" => Sdk::Anthropic,
            "google-genai" => Sdk::Google,
            _ => return None,
        })
    }

    pub fn package(self, language: Language) -> &'static str {
        match (self, matches!(language, Language::Node(_))) {
            (Sdk::OpenAi, _) => "openai",
            (Sdk::Anthropic, true) => "@anthropic-ai/sdk",
            (Sdk::Anthropic, false) => "anthropic",
            (Sdk::Google, true) => "@google/genai",
            (Sdk::Google, false) => "google-genai",
        }
    }
}

/// 从项目文件里看出来的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shape {
    pub language: Language,
    /// 依赖里已经有的 SDK，按优先顺序。
    pub sdks: Vec<Sdk>,
    /// 用着 LangChain、LlamaIndex、Vercel AI SDK 这类框架：名字。
    pub framework: Option<&'static str>,
    pub next: bool,
    /// 只有浏览器里跑的前端（没看到服务端）。
    pub browser_only: bool,
    /// 有 Dockerfile 或 compose 文件。
    pub docker: bool,
    /// 依赖里已经有读 `.env` 的库（或者框架自己会读）。
    pub loads_env: bool,
    /// 装依赖的命令前缀。
    pub add: &'static str,
}

impl Shape {
    pub fn env_file(&self) -> &'static str {
        if self.next { ".env.local" } else { ".env" }
    }

    pub fn describe(&self) -> String {
        let language = match self.language {
            Language::Python => "Python",
            Language::Node(true) => "TypeScript",
            Language::Node(false) => "JavaScript",
            Language::Other(name) => name,
            Language::Unknown => "没认出语言",
        };
        let mut parts = vec![language.to_string()];
        if self.next {
            parts.push("Next.js".into());
        }
        parts.extend(self.framework.map(str::to_string));
        parts.extend(self.sdks.iter().map(|sdk| format!("已有 {}", sdk.package(self.language))));
        parts.join("，")
    }
}

/// 项目文件夹能不能用：要是真的、绝对路径的文件夹，而且不是整个个人文件夹或磁盘根目录。
pub fn locate(raw: &str, home: &Path) -> Result<PathBuf, String> {
    let path = Path::new(raw.trim());
    if !path.is_absolute() {
        return Err(format!("project_dir 要传项目文件夹的绝对路径，「{raw}」不是。"));
    }
    let dir = plain(std::fs::canonicalize(path).map_err(|_| format!("找不到文件夹「{raw}」：先建好项目文件夹再接入。"))?);
    if !dir.is_dir() {
        return Err(format!("「{raw}」是一个文件，project_dir 要传它所在的项目文件夹。"));
    }
    let home = plain(std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf()));
    if dir.parent().is_none() || home.starts_with(&dir) {
        return Err(format!("「{raw}」不是一个项目文件夹（是个人文件夹或更上层）：给这个项目单独建一个文件夹再接入。"));
    }
    Ok(dir)
}

/// Windows 的 `canonicalize` 会加 `\\?\` 前缀：去掉，给人看和存下来的都是平常的写法。
fn plain(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|p| p.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC") => PathBuf::from(rest),
        _ => path,
    }
}

fn read(dir: &Path, name: &str) -> Option<String> {
    let path = dir.join(name);
    // 依赖清单不会这么大：超过的不读，免得被一个怪文件拖住。
    (std::fs::metadata(&path).ok()?.len() < 2 << 20).then(|| std::fs::read_to_string(path).ok())?
}

pub fn detect(dir: &Path) -> Shape {
    let has = |name: &str| dir.join(name).exists();
    let docker = ["Dockerfile", "docker-compose.yml", "docker-compose.yaml", "compose.yml", "compose.yaml"].iter().any(|f| has(f));
    let mut shape = Shape {
        language: Language::Unknown,
        sdks: Vec::new(),
        framework: None,
        next: false,
        browser_only: false,
        docker,
        loads_env: false,
        add: "",
    };
    let python = ["pyproject.toml", "requirements.txt", "Pipfile", "setup.py", "setup.cfg", "environment.yml"].iter().any(|f| has(f));
    if let Some(package) = read(dir, "package.json").and_then(|text| serde_json::from_str::<Value>(&text).ok()) {
        node(dir, &package, &mut shape);
        // 前端加 Python 后端放在同一个文件夹里的：模型调用在后端，按 Python 接。
        if !(python && shape.browser_only) {
            return shape;
        }
        shape = Shape { sdks: Vec::new(), framework: None, next: false, browser_only: false, loads_env: false, ..shape };
    }
    if python || any_file(dir, "py") {
        self::python(dir, &mut shape);
        return shape;
    }
    let others: [(&str, &'static str); 8] = [
        ("go.mod", "Go"),
        ("Cargo.toml", "Rust"),
        ("pom.xml", "Java"),
        ("build.gradle", "Java"),
        ("build.gradle.kts", "Kotlin"),
        ("composer.json", "PHP"),
        ("Gemfile", "Ruby"),
        ("pubspec.yaml", "Dart"),
    ];
    if let Some((_, name)) = others.iter().find(|(file, _)| has(file)) {
        shape.language = Language::Other(name);
    } else if any_file(dir, "csproj") {
        shape.language = Language::Other("C#");
    } else if any_file(dir, "ts") {
        shape.language = Language::Node(true);
        shape.add = "npm install";
    } else if any_file(dir, "js") || any_file(dir, "mjs") {
        shape.language = Language::Node(false);
        shape.add = "npm install";
    }
    shape
}

fn any_file(dir: &Path, extension: &str) -> bool {
    let matches = |d: &Path| {
        std::fs::read_dir(d).into_iter().flatten().flatten().take(500).any(|e| e.path().extension().is_some_and(|x| x == extension))
    };
    matches(dir) || matches(&dir.join("src")) || matches(&dir.join("app"))
}

fn node(dir: &Path, package: &Value, shape: &mut Shape) {
    let has = |name: &str| ["dependencies", "devDependencies"].iter().any(|group| package[*group].get(name).is_some());
    shape.language = Language::Node(has("typescript") || dir.join("tsconfig.json").exists());
    shape.sdks = [("openai", Sdk::OpenAi), ("@anthropic-ai/sdk", Sdk::Anthropic), ("@google/genai", Sdk::Google)]
        .into_iter()
        .filter(|(name, _)| has(name))
        .map(|(_, sdk)| sdk)
        .collect();
    shape.framework = [("ai", "Vercel AI SDK"), ("@langchain/openai", "LangChain"), ("langchain", "LangChain"), ("llamaindex", "LlamaIndex")]
        .into_iter()
        .find(|(name, _)| has(name))
        .map(|(_, name)| name);
    shape.next = has("next");
    let server = ["express", "fastify", "koa", "hono", "@nestjs/core", "nuxt", "@remix-run/node", "astro", "@sveltejs/kit", "electron"];
    let front = ["vite", "react-scripts", "@vue/cli-service", "@angular/core"];
    shape.browser_only = !shape.next && front.iter().any(|f| has(f)) && !server.iter().any(|s| has(s));
    shape.loads_env = shape.next || has("dotenv") || has("nuxt");
    shape.add = if dir.join("pnpm-lock.yaml").exists() {
        "pnpm add"
    } else if dir.join("yarn.lock").exists() {
        "yarn add"
    } else if dir.join("bun.lock").exists() || dir.join("bun.lockb").exists() {
        "bun add"
    } else {
        "npm install"
    };
}

fn python(dir: &Path, shape: &mut Shape) {
    let text: String = ["pyproject.toml", "requirements.txt", "Pipfile", "setup.py", "setup.cfg", "environment.yml"]
        .iter()
        .filter_map(|f| read(dir, f))
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_lowercase()
        .replace('_', "-");
    // 包名前后要断开：`openai` 不能认成 `langchain-openai`。
    let has = |name: &str| {
        text.match_indices(name).any(|(at, _)| {
            let word = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '.';
            !text[..at].ends_with(word) && !text[at + name.len()..].starts_with(word)
        })
    };
    shape.language = Language::Python;
    shape.sdks = [("openai", Sdk::OpenAi), ("anthropic", Sdk::Anthropic), ("google-genai", Sdk::Google)]
        .into_iter()
        .filter(|(name, _)| has(name))
        .map(|(_, sdk)| sdk)
        .collect();
    shape.framework = [("langchain-openai", "LangChain"), ("langchain", "LangChain"), ("llama-index", "LlamaIndex")]
        .into_iter()
        .find(|(name, _)| has(name))
        .map(|(_, name)| name);
    shape.loads_env = has("python-dotenv") || has("pydantic-settings");
    shape.add = if dir.join("uv.lock").exists() {
        "uv add"
    } else if dir.join("poetry.lock").exists() {
        "poetry add"
    } else {
        "pip install"
    };
}

// ---------- 标记块 ----------

/// 标记块在全文里的位置（含两行标记和末尾换行）。只剩一半、或出现两次时报错：不猜哪里是用户的。
fn block(text: &str) -> Result<Option<std::ops::Range<usize>>, String> {
    let lines = |mark: &str| -> Vec<(usize, usize)> {
        let mut at = 0;
        let mut found = Vec::new();
        for line in text.split_inclusive('\n') {
            if line.trim() == mark {
                found.push((at, at + line.len()));
            }
            at += line.len();
        }
        found
    };
    match (lines(OPEN).as_slice(), lines(CLOSE).as_slice()) {
        ([], []) => Ok(None),
        ([open], [close]) if open.0 < close.0 => Ok(Some(open.0..close.1)),
        _ => Err("里面 PonteX One 的标记不完整（可能被手动改过）：请把「>>> PonteX One >>>」到「<<< PonteX One <<<」这一段删掉再接入。".into()),
    }
}

/// 标记块之外，用户自己写的某个变量的值（最后一次赋值；注释不算，空值算没写）。
pub fn users_own(text: &str, name: &str) -> Option<String> {
    let outside = match block(text) {
        Ok(Some(range)) => format!("{}{}", &text[..range.start], &text[range.end..]),
        _ => text.to_string(),
    };
    value_in(&outside, name)
}

/// 标记块里某个变量的值。
pub fn ours(text: &str, name: &str) -> Option<String> {
    let range = block(text).ok()??;
    value_in(&text[range], name)
}

/// 某个变量现在的值：用户自己写的优先。
pub fn value(text: &str, name: &str) -> Option<String> {
    users_own(text, name).or_else(|| ours(text, name))
}

fn value_in(text: &str, name: &str) -> Option<String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let (key, value) = line.strip_prefix("export ").unwrap_or(line).split_once('=')?;
            (key.trim() == name).then(|| value.trim().trim_matches(['"', '\'']).to_string())
        })
        .last()
        .filter(|v| !v.is_empty())
}

/// 换上（或在末尾加上）我们的一段；`None` 是去掉。用户的内容和换行风格都不变。
fn with_block(text: &str, lines: Option<&[String]>) -> Result<String, String> {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let fresh = lines.map(|lines| {
        let mut out = String::new();
        for line in [OPEN].into_iter().chain(lines.iter().map(String::as_str)).chain([CLOSE]) {
            out.push_str(line);
            out.push_str(newline);
        }
        out
    });
    Ok(match (block(text)?, fresh) {
        (Some(range), Some(fresh)) => format!("{}{fresh}{}", &text[..range.start], &text[range.end..]),
        (Some(range), None) => {
            // 当初为了隔开加的那个空行也收走。
            let before = &text[..range.start];
            let twice = format!("{newline}{newline}");
            let before = if before.ends_with(&twice) { &before[..before.len() - newline.len()] } else { before };
            format!("{before}{}", &text[range.end..])
        }
        (None, Some(fresh)) if text.is_empty() => fresh,
        (None, Some(fresh)) => {
            let gap = if text.ends_with('\n') { newline.to_string() } else { format!("{newline}{newline}") };
            format!("{text}{gap}{fresh}")
        }
        (None, None) => text.to_string(),
    })
}

// ---------- 写文件 ----------

/// 读一个要改的文件：不在就是空的。链接到项目外面的、不是 UTF-8 的不改。
fn open(dir: &Path, name: &str) -> Result<(PathBuf, String, bool), String> {
    let path = dir.join(name);
    if std::fs::symlink_metadata(&path).is_err() {
        return Ok((path, String::new(), false));
    }
    let real = std::fs::canonicalize(&path).map_err(|_| format!("{name} 是一个失效的链接，没有写。"))?;
    if !plain(real.clone()).starts_with(dir) {
        return Err(format!("{name} 链接到了项目外面的文件，没有写。请把它换成项目里的文件再接入。"));
    }
    let bytes = std::fs::read(&real).map_err(|e| format!("读不了 {name}：{e}"))?;
    let text = String::from_utf8(bytes).map_err(|_| format!("{name} 不是 UTF-8 编码，没有写。请另存成 UTF-8 再接入。"))?;
    Ok((real, text, true))
}

/// 先写旁边的临时文件再换过去：中途出错不会把用户的文件写坏。原文件的权限保留；新建的 `.env` 只有自己能读。
fn replace(path: &Path, text: &str, private: bool) -> Result<(), String> {
    use std::io::Write as _;
    let fail = |e: std::io::Error| format!("写不了 {}：{e}", path.display());
    let dir = path.parent().ok_or("STATE")?;
    let mut temp = tempfile::Builder::new().prefix(".pontex-").tempfile_in(dir).map_err(fail)?;
    temp.write_all(text.as_bytes()).map_err(fail)?;
    temp.as_file().sync_all().map_err(fail)?;
    match std::fs::metadata(path) {
        Ok(meta) => std::fs::set_permissions(temp.path(), meta.permissions()).map_err(fail)?,
        // 临时文件本来就是只有自己能读；不含凭据的文件放开成平常的权限。
        #[cfg(unix)]
        Err(_) if !private => {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(temp.path(), std::fs::Permissions::from_mode(0o644)).map_err(fail)?;
        }
        Err(_) => {}
    }
    let _ = private;
    temp.persist(path).map_err(|e| fail(e.error))?;
    Ok(())
}

/// 要写进 `.env` 的一项：名字、值。
pub type Entry = (String, String);

/// 写了什么，给 Agent 和用户看。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Written {
    /// 用户自己已经写了、所以我们没写的变量名。
    pub kept: Vec<String>,
    pub changed: bool,
}

/// 写 `.env`、`.env.pontex` 里我们的一段。
pub fn write_env(dir: &Path, file: &str, entries: &[Entry], which: For) -> Result<Written, String> {
    let (path, text, exists) = open(dir, file)?;
    let note = if which == For::Local { LOCAL_NOTE } else { LIVE_NOTE };
    let mut lines = vec![NOTE.to_string(), note.to_string()];
    let mut written = Written::default();
    for (name, value) in entries {
        if users_own(&text, name).is_some() {
            written.kept.push(name.clone());
        } else {
            lines.push(format!("{name}={value}"));
        }
    }
    let next = with_block(&text, Some(&lines)).map_err(|e| format!("{file} {e}"))?;
    written.changed = next != text || !exists;
    if written.changed {
        replace(&path, &next, true)?;
    }
    Ok(written)
}

/// 写 `.env.example`：同样的变量名，Key 留空，型号照写（不是秘密，部署时要一样）。
pub fn write_example(dir: &Path, names: &[Entry]) -> Result<bool, String> {
    let (path, text, _) = open(dir, ".env.example")?;
    let mut lines = vec![EXAMPLE_NOTE.to_string()];
    let has = |name: &str| value_in(&text, name).is_some() && users_own(&text, name).is_some();
    lines.extend(names.iter().filter(|(name, _)| !has(name)).map(|(name, value)| format!("{name}={value}")));
    let next = with_block(&text, Some(&lines)).map_err(|e| format!(".env.example {e}"))?;
    if next == text {
        return Ok(false);
    }
    replace(&path, &next, false).map(|()| true)
}

/// 去掉这几个文件里我们写的一段。`.gitignore` 留着：那几行对用户只有好处。
pub fn erase(dir: &Path, files: &[&str]) -> Result<(), String> {
    for name in files {
        let (path, text, exists) = open(dir, name)?;
        if !exists || block(&text).map_err(|e| format!("{name} {e}"))?.is_none() {
            continue;
        }
        let next = with_block(&text, None)?;
        if next.trim().is_empty() {
            // 整个文件都是我们写的：删掉，不留一个空文件。
            std::fs::remove_file(&path).map_err(|e| format!("删不了 {name}：{e}"))?;
        } else {
            replace(&path, &next, true)?;
        }
    }
    Ok(())
}

pub fn env_text(dir: &Path, file: &str) -> Result<String, String> {
    open(dir, file).map(|(_, text, _)| text)
}

// ---------- git ----------

/// 在项目里跑一次 git，只看退出码。不让仓库自带的 fsmonitor 钩子跑起来。没装 git、不是仓库时 `None`。
fn git(dir: &Path, args: &[&str]) -> Option<bool> {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir).args(["-c", "core.fsmonitor=false"]).args(args);
    command.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
    match command.status().ok()?.code()? {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

fn in_repo(dir: &Path) -> bool {
    dir.ancestors().any(|d| d.join(".git").exists())
}

/// 这个文件已经被 git 记录着：写进 `.gitignore` 也挡不住它被提交。
pub fn tracked(dir: &Path, file: &str) -> bool {
    in_repo(dir) && git(dir, &["ls-files", "--error-unmatch", "--", file]) == Some(true)
}

pub fn ignored(dir: &Path, file: &str) -> bool {
    let by_git = if in_repo(dir) { git(dir, &["check-ignore", "-q", "--no-index", "--", file]) } else { None };
    by_git.unwrap_or_else(|| {
        // 没有 git 可问：只认最直白的几种写法，认不出就当没忽略（多写一行没有坏处）。
        let text = read(dir, ".gitignore").unwrap_or_default();
        text.lines().map(str::trim).any(|line| {
            let line = line.trim_start_matches('/');
            line == file || line == ".env*" || (line == ".env.*" && file != ".env") || (line == "*.local" && file.ends_with(".local"))
        })
    })
}

/// 确认 `.gitignore` 挡住了 `.env`；没挡住就加一行。返回有没有写。
pub fn ensure_ignored(dir: &Path, file: &str) -> Result<bool, String> {
    if ignored(dir, file) {
        return Ok(false);
    }
    let (path, text, _) = open(dir, ".gitignore")?;
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let gap = if text.is_empty() || text.ends_with('\n') { "" } else { newline };
    replace(&path, &format!("{text}{gap}{file}{newline}"), false)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap();
        (dir, plain(real))
    }

    fn entries(pairs: &[(&str, &str)]) -> Vec<Entry> {
        pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn only_our_block_changes_and_removal_gives_back_every_byte() {
        let (_keep, dir) = temp();
        for original in ["DB=1\n", "DB=1", "DB=1\r\nX=2\r\n", "# 注释\n\nDB='a b'\n"] {
            std::fs::write(dir.join(".env"), original).unwrap();
            let one = write_env(&dir, ".env", &entries(&[("PONTEX_API_KEY", "pxl_a")]), For::Local).unwrap();
            assert!(one.changed && one.kept.is_empty());
            let text = env_text(&dir, ".env").unwrap();
            assert!(text.starts_with(original), "{text:?}");
            assert_eq!(ours(&text, "PONTEX_API_KEY").as_deref(), Some("pxl_a"));
            assert!(!original.contains("\r\n") || !text.replace("\r\n", "").contains('\n'), "换行风格要一致");
            // 再写一次：只换我们那段，不会越写越多。
            write_env(&dir, ".env", &entries(&[("PONTEX_API_KEY", "pxl_b")]), For::Local).unwrap();
            let again = env_text(&dir, ".env").unwrap();
            assert_eq!(again.matches(OPEN).count(), 1);
            assert_eq!(again.len(), text.len());
            assert!(!write_env(&dir, ".env", &entries(&[("PONTEX_API_KEY", "pxl_b")]), For::Local).unwrap().changed);
            erase(&dir, &[".env"]).unwrap();
            let back = env_text(&dir, ".env").unwrap();
            assert_eq!(back.trim_end(), original.trim_end());
        }
    }

    #[test]
    fn a_file_that_was_all_ours_goes_away_with_us() {
        let (_keep, dir) = temp();
        write_env(&dir, ".env", &entries(&[("A", "1")]), For::Live).unwrap();
        write_example(&dir, &entries(&[("A", "")])).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |f: &str| std::fs::metadata(dir.join(f)).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(".env"), mode(".env.example")), (0o600, 0o644));
        }
        erase(&dir, &[".env"]).unwrap();
        assert!(!dir.join(".env").exists());
        assert!(dir.join(".env.example").exists(), "跟着代码走的说明留给同事");
    }

    #[test]
    fn the_users_own_values_win() {
        let (_keep, dir) = temp();
        std::fs::write(dir.join(".env"), "export PONTEX_API_KEY=\"px-mine\"\nPONTEX_TEXT_MODEL=\n#PONTEX_BASE_URL=x\n").unwrap();
        let written = write_env(&dir, ".env", &entries(&[("PONTEX_API_KEY", "pxl_a"), ("PONTEX_TEXT_MODEL", "m"), ("PONTEX_BASE_URL", "u")]), For::Local).unwrap();
        assert_eq!(written.kept, ["PONTEX_API_KEY"]);
        let text = env_text(&dir, ".env").unwrap();
        assert_eq!(users_own(&text, "PONTEX_API_KEY").as_deref(), Some("px-mine"));
        assert_eq!(ours(&text, "PONTEX_API_KEY"), None);
        assert_eq!(ours(&text, "PONTEX_TEXT_MODEL").as_deref(), Some("m"));
    }

    #[test]
    fn what_we_cannot_read_safely_is_left_alone() {
        let (_keep, dir) = temp();
        let put = entries(&[("A", "1")]);
        for broken in [format!("{OPEN}\nA=1\n"), format!("{CLOSE}\n{OPEN}\n"), format!("{OPEN}\n{CLOSE}\n{OPEN}\n{CLOSE}\n")] {
            std::fs::write(dir.join(".env"), &broken).unwrap();
            assert!(write_env(&dir, ".env", &put, For::Live).is_err());
            assert_eq!(std::fs::read_to_string(dir.join(".env")).unwrap(), broken);
        }
        std::fs::write(dir.join(".env"), [0xff, 0xfe, 0x41]).unwrap();
        assert!(write_env(&dir, ".env", &put, For::Live).unwrap_err().contains("UTF-8"));
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            let target = outside.path().join("zshrc");
            std::fs::write(&target, "alias x=y\n").unwrap();
            std::fs::remove_file(dir.join(".env")).unwrap();
            std::os::unix::fs::symlink(&target, dir.join(".env")).unwrap();
            assert!(write_env(&dir, ".env", &put, For::Live).unwrap_err().contains("项目外面"));
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "alias x=y\n");
        }
    }

    #[test]
    fn env_files_never_reach_git() {
        let (_keep, dir) = temp();
        // 不是仓库：照样写好，以后 git init 也不会漏。
        assert!(ensure_ignored(&dir, ".env").unwrap());
        assert!(!ensure_ignored(&dir, ".env").unwrap());
        std::fs::write(dir.join(".gitignore"), "node_modules").unwrap();
        assert!(ensure_ignored(&dir, ".env.local").unwrap());
        assert_eq!(std::fs::read_to_string(dir.join(".gitignore")).unwrap(), "node_modules\n.env.local\n");
        // 真的仓库：由 git 判断，认得各种写法；后面又放行的也认得。
        let run = |args: &[&str]| assert!(Command::new("git").arg("-C").arg(&dir).args(args).output().unwrap().status.success());
        run(&["init", "-q"]);
        std::fs::write(dir.join(".gitignore"), "**/.env*\n").unwrap();
        assert!(ignored(&dir, ".env") && !ensure_ignored(&dir, ".env").unwrap());
        std::fs::write(dir.join(".gitignore"), ".env*\n!.env\n").unwrap();
        assert!(!ignored(&dir, ".env") && ensure_ignored(&dir, ".env").unwrap() && ignored(&dir, ".env"));
        // 已经被提交过的：看得出来。
        std::fs::write(dir.join(".env"), "A=1\n").unwrap();
        assert!(!tracked(&dir, ".env"));
        run(&["add", "-f", ".env"]);
        assert!(tracked(&dir, ".env"));
    }

    #[test]
    fn projects_are_recognised_from_their_own_files() {
        let (_keep, dir) = temp();
        assert_eq!(detect(&dir).language, Language::Unknown);
        std::fs::write(dir.join("bot.py"), "").unwrap();
        let shape = detect(&dir);
        assert_eq!((shape.language, shape.add, shape.sdks.len()), (Language::Python, "pip install", 0));
        std::fs::write(dir.join("requirements.txt"), "langchain_openai==0.2\nanthropic>=0.30\n").unwrap();
        let shape = detect(&dir);
        assert_eq!((shape.sdks, shape.framework), (vec![Sdk::Anthropic], Some("LangChain")));

        // 前端 + Python 后端：按后端接。
        std::fs::write(dir.join("package.json"), r#"{"devDependencies":{"vite":"5"}}"#).unwrap();
        assert_eq!(detect(&dir).language, Language::Python);
        std::fs::remove_file(dir.join("requirements.txt")).unwrap();
        let shape = detect(&dir);
        assert!(shape.browser_only && shape.language == Language::Node(false));

        std::fs::write(dir.join("package.json"), r#"{"dependencies":{"next":"15","openai":"6"},"devDependencies":{"typescript":"5"}}"#).unwrap();
        std::fs::write(dir.join("pnpm-lock.yaml"), "").unwrap();
        std::fs::write(dir.join("Dockerfile"), "").unwrap();
        let shape = detect(&dir);
        assert_eq!((shape.env_file(), shape.add, shape.sdks.as_slice()), (".env.local", "pnpm add", [Sdk::OpenAi].as_slice()));
        assert!(shape.docker && shape.loads_env && !shape.browser_only && shape.language == Language::Node(true));
    }

    #[test]
    fn only_a_real_project_folder_is_accepted() {
        let (_keep, home) = temp();
        let project = home.join("bot");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("a.txt"), "").unwrap();
        assert_eq!(locate(project.to_str().unwrap(), &home).unwrap(), project);
        for bad in ["bot", home.to_str().unwrap(), "/", home.parent().unwrap().to_str().unwrap(), home.join("nope").to_str().unwrap(), project.join("a.txt").to_str().unwrap()] {
            assert!(locate(bad, &home).is_err(), "{bad}");
        }
    }
}
