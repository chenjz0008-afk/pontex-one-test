//! 技能合集：几个技能按做事的顺序排好，一次装齐。
//!
//! 合集只是「把几个技能放在一起」：装合集 = 读合集清单拿到成员，再对每个成员走单技能的
//! prepare → preview → install，校验、归属、原子换入的规则一行不变。地址全部自己拼
//! （`{skills_origin}/collections/<slug>.json`），清单里的 URL、合集 zip 一律不用。
//!
//! AI 工具箱里，合集是一行：成员认的是技能文件夹里 `pontex.json` 的 id，不管它是怎么装的。
//! 合集清单在本机留一份缓存：打开工具箱、弹确认窗都先用它，不等网络。

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use futures::StreamExt;
use serde::{Deserialize, Serialize};

use super::agents::AgentId;
use super::consts::skills_origin;
use super::links::valid_slug;
use super::skills::{self, CollectionEntry, Installed};
use super::toolbox;
use super::upstream;

pub const PREFIX: &str = "@pontex/collections/";
const MAX_MANIFEST: usize = 256 << 10;
const MEMBERS: std::ops::RangeInclusive<usize> = 2..=20;
/// 成员解开后合计的上限。
const MAX_TOTAL: u64 = 128 << 20;
/// 同时准备几个成员：每个只有几十 KB，三个一起不会把弱网卡死。
const PARALLEL: usize = 3;
/// 缓存多久以后，打开工具箱时在后台换新。
const FRESH: i64 = 24 * 3600;

pub const NOT_FOUND: &str = "COLLECTION_NOT_FOUND";
pub const BAD_MANIFEST: &str = "COLLECTION_BAD_MANIFEST";
pub const NOT_READY: &str = "COLLECTION_NOT_READY";
pub const MISMATCH: &str = "COLLECTION_MEMBER_MISMATCH";

/// 合集清单。`#[serde(default)]` 容忍网站以后加字段；URL、zip 不读。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub kind: String,
    pub slug: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// 成员有先后顺序。
    #[serde(default)]
    pub flow: bool,
    /// 装好后第一句话，说给入口技能。
    #[serde(default)]
    pub start: Option<String>,
    #[serde(default)]
    pub updated: String,
    pub members: Vec<Member>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Member {
    pub slug: String,
    pub id: String,
    pub dir: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub entry: bool,
    #[serde(default)]
    pub optional: bool,
    #[serde(default)]
    pub optional_note: Option<String>,
    #[serde(default)]
    pub version: String,
}

pub fn check(manifest: &Manifest, slug: &str) -> Result<(), &'static str> {
    let members = &manifest.members;
    let unique = |key: fn(&Member) -> &str| members.iter().map(key).collect::<BTreeSet<_>>().len() == members.len();
    let entries: Vec<&Member> = members.iter().filter(|m| m.entry).collect();
    let ok = valid_slug(slug)
        && manifest.slug == slug
        && manifest.id == format!("{PREFIX}{slug}")
        && manifest.kind == "collection"
        && !manifest.title.trim().is_empty()
        && MEMBERS.contains(&members.len())
        && members.iter().all(|m| valid_slug(&m.slug) && valid_slug(&m.dir) && m.id == format!("@pontex/{}", m.slug))
        && unique(|m| m.slug.as_str())
        && unique(|m| m.dir.as_str())
        && entries.len() <= 1
        && entries.iter().all(|m| !m.optional);
    if ok { Ok(()) } else { Err(BAD_MANIFEST) }
}

/* ───────────────────────── 清单和缓存 ───────────────────────── */

#[derive(Debug, Serialize, Deserialize)]
struct Cached {
    at: i64,
    manifest: Manifest,
}

fn cache_path(slug: &str) -> PathBuf {
    upstream::device_dir().join("collections").join(format!("{slug}.json"))
}

fn cached(slug: &str) -> Option<Cached> {
    let bytes = std::fs::read(cache_path(slug)).ok()?;
    let cached: Cached = serde_json::from_slice(&bytes).ok()?;
    check(&cached.manifest, slug).ok()?;
    Some(cached)
}

fn store(manifest: &Manifest) {
    let cached = Cached { at: chrono::Utc::now().timestamp(), manifest: manifest.clone() };
    let path = cache_path(&manifest.slug);
    let written = std::fs::create_dir_all(path.parent().unwrap_or(&path))
        .map_err(|e| e.to_string())
        .and_then(|()| serde_json::to_vec_pretty(&cached).map_err(|e| e.to_string()))
        .and_then(|bytes| upstream::write_private(&path, &bytes));
    if let Err(error) = written {
        log::warn!("[PONTEX] 合集清单记不下: {error}");
    }
}

/// 从网站取合集清单（并更新缓存）。
async fn fetch(slug: &str) -> Result<Manifest, String> {
    if !valid_slug(slug) {
        return Err("SKILL_BAD_LINK".into());
    }
    let url = format!("{}/collections/{slug}.json", skills_origin());
    let bytes = skills::fetch(&url, MAX_MANIFEST, 10).await.map_err(|e| match e {
        "SKILL_NOT_FOUND" => NOT_FOUND,
        "SKILL_TOO_LARGE" => BAD_MANIFEST,
        other => other,
    })?;
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|_| BAD_MANIFEST)?;
    check(&manifest, slug)?;
    store(&manifest);
    Ok(manifest)
}

/// 确认窗先要的名字和成员：看过的合集直接用缓存（不等网络），没看过才去取。
pub async fn info(slug: &str) -> Result<Manifest, String> {
    match cached(slug) {
        Some(cached) => Ok(cached.manifest),
        None => fetch(slug).await,
    }
}

/// 打开工具箱时：缓存超过一天的在后台换新。返回有没有变化。
pub async fn refresh(slugs: Vec<String>) -> bool {
    let now = chrono::Utc::now().timestamp();
    let stale: Vec<String> = slugs
        .into_iter()
        .filter(|slug| cached(slug).is_none_or(|c| now - c.at >= FRESH || c.at > now))
        .collect();
    let mut changed = false;
    for slug in stale {
        let before = cached(&slug).map(|c| c.manifest);
        if let Ok(after) = fetch(&slug).await {
            changed |= before.as_ref() != Some(&after);
        }
    }
    changed
}

/* ───────────────────────── 准备、预览、安装 ───────────────────────── */

/// 校验过、等用户确认的合集：成员按清单顺序，每个是校验好的技能或者失败原因。
pub struct Ready {
    manifest: Manifest,
    members: Vec<(Member, Result<skills::Ready, String>)>,
}

pub async fn prepare(slug: &str) -> Result<Ready, String> {
    let manifest = fetch(slug).await?;
    let members: Vec<(Member, Result<skills::Ready, String>)> = futures::stream::iter(manifest.members.clone())
        .map(|member| async move {
            let ready = prepare_member(&member).await;
            (member, ready)
        })
        .buffered(PARALLEL)
        .collect()
        .await;
    if members.iter().all(|(_, r)| r.is_err()) {
        let all_gone = members.iter().all(|(_, r)| r.as_ref().err().is_some_and(|e| e == "SKILL_NOT_FOUND"));
        return Err(if all_gone { NOT_FOUND.into() } else { members[0].1.as_ref().err().cloned().unwrap_or_default() });
    }
    let total: u64 = members.iter().filter_map(|(_, r)| r.as_ref().ok()).map(skills::Ready::bytes).sum();
    if total > MAX_TOTAL {
        return Err("SKILL_TOO_LARGE".into());
    }
    Ok(Ready { manifest, members })
}

/// 成员自己的清单里写的身份必须和合集清单一致：两份清单不同步时宁可不装。
async fn prepare_member(member: &Member) -> Result<skills::Ready, String> {
    let ready = skills::prepare(&member.slug).await?;
    if ready.id() != member.id || ready.dir() != member.dir {
        return Err(MISMATCH.into());
    }
    Ok(ready)
}

#[derive(Debug, Clone, Serialize)]
pub struct Preview {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub flow: bool,
    pub start: Option<String>,
    pub members: Vec<MemberPreview>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemberPreview {
    #[serde(flatten)]
    pub member: Member,
    pub title: String,
    /// 单技能的预览：每个 Agent 上装在哪、现在是什么状态。
    pub preview: Option<skills::Preview>,
    /// 在这些 Agent 里停用着（在 skills-off 里）。
    pub disabled_in: Vec<AgentId>,
    pub error: Option<String>,
}

impl Ready {
    pub fn slug(&self) -> &str {
        &self.manifest.slug
    }

    pub fn preview(&self, installed: impl Fn(AgentId) -> bool + Copy) -> Preview {
        let members = self
            .members
            .iter()
            .map(|(member, ready)| MemberPreview {
                member: member.clone(),
                title: ready.as_ref().map(|r| r.title().to_string()).unwrap_or_else(|_| member.slug.clone()),
                preview: ready.as_ref().ok().map(|r| r.preview(installed)),
                disabled_in: toolbox::AGENTS
                    .into_iter()
                    .filter(|&agent| !toolbox::disabled_copies(&member.id, agent).is_empty())
                    .collect(),
                error: ready.as_ref().err().cloned(),
            })
            .collect();
        let m = &self.manifest;
        Preview {
            id: m.id.clone(),
            slug: m.slug.clone(),
            title: m.title.clone(),
            description: m.description.clone(),
            flow: m.flow,
            start: m.start.clone(),
            members,
        }
    }

    /// 按清单顺序装选中的成员。`members` 必须是预览过的成员。
    pub fn install(&self, agents: &[AgentId], members: &[String]) -> Result<Vec<MemberResult>, &'static str> {
        let known = |slug: &String| self.members.iter().any(|(m, _)| &m.slug == slug);
        if members.is_empty() || !members.iter().all(known) || agents.is_empty() {
            return Err(NOT_READY);
        }
        let mut results = Vec::new();
        for (member, ready) in self.members.iter().filter(|(m, _)| members.contains(&m.slug)) {
            let result = match ready {
                Ok(ready) => {
                    let done = ready.install(agents);
                    // 装好了的 Agent 上，停用着的旧版挪进备份：不留一新一旧两份。
                    for each in done.iter().filter(|d| d.ok && toolbox::AGENTS.contains(&d.agent)) {
                        if let Err(error) = toolbox::retire_disabled(&member.id, each.agent) {
                            log::warn!("[PONTEX] 停用着的旧版 {} 挪不走: {error}", member.slug);
                        }
                    }
                    MemberResult { slug: member.slug.clone(), installed: done, error: None }
                }
                Err(error) => MemberResult { slug: member.slug.clone(), installed: Vec::new(), error: Some(error.clone()) },
            };
            results.push(result);
        }
        if results.iter().any(|r| r.installed.iter().any(|i| i.ok)) {
            let entry = CollectionEntry {
                slug: self.manifest.slug.clone(),
                title: self.manifest.title.clone(),
                members: self.manifest.members.iter().map(|m| m.id.clone()).collect(),
                updated: self.manifest.updated.clone(),
            };
            if let Err(error) = skills::remember_collection(&self.manifest.id, entry) {
                log::warn!("[PONTEX] 记不下合集分组: {error}");
            }
        }
        Ok(results)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct MemberResult {
    pub slug: String,
    pub installed: Vec<Installed>,
    /// 这个成员没能校验（下载失败、清单对不上），没有装。
    pub error: Option<String>,
}

/* ───────────────────────── AI 工具箱里的合集行 ───────────────────────── */

#[derive(Debug, Clone, Serialize)]
pub struct Group {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub flow: bool,
    pub members: Vec<GroupMember>,
    /// 必装的成员里，一个 Agent 上都没有的。
    pub missing: Vec<String>,
    /// 装着的成员里，网站上有新版本的（按本机缓存的合集清单比）。
    pub outdated: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupMember {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub role: String,
    pub optional: bool,
    /// 技能文件夹名；`None` 是没装。
    pub dir: Option<String>,
    /// 已启用的 Agent。
    pub on: Vec<AgentId>,
    /// 也在这些合集里（标题）。
    pub also: Vec<String>,
}

/// 某个合集我们知道的一切：本机缓存的清单最全，其次是安装记录，再次是技能自己写的。
struct Known {
    id: String,
    slug: String,
    title: String,
    flow: bool,
    /// (id, slug, role, optional, 网站上的版本)
    members: Vec<(String, String, String, bool, String)>,
}

fn known(skills: &[toolbox::Skill]) -> Vec<Known> {
    let lock = skills::collections();
    let mut ids: BTreeMap<String, (String, String)> = BTreeMap::new();
    for (id, entry) in &lock {
        ids.insert(id.clone(), (entry.slug.clone(), entry.title.clone()));
    }
    for skill in skills {
        for c in &skill.collections {
            let slot = ids.entry(c.id.clone()).or_insert_with(|| (c.slug.clone(), String::new()));
            if slot.1.is_empty() {
                slot.1.clone_from(&c.title);
            }
        }
    }
    ids.into_iter()
        .filter(|(id, (slug, _))| valid_slug(slug) && *id == format!("{PREFIX}{slug}"))
        .map(|(id, (slug, title))| {
            let manifest = cached(&slug).map(|c| c.manifest);
            let mut members: Vec<(String, String, String, bool, String)> = match (&manifest, lock.get(&id)) {
                (Some(m), _) => m.members.iter().map(|x| (x.id.clone(), x.slug.clone(), x.role.clone(), x.optional, x.version.clone())).collect(),
                (None, Some(entry)) => entry.members.iter().map(|x| (x.clone(), x.trim_start_matches("@pontex/").to_string(), String::new(), false, String::new())).collect(),
                (None, None) => Vec::new(),
            };
            // 技能自己说属于这个合集、清单里却没有的（网站改过成员）：照样放进来。
            for skill in skills.iter().filter(|s| s.collections.iter().any(|c| c.id == id)) {
                if let Some(sid) = &skill.id {
                    if !members.iter().any(|m| &m.0 == sid) {
                        members.push((sid.clone(), sid.trim_start_matches("@pontex/").to_string(), String::new(), false, String::new()));
                    }
                }
            }
            let title = manifest.as_ref().map(|m| m.title.clone()).filter(|t| !t.is_empty()).unwrap_or(if title.is_empty() { slug.clone() } else { title });
            Known { id, slug, title, flow: manifest.as_ref().is_some_and(|m| m.flow), members }
        })
        .collect()
}

/// 工具箱里的合集行：至少有一个成员在（启用、停用都算）才出现。
pub fn groups(skills: &[toolbox::Skill]) -> Vec<Group> {
    let all = known(skills);
    let titles_of = |member: &str, except: &str| -> Vec<String> {
        all.iter()
            .filter(|k| k.id != except && k.members.iter().any(|m| m.0 == member))
            .map(|k| k.title.clone())
            .collect()
    };
    all.iter()
        .filter_map(|k| {
            let members: Vec<GroupMember> = k
                .members
                .iter()
                .map(|(id, slug, role, optional, _)| {
                    let found = skills.iter().find(|s| s.id.as_deref() == Some(id));
                    GroupMember {
                        id: id.clone(),
                        slug: slug.clone(),
                        title: found.map(|s| s.name.clone()).unwrap_or_else(|| slug.clone()),
                        role: role.clone(),
                        optional: *optional,
                        dir: found.map(|s| s.dir.clone()),
                        on: found.map(|s| s.on.clone()).unwrap_or_default(),
                        also: titles_of(id, &k.id),
                    }
                })
                .collect();
            if !members.iter().any(|m| m.dir.is_some()) {
                return None;
            }
            let missing = members.iter().filter(|m| m.dir.is_none() && !m.optional).map(|m| m.slug.clone()).collect();
            let outdated = k
                .members
                .iter()
                .filter(|(id, _, _, _, latest)| {
                    !latest.is_empty()
                        && skills.iter().find(|s| s.id.as_deref() == Some(id)).and_then(|s| s.version.as_deref()).is_some_and(|v| v != latest)
                })
                .map(|m| m.1.clone())
                .collect();
            Some(Group { id: k.id.clone(), slug: k.slug.clone(), title: k.title.clone(), flow: k.flow, members, missing, outdated })
        })
        .collect()
}

/// 整套启用 / 停用：只动装着的成员；中途失败把改过的改回来，要么都成、要么都不动。
pub fn toggle(skills: &[toolbox::Skill], id: &str, agent: AgentId, enabled: bool) -> Result<(), String> {
    let group = groups(skills).into_iter().find(|g| g.id == id).ok_or("SKILL_MISSING")?;
    let todo: Vec<String> = group
        .members
        .iter()
        .filter(|m| m.on.contains(&agent) != enabled)
        .filter_map(|m| m.dir.clone())
        .collect();
    let mut done: Vec<&String> = Vec::new();
    for dir in &todo {
        if let Err(error) = toolbox::toggle(dir, agent, enabled) {
            for back in done.into_iter().rev() {
                let _ = toolbox::toggle(back, agent, !enabled);
            }
            return Err(error);
        }
        done.push(dir);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
