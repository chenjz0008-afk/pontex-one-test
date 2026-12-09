//! AI 工具箱里的技能：每个 Agent 的技能目录里有什么，在哪些 Agent 里启用。
//!
//! 停用不删：把技能文件夹挪到 `~/.pontex-one/skills-off/<agent>/`，启用时挪回来；
//! 这个 Agent 从没有过这个技能，就从别的 Agent 那里复制一份。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::agents::AgentId;
use super::upstream;

/// 有技能目录的 Agent。WorkBuddy 没有。
pub const AGENTS: [AgentId; 4] = [
    AgentId::ClaudeCode,
    AgentId::Codex,
    AgentId::GeminiCli,
    AgentId::GrokBuild,
];

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Skill {
    /// 文件夹名，也是 id。
    pub dir: String,
    pub name: String,
    pub description: String,
    /// 已启用的 Agent。
    pub on: Vec<AgentId>,
    /// 从 PonteX Skills 装的：`pontex.json` 里的 id、版本、属于哪些合集。别处来的技能没有。
    pub id: Option<String>,
    pub version: Option<String>,
    pub collections: Vec<CollectionRef>,
    /// 最近一次装好（或更新）的时间，Unix 秒：各 Agent 里 SKILL.md 的修改时间取最晚的。
    /// 工具箱「最近安装在前」用它；用了多少次我们不知道，也不去读 Agent 的对话记录。
    pub added: Option<u64>,
    /// 下面几项来自网站的技能目录（`catalog`），只有 PonteX 的技能有：
    /// 给人看的中文名（`name` 是 Agent 里的名字，鼠标停留时显示）。
    pub title: Option<String>,
    /// 给人看的一句介绍（`description` 是写给 Agent 的）。
    pub summary: Option<String>,
    /// 「试试这样说」：网站上的第一句示例。
    pub example: Option<String>,
    /// 网站上的分类 id。
    pub category: Option<String>,
    /// 网站上的最新版本：和 `version` 不一样就是「有新版本」。
    pub latest: Option<String>,
    /// 用户自己单独装的（不是随套件装进来的）：移除套件时留着。
    pub chosen: bool,
}

/// 用技能目录补上给人看的几项。
pub fn enrich(skills: &mut [Skill], catalog: &super::catalog::Catalog, chosen: &std::collections::BTreeSet<String>) {
    let by_id = catalog.by_id();
    for skill in skills.iter_mut() {
        let Some(id) = skill.id.clone() else { continue };
        skill.chosen = chosen.contains(id.trim_start_matches("@pontex/"));
        if let Some(entry) = by_id.get(id.as_str()) {
            skill.title = Some(entry.title.clone());
            skill.summary = Some(entry.description.clone()).filter(|d| !d.is_empty());
            skill.example = entry.example.clone().filter(|e| !e.trim().is_empty());
            skill.category = Some(entry.category.clone()).filter(|c| !c.is_empty());
            skill.latest = Some(entry.version.clone()).filter(|v| !v.is_empty());
        }
    }
}

/// 从电脑上移除：每个 Agent 里启用着的、停用挪开的那一份，都挪进 PonteX One 的备份文件夹
/// （`~/.pontex-one/skill-backups/`），不直接删，需要时能找回。返回挪走的路径。
pub fn delete(dir: &str) -> Result<Vec<PathBuf>, String> {
    let dir = check_dir(dir)?;
    let mut moved = Vec::new();
    for agent in AGENTS {
        let places = [live_root(agent).map(|r| r.join(dir)), Some(off_root(agent).join(dir))];
        for path in places.into_iter().flatten() {
            if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                continue;
            }
            let aside = super::skills::backup_dir(agent, &path)?;
            super::skills::move_dir(&path, &aside)?;
            moved.push(path);
        }
    }
    super::skills::forget(&moved);
    Ok(moved)
}

/// 技能属于的一个合集。
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CollectionRef {
    pub id: String,
    pub slug: String,
    /// 新包里写着；旧包里只有 id 时为空。
    pub title: String,
}

/// 技能文件夹里的 `pontex.json`：只认这几个字段。
#[derive(Debug, Default, Deserialize)]
struct Marker {
    #[serde(default)]
    id: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    collections: Vec<MarkerCollection>,
}

/// 新包写成 `{ id, slug, title }`；只写 id 字符串也认。
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum MarkerCollection {
    Full {
        id: String,
        #[serde(default)]
        slug: String,
        #[serde(default)]
        title: String,
    },
    Id(String),
}

const COLLECTION_PREFIX: &str = "@pontex/collections/";

fn marker(dir: &Path) -> Option<Marker> {
    let bytes = std::fs::read(dir.join("pontex.json")).ok()?;
    serde_json::from_slice::<Marker>(&bytes).ok().filter(|m| !m.id.is_empty())
}

fn collection_refs(marker: &Marker) -> Vec<CollectionRef> {
    marker
        .collections
        .iter()
        .filter_map(|c| {
            let (id, slug, title) = match c {
                MarkerCollection::Full { id, slug, title } => (id.clone(), slug.clone(), title.clone()),
                MarkerCollection::Id(id) => (id.clone(), String::new(), String::new()),
            };
            let slug = if slug.is_empty() { id.strip_prefix(COLLECTION_PREFIX)?.to_string() } else { slug };
            (id == format!("{COLLECTION_PREFIX}{slug}") && super::links::valid_slug(&slug)).then_some(CollectionRef { id, slug, title })
        })
        .collect()
}

fn live_root(agent: AgentId) -> Option<PathBuf> {
    upstream::skills_dir(agent).ok()
}

fn off_root(agent: AgentId) -> PathBuf {
    upstream::device_dir().join("skills-off").join(agent.key())
}

/// 文件夹名只能是一层、不能是隐藏的。
fn check_dir(dir: &str) -> Result<&str, String> {
    let ok = !dir.is_empty()
        && !dir.starts_with('.')
        && !dir.contains(['/', '\\'])
        && dir != ".."
        && !dir.chars().any(char::is_control);
    if ok {
        Ok(dir)
    } else {
        Err("SKILL_NAME".into())
    }
}

/// 读 SKILL.md 开头的 `name:` 和 `description:`。
fn read_meta(dir: &Path) -> Option<(String, String)> {
    let text = std::fs::read_to_string(dir.join("SKILL.md")).ok()?;
    let mut lines = text.lines();
    let (mut name, mut description) = (String::new(), String::new());
    if lines.next().map(str::trim) == Some("---") {
        for line in lines {
            if line.trim() == "---" {
                break;
            }
            let unquote = |v: &str| v.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
            if let Some(v) = line.strip_prefix("name:") {
                name = unquote(v);
            } else if let Some(v) = line.strip_prefix("description:") {
                description = unquote(v);
            }
        }
    }
    Some((name, description))
}

/// SKILL.md 的修改时间（Unix 秒）。启用、停用是整个文件夹挪地方，不改它；装、更新会重写它。
fn modified(dir: &Path) -> Option<u64> {
    let time = std::fs::metadata(dir.join("SKILL.md")).ok()?.modified().ok()?;
    time.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs())
}

fn skill_dirs(root: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            let path = entry.path();
            // 跟着符号链接走：上游的统一技能目录用链接挂进来。
            (check_dir(&name).is_ok() && path.join("SKILL.md").is_file()).then_some((name, path))
        })
        .collect()
}

/// 全部技能，按名字排。只看 `agents` 里的 Agent（装着的）。
pub fn list(agents: &[AgentId]) -> Vec<Skill> {
    let mut found: BTreeMap<String, Skill> = BTreeMap::new();
    for &agent in AGENTS.iter().filter(|a| agents.contains(a)) {
        let live = live_root(agent).map(|r| skill_dirs(&r)).unwrap_or_default();
        let off = skill_dirs(&off_root(agent));
        for (enabled, (dir, path)) in live
            .into_iter()
            .map(|d| (true, d))
            .chain(off.into_iter().map(|d| (false, d)))
        {
            let entry = found.entry(dir.clone()).or_insert_with(|| {
                let (name, description) = read_meta(&path).unwrap_or_default();
                let mark = marker(&path);
                Skill {
                    name: if name.is_empty() { dir.clone() } else { name },
                    description,
                    dir,
                    on: Vec::new(),
                    id: mark.as_ref().map(|m| m.id.clone()),
                    version: mark.as_ref().map(|m| m.version.clone()).filter(|v| !v.is_empty()),
                    collections: mark.as_ref().map(collection_refs).unwrap_or_default(),
                    added: None,
                    title: None,
                    summary: None,
                    example: None,
                    category: None,
                    latest: None,
                    chosen: false,
                }
            });
            entry.added = entry.added.max(modified(&path));
            if enabled && !entry.on.contains(&agent) {
                entry.on.push(agent);
            }
        }
    }
    let mut out: Vec<Skill> = found.into_values().collect();
    out.sort_by_key(|s| s.name.to_lowercase());
    out
}

/// 在一个 Agent 里启用或停用。
pub fn toggle(dir: &str, agent: AgentId, enabled: bool) -> Result<(), String> {
    let dir = check_dir(dir)?;
    if !AGENTS.contains(&agent) {
        return Err("SKILL_AGENT".into());
    }
    let live = live_root(agent).ok_or("SKILL_AGENT")?.join(dir);
    let off = off_root(agent).join(dir);
    if enabled {
        if live.join("SKILL.md").is_file() {
            return Ok(());
        }
        if off.join("SKILL.md").is_file() {
            return move_dir(&off, &live);
        }
        // 这个 Agent 从没有过：从别的 Agent 复制一份（先找启用着的，再找停用的）。
        let source = AGENTS
            .iter()
            .filter(|&&a| a != agent)
            .flat_map(|&a| {
                [
                    live_root(a).map(|r| r.join(dir)),
                    Some(off_root(a).join(dir)),
                ]
            })
            .flatten()
            .find(|p| p.join("SKILL.md").is_file())
            .ok_or("SKILL_MISSING")?;
        copy_dir(&source, &live)?;
        super::skills::record_copy(&source, &live, agent);
        Ok(())
    } else {
        if !live.exists() && std::fs::symlink_metadata(&live).is_err() {
            return Ok(());
        }
        if std::fs::symlink_metadata(&off).is_ok() {
            remove(&off)?;
        }
        move_dir(&live, &off)
    }
}

/// 在这个 Agent 里停用着的、`pontex.json` 的 id 是 `id` 的技能文件夹（改名装成 `xxx-pontex` 的也认）。
pub fn disabled_copies(id: &str, agent: AgentId) -> Vec<PathBuf> {
    skill_dirs(&off_root(agent))
        .into_iter()
        .map(|(_, path)| path)
        .filter(|path| marker(path).is_some_and(|m| m.id == id))
        .collect()
}

/// 这个技能要在这个 Agent 里重新装：停用着的旧版挪进备份，不留一新一旧两份。
pub fn retire_disabled(id: &str, agent: AgentId) -> Result<(), String> {
    for path in disabled_copies(id, agent) {
        let aside = super::skills::backup_dir(agent, &path)?;
        move_dir(&path, &aside)?;
    }
    Ok(())
}

fn remove(path: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
    .map_err(|e| e.to_string())
}

/// 挪过去；跨磁盘挪不了就复制再删。
fn move_dir(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_dir(from, to)?;
    remove(from)
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for entry in std::fs::read_dir(from)
        .map_err(|e| e.to_string())?
        .flatten()
    {
        let target = to.join(entry.file_name());
        // 跟着链接复制内容。
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skill(root: &Path, dir: &str, desc: &str) {
        std::fs::create_dir_all(root.join(dir).join("scripts")).unwrap();
        std::fs::write(
            root.join(dir).join("SKILL.md"),
            format!("---\nname: {dir}\ndescription: \"{desc}\"\n---\n\nbody"),
        )
        .unwrap();
        std::fs::write(root.join(dir).join("scripts/run.py"), "print(1)").unwrap();
    }

    #[test]
    fn meta_is_read_from_the_front_matter() {
        let tmp = tempfile::tempdir().unwrap();
        skill(tmp.path(), "pdf", "读、拆、合并 PDF");
        assert_eq!(
            read_meta(&tmp.path().join("pdf")),
            Some(("pdf".into(), "读、拆、合并 PDF".into()))
        );
    }

    #[test]
    fn names_cannot_escape_the_skills_folder() {
        for bad in ["", "..", ".hidden", "a/b", "a\\b"] {
            assert!(check_dir(bad).is_err(), "{bad}");
        }
        assert!(check_dir("web-research").is_ok());
    }

    #[test]
    fn moving_and_copying_keep_every_file() {
        let tmp = tempfile::tempdir().unwrap();
        skill(tmp.path(), "pdf", "x");
        let to = tmp.path().join("off/claude/pdf");
        move_dir(&tmp.path().join("pdf"), &to).unwrap();
        assert!(!tmp.path().join("pdf").exists());
        assert!(to.join("scripts/run.py").is_file());
        copy_dir(&to, &tmp.path().join("codex/pdf")).unwrap();
        assert!(tmp.path().join("codex/pdf/SKILL.md").is_file());
        assert!(to.join("SKILL.md").is_file());
    }

    #[test]
    fn listing_merges_agents_and_reads_hidden_folders_as_not_skills() {
        let tmp = tempfile::tempdir().unwrap();
        skill(tmp.path(), "pdf", "x");
        std::fs::create_dir_all(tmp.path().join(".system/x")).unwrap();
        std::fs::create_dir_all(tmp.path().join("notes")).unwrap();
        let dirs: Vec<String> = skill_dirs(tmp.path()).into_iter().map(|d| d.0).collect();
        assert_eq!(dirs, vec!["pdf".to_string()]);
    }

    #[test]
    fn install_time_follows_skill_md_not_moves() {
        let tmp = tempfile::tempdir().unwrap();
        skill(tmp.path(), "pdf", "x");
        let before = modified(&tmp.path().join("pdf")).expect("有 SKILL.md 就有时间");
        // 停用 = 整个文件夹挪走：时间不变（不会因为开关一下就跑到「最近安装」最前面）
        let off = tmp.path().join("off");
        std::fs::create_dir_all(&off).unwrap();
        std::fs::rename(tmp.path().join("pdf"), off.join("pdf")).unwrap();
        assert_eq!(modified(&off.join("pdf")), Some(before));
        assert_eq!(modified(&tmp.path().join("missing")), None);
    }

    #[test]
    fn collections_are_read_from_pontex_json_old_and_new_shapes() {
        let tmp = tempfile::tempdir().unwrap();
        skill(tmp.path(), "pontex-drama-edit", "剪辑");
        std::fs::write(
            tmp.path().join("pontex-drama-edit/pontex.json"),
            r#"{"id":"@pontex/pontex-drama-edit","version":"1.0","collections":[
                {"id":"@pontex/collections/ai-drama","slug":"ai-drama","title":"AI 短剧"},
                "@pontex/collections/other",
                "@evil/collections/x",
                {"id":"@pontex/collections/a","slug":"b","title":"对不上"}
            ]}"#,
        )
        .unwrap();
        let mark = marker(&tmp.path().join("pontex-drama-edit")).unwrap();
        let refs = collection_refs(&mark);
        assert_eq!(refs, vec![
            CollectionRef { id: "@pontex/collections/ai-drama".into(), slug: "ai-drama".into(), title: "AI 短剧".into() },
            CollectionRef { id: "@pontex/collections/other".into(), slug: "other".into(), title: String::new() },
        ]);
        // 没有 pontex.json、或者 id 是空的：不是 PonteX Skills 装的
        skill(tmp.path(), "pdf", "x");
        assert!(marker(&tmp.path().join("pdf")).is_none());
    }
}
