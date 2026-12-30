//! Codex 的旧对话跟着切换走。做法照搬上游的「统一 Codex 会话历史」（官方和 PonteX 共用一组），
//! 只有一处不同：上游迁移时把整个对话文件换成新的，开着的 Codex 还在往旧文件里写，切换后、退出前
//! 说的话就丢了。两个标识一样长，所以这里先原地改那几个字节，文件还是同一个；上游接着处理索引库
//! 和压缩过的老对话。改之前先把「哪些原来是官方的」记成上游认得的备份，还原时照样用它。

use std::collections::HashSet;
use std::fs::{File, FileTimes, OpenOptions};
use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::upstream;

const OFFICIAL: &str = "openai";
const SHARED: &str = "custom";
/// 每行开头这么多字节里就能看出是不是对话的信息行，长长的正文不用解析。
const HEAD: usize = 256;

struct Spot {
    file: PathBuf,
    at: u64,
    session: String,
}

/// 官方的对话并进共用的一组。返回改了几处。
pub fn share(codex: &Path) -> Result<usize, String> {
    let spots = find(codex, OFFICIAL, |_| true);
    if spots.is_empty() {
        return Ok(0);
    }
    let lines: String = spots
        .iter()
        .map(|spot| format!("{}\n", json!({ "type": "session_meta", "payload": { "id": spot.session, "model_provider": OFFICIAL } })))
        .collect();
    let stamp = chrono::Utc::now().format("%Y%m%d%H%M%S%3f");
    upstream::write_private(&ledgers().join(format!("pontex-{stamp}/jsonl/sessions.jsonl")), lines.as_bytes())?;
    Ok(patch(&spots, SHARED))
}

/// 还原：当初并进来的还回官方那组，走 PonteX 时新建的不动。
pub fn unshare(codex: &Path) -> usize {
    let mut ours = HashSet::new();
    for entry in std::fs::read_dir(ledgers()).into_iter().flatten().flatten() {
        let text = std::fs::read_to_string(entry.path().join("jsonl/sessions.jsonl")).unwrap_or_default();
        ours.extend(text.lines().filter_map(|line| {
            let line: Value = serde_json::from_str(line).ok()?;
            line["payload"]["id"].as_str().map(str::to_string)
        }));
    }
    if ours.is_empty() {
        return 0;
    }
    patch(&find(codex, SHARED, |session| ours.contains(session)), OFFICIAL)
}

fn ledgers() -> PathBuf {
    upstream::backups_dir().join(upstream::CODEX_HISTORY_BACKUP)
}

fn find(codex: &Path, from: &str, wanted: impl Fn(&str) -> bool) -> Vec<Spot> {
    let mut files = Vec::new();
    for dir in ["sessions", "archived_sessions"] {
        walk(&codex.join(dir), &mut files, 0);
    }
    let mut spots = Vec::new();
    for file in files {
        if let Err(error) = scan(&file, from, &wanted, &mut spots) {
            // 读不了的留给上游，一个文件的问题不影响别的。
            log::warn!("[PONTEX] 读不了 Codex 对话 {}: {error}", file.display());
        }
    }
    spots
}

fn walk(dir: &Path, files: &mut Vec<PathBuf>, depth: u8) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let path = entry.path();
        if kind.is_dir() && depth < 8 {
            walk(&path, files, depth + 1);
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
            files.push(path);
        }
    }
}

fn scan(file: &Path, from: &str, wanted: &impl Fn(&str) -> bool, spots: &mut Vec<Spot>) -> std::io::Result<()> {
    let mut reader = BufReader::with_capacity(1 << 20, File::open(file)?);
    let (mut line, mut start) = (Vec::new(), 0u64);
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(());
        }
        // 没写完的最后一行解析不了，自然跳过。
        if let Some((offset, session)) = locate(&line, from).filter(|(_, session)| wanted(session)) {
            spots.push(Spot { file: file.to_path_buf(), at: start + offset as u64, session });
        }
        start += read as u64;
    }
}

/// 这一行是对话的信息行、线路正是 `from` 时，返回那几个字母的位置和对话编号。
fn locate(line: &[u8], from: &str) -> Option<(usize, String)> {
    let head = String::from_utf8_lossy(&line[..line.len().min(HEAD)]);
    if !head.contains("\"session_meta\"") {
        return None;
    }
    let value: Value = serde_json::from_slice(line).ok()?;
    if value["type"] != "session_meta" || value["payload"]["model_provider"] != from {
        return None;
    }
    let session = value["payload"]["id"].as_str()?.to_string();
    let text = std::str::from_utf8(line).ok()?;
    let needle = format!("\"model_provider\":\"{from}\"");
    let mut found = text.match_indices(&needle);
    let (at, _) = found.next()?;
    // 不止一处就分不清该改哪个：留给上游整行重写。
    found.next().is_none().then(|| (at + needle.len() - 1 - from.len(), session))
}

fn patch(spots: &[Spot], to: &str) -> usize {
    debug_assert_eq!(OFFICIAL.len(), SHARED.len());
    let mut done = 0;
    for spot in spots {
        let write = || -> std::io::Result<()> {
            let mut file = OpenOptions::new().write(true).open(&spot.file)?;
            // 时间不变，Codex 里的对话顺序就不会乱。
            let modified = file.metadata()?.modified()?;
            file.seek(SeekFrom::Start(spot.at))?;
            file.write_all(to.as_bytes())?;
            file.set_times(FileTimes::new().set_modified(modified))
        };
        match write() {
            Ok(()) => done += 1,
            Err(error) => log::warn!("[PONTEX] 改不了 Codex 对话 {}: {error}", spot.file.display()),
        }
    }
    done
}
