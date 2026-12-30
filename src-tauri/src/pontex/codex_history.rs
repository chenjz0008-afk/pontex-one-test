//! Codex 的旧对话跟着切换走。做法照搬上游的「统一 Codex 会话历史」（官方和 PonteX 共用一组），
//! 只有一处不同：上游迁移时把整个对话文件换成新的，开着的 Codex 还在往旧文件里写，切换后、退出前
//! 说的话就丢了；而且有一个文件改不了，整批都停下。两个标识一样长，所以这里原地改那几个字节，文件还是
//! 同一个；压缩过的老对话没人在写，整个换掉；一个失败不影响别的。改之前先把「哪些原来是官方的」记成
//! 上游认得的备份，还原时照样用它。
//!
//! 对话文件和索引库（`state_5.sqlite`）两边都要改：只改索引库的话，Codex 刷新列表时会按文件改回去。

use std::collections::HashSet;
use std::fs::{File, FileTimes, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use serde_json::{json, Value};

use super::upstream;

const OFFICIAL: &str = "openai";
const SHARED: &str = "custom";
/// 每行开头这么多字节里就能看出是不是对话的信息行，长长的正文不用解析。
const HEAD: usize = 256;

/// 解压、压回很吃处理器：同时做几个，十几秒的事几秒做完，又不把电脑占满。
const WORKERS: usize = 4;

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

/// 当初并进来的那些对话的编号。
pub fn shared_sessions() -> HashSet<String> {
    let mut ours = HashSet::new();
    for entry in std::fs::read_dir(ledgers()).into_iter().flatten().flatten() {
        let text = std::fs::read_to_string(entry.path().join("jsonl/sessions.jsonl")).unwrap_or_default();
        ours.extend(text.lines().filter_map(|line| {
            let line: Value = serde_json::from_str(line).ok()?;
            line["payload"]["id"].as_str().map(str::to_string)
        }));
    }
    ours
}

/// 还原：当初并进来的还回官方那组，走 PonteX 时新建的不动。
pub fn unshare(codex: &Path) -> usize {
    let ours = shared_sessions();
    if ours.is_empty() {
        return 0;
    }
    patch(&find(codex, SHARED, |session| ours.contains(session)), OFFICIAL)
}

fn ledgers() -> PathBuf {
    upstream::backups_dir().join(upstream::CODEX_HISTORY_BACKUP)
}

fn find(codex: &Path, from: &str, wanted: impl Fn(&str) -> bool + Sync) -> Vec<Spot> {
    let mut files = Vec::new();
    for dir in ["sessions", "archived_sessions"] {
        walk(&codex.join(dir), &mut files, 0);
    }
    let spots = Mutex::new(Vec::new());
    together(&files, |file| {
        let mut found = Vec::new();
        match scan(file, from, &wanted, &mut found) {
            Ok(()) => spots.lock().unwrap_or_else(|e| e.into_inner()).append(&mut found),
            Err(error) => log::warn!("[PONTEX] 读不了 Codex 对话 {}: {error}", file.display()),
        }
    });
    spots.into_inner().unwrap_or_else(|e| e.into_inner())
}

fn together<T: Sync>(items: &[T], work: impl Fn(&T) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..WORKERS.min(items.len()) {
            scope.spawn(|| {
                while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                    work(item);
                }
            });
        }
    });
}

fn packed(file: &Path) -> bool {
    file.extension().is_some_and(|ext| ext == "zst")
}

fn walk(dir: &Path, files: &mut Vec<PathBuf>, depth: u8) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(kind) = entry.file_type() else { continue };
        let path = entry.path();
        if kind.is_dir() && depth < 8 {
            walk(&path, files, depth + 1);
        } else if kind.is_file() && path.to_str().is_some_and(|name| name.ends_with(".jsonl") || name.ends_with(".jsonl.zst")) {
            files.push(path);
        }
    }
}

fn scan(file: &Path, from: &str, wanted: &impl Fn(&str) -> bool, spots: &mut Vec<Spot>) -> std::io::Result<()> {
    let mut reader: Box<dyn BufRead> = if packed(file) {
        Box::new(BufReader::with_capacity(1 << 20, zstd::stream::read::Decoder::new(File::open(file)?)?))
    } else {
        Box::new(BufReader::with_capacity(1 << 20, File::open(file)?))
    };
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
    let done = AtomicUsize::new(0);
    together(spots, |spot| {
        let write = || -> std::io::Result<()> {
            if packed(&spot.file) {
                return repack(spot, to);
            }
            let mut file = OpenOptions::new().write(true).open(&spot.file)?;
            // 时间不变，Codex 里的对话顺序就不会乱。
            let modified = file.metadata()?.modified()?;
            file.seek(SeekFrom::Start(spot.at))?;
            file.write_all(to.as_bytes())?;
            file.set_times(FileTimes::new().set_modified(modified))
        };
        match write() {
            Ok(()) => {
                done.fetch_add(1, Ordering::Relaxed);
            }
            Err(error) => log::warn!("[PONTEX] 改不了 Codex 对话 {}: {error}", spot.file.display()),
        }
    });
    done.into_inner()
}

/// 同一个文件里有几处要改时可能同时轮到：一个改完再下一个。
static REPACKING: [Mutex<()>; 16] = [const { Mutex::new(()) }; 16];

fn repack(spot: &Spot, to: &str) -> std::io::Result<()> {
    let slot = spot.file.as_os_str().len() % REPACKING.len();
    let _one = REPACKING[slot].lock().unwrap_or_else(|e| e.into_inner());
    let mut bytes = Vec::new();
    zstd::stream::read::Decoder::new(File::open(&spot.file)?)?.read_to_end(&mut bytes)?;
    let at = spot.at as usize;
    bytes
        .get_mut(at..at + to.len())
        .ok_or(std::io::ErrorKind::UnexpectedEof)?
        .copy_from_slice(to.as_bytes());
    upstream::write_codex_rollout(&spot.file, &bytes).map_err(std::io::Error::other)
}
