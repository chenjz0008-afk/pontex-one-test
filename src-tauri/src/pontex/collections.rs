//! 技能合集：几个技能按做事的顺序排好，一次装齐。
//!
//! 合集只是「把几个技能放在一起」：装合集 = 读合集清单拿到成员，再对每个成员走单技能的
//! prepare → preview → install，校验、归属、原子换入的规则一行不变。地址全部自己拼
//! （`{skills_origin}/collections/<slug>.json`），清单里的 URL、合集 zip 一律不用。
//!
//! AI 工具箱里，合集是一行：成员认的是技能文件夹里 `pontex.json` 的 id，不管它是怎么装的。
//! 合集清单在本机留一份缓存：打开工具箱、弹确认窗都先用它，不等网络。
//!
//! 套件（`suite`）是一位导演带着几个岗位技能：必装的成员（`required`）在确认窗里锁着不能取消；
//! 片型（`genres`）只用来换装好后的那句开场白（链接里的 `type`）；推荐搭配（`related` 里 `offer` 的那一个）
//! 不是成员，默认不勾，勾上就和成员一起装，但不算进合集分组。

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
/// 片型最多几个（和网站一致）。
const MAX_GENRES: usize = 8;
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
    /// 套件：一位导演带着几个岗位技能。
    #[serde(default)]
    pub suite: bool,
    /// 套件的片型：每种一句开场白。
    #[serde(default)]
    pub genres: Vec<Genre>,
    /// 常和这一套一起用的技能；`offer` 的那一个在确认窗里给一个勾。
    #[serde(default)]
    pub related: Vec<Related>,
    /// 网站上的分类 id 和名字：工具箱按它分组。
    #[serde(default)]
    pub category: String,
    #[serde(default, rename = "categoryTitle")]
    pub category_title: String,
    /// 片型那一行叫什么：视频「片型」、企业系统「业务」。旧清单没有，界面用「类型」。
    #[serde(default, rename = "variantLabel")]
    pub variant_label: String,
    /// 常见说法：工具箱搜「公司介绍视频」也能找到这一套。
    #[serde(default)]
    pub aliases: Vec<String>,
    /// 要先有的环境（`pontex-one`、`python`、`ffmpeg`）：有 `pontex-one` 的要用到媒体生成。
    #[serde(default)]
    pub needs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Genre {
    pub id: String,
    pub label: String,
    pub start: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Related {
    pub slug: String,
    pub id: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub offer: bool,
}

impl Manifest {
    /// 确认窗里那一个推荐搭配。
    pub fn offer(&self) -> Option<&Related> {
        self.related.iter().find(|r| r.offer)
    }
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
    /// 必装：导演和它离不开的技能，确认窗里不能取消。
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub optional_note: Option<String>,
    /// 确认窗里默认勾不勾（只对可选的有意义）。网站不写就是勾着；老网站的清单没有这个字段，照常全勾。
    #[serde(default = "checked_by_default")]
    pub checked: bool,
    #[serde(default)]
    pub version: String,
}

fn checked_by_default() -> bool {
    true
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
        && entries.iter().all(|m| !m.optional)
        && members.iter().all(|m| !(m.required && m.optional))
        && genres_ok(&manifest.genres)
        && manifest.related.iter().filter(|r| r.offer).count() <= 1
        && manifest.offer().is_none_or(|r| {
            valid_slug(&r.slug) && r.id == format!("@pontex/{}", r.slug) && !members.iter().any(|m| m.slug == r.slug)
        });
    if ok { Ok(()) } else { Err(BAD_MANIFEST) }
}

fn genres_ok(genres: &[Genre]) -> bool {
    genres.len() <= MAX_GENRES
        && genres.iter().all(|g| valid_slug(&g.id) && !g.label.trim().is_empty() && !g.start.trim().is_empty())
        && genres.iter().map(|g| g.id.as_str()).collect::<BTreeSet<_>>().len() == genres.len()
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
    /// 推荐搭配，当成一个可选成员来校验和安装；不算进合集分组。
    offer: Option<(Member, Result<skills::Ready, String>)>,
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
    let offer = match manifest.offer() {
        Some(related) => {
            let member = offer_member(related);
            let ready = prepare_member(&member).await;
            Some((member, ready))
        }
        None => None,
    };
    let total: u64 = members.iter().chain(&offer).filter_map(|(_, r)| r.as_ref().ok()).map(skills::Ready::bytes).sum();
    if total > MAX_TOTAL {
        return Err("SKILL_TOO_LARGE".into());
    }
    Ok(Ready { manifest, members, offer })
}

/// 推荐搭配当成一个可选成员：目录名在网站上和 slug 相同，成员自己的清单会再核一遍。
fn offer_member(related: &Related) -> Member {
    Member {
        slug: related.slug.clone(),
        id: related.id.clone(),
        dir: related.slug.clone(),
        role: String::new(),
        note: related.note.clone(),
        entry: false,
        optional: true,
        required: false,
        optional_note: None,
        checked: false,
        version: String::new(),
    }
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
    pub suite: bool,
    pub genres: Vec<Genre>,
    /// 片型那一行叫什么；旧清单是空的。
    #[serde(rename = "variantLabel")]
    pub variant_label: String,
    pub members: Vec<MemberPreview>,
    pub offer: Option<MemberPreview>,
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
        let show = |(member, ready): &(Member, Result<skills::Ready, String>)| MemberPreview {
            member: member.clone(),
            title: ready.as_ref().map(|r| r.title().to_string()).unwrap_or_else(|_| member.slug.clone()),
            preview: ready.as_ref().ok().map(|r| r.preview(installed)),
            disabled_in: toolbox::AGENTS
                .into_iter()
                .filter(|&agent| !toolbox::disabled_copies(&member.id, agent).is_empty())
                .collect(),
            error: ready.as_ref().err().cloned(),
        };
        let members = self.members.iter().map(show).collect();
        let m = &self.manifest;
        Preview {
            id: m.id.clone(),
            slug: m.slug.clone(),
            title: m.title.clone(),
            description: m.description.clone(),
            flow: m.flow,
            start: m.start.clone(),
            suite: m.suite,
            genres: m.genres.clone(),
            variant_label: m.variant_label.clone(),
            members,
            offer: self.offer.as_ref().map(show),
        }
    }

    /// 按清单顺序装选中的成员，推荐搭配排在最后。`members` 必须是预览过的成员（或推荐搭配）。
    pub fn install(&self, agents: &[AgentId], members: &[String]) -> Result<Vec<MemberResult>, &'static str> {
        let all = || self.members.iter().chain(&self.offer);
        let known = |slug: &String| all().any(|(m, _)| &m.slug == slug);
        if members.is_empty() || !members.iter().all(known) || agents.is_empty() {
            return Err(NOT_READY);
        }
        let mut results = Vec::new();
        for (member, ready) in all().filter(|(m, _)| members.contains(&m.slug)) {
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
        // 合集分组只记成员：推荐搭配装上了也是一个单独的技能。
        let is_member = |slug: &str| self.members.iter().any(|(m, _)| m.slug == slug);
        if results.iter().any(|r| is_member(&r.slug) && r.installed.iter().any(|i| i.ok)) {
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
    /// 装好后第一句话；套件按片型各有一句（`genres`），这一套装一次全都能做。
    pub start: Option<String>,
    pub genres: Vec<Genre>,
    /// 一句介绍、分类、片型那一行的叫法、常见说法：都来自本机缓存的清单，没有缓存时是空的。
    pub description: String,
    pub category: String,
    pub category_title: String,
    pub variant_label: String,
    pub aliases: Vec<String>,
    /// 要用到 PonteX 媒体生成（出图、出视频、配音配乐）。
    pub media: bool,
    /// 推荐一起装的技能（不是成员）。
    pub related: Vec<GroupRelated>,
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
    /// 这个技能在这一套里做什么（一句话）。
    pub note: String,
    pub optional: bool,
    /// 套件里导演离不开的岗位：在工具箱里跟着整套一起开关，不单独关。
    pub required: bool,
    /// 技能文件夹名；`None` 是没装。
    pub dir: Option<String>,
    /// 已启用的 Agent。
    pub on: Vec<AgentId>,
    /// 也在这些合集里（标题）。
    pub also: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupRelated {
    pub slug: String,
    /// 技能目录里的中文名；目录里没有就是 slug。
    pub title: String,
    pub note: String,
    /// 技能文件夹名；`None` 是没装。
    pub dir: Option<String>,
}

/// 某个合集我们知道的一切：本机缓存的清单最全，其次是安装记录，再次是技能自己写的。
struct Known {
    id: String,
    slug: String,
    title: String,
    flow: bool,
    start: Option<String>,
    genres: Vec<Genre>,
    description: String,
    category: String,
    category_title: String,
    variant_label: String,
    aliases: Vec<String>,
    needs: Vec<String>,
    related: Vec<Related>,
    members: Vec<KnownMember>,
}

struct KnownMember {
    id: String,
    slug: String,
    role: String,
    note: String,
    optional: bool,
    required: bool,
    /// 网站上的版本；不知道时是空串。
    latest: String,
}

impl KnownMember {
    /// 只知道编号的成员（没有缓存的清单）。
    fn bare(id: &str) -> Self {
        Self { id: id.to_string(), slug: id.trim_start_matches("@pontex/").to_string(), role: String::new(), note: String::new(), optional: false, required: false, latest: String::new() }
    }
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
            let mut members: Vec<KnownMember> = match (&manifest, lock.get(&id)) {
                (Some(m), _) => m
                    .members
                    .iter()
                    .map(|x| KnownMember {
                        id: x.id.clone(),
                        slug: x.slug.clone(),
                        role: x.role.clone(),
                        note: x.note.clone(),
                        optional: x.optional,
                        required: x.required,
                        latest: x.version.clone(),
                    })
                    .collect(),
                (None, Some(entry)) => entry.members.iter().map(|x| KnownMember::bare(x)).collect(),
                (None, None) => Vec::new(),
            };
            // 技能自己说属于这个合集、清单里却没有的（网站改过成员）：照样放进来。
            for skill in skills.iter().filter(|s| s.collections.iter().any(|c| c.id == id)) {
                if let Some(sid) = &skill.id {
                    if !members.iter().any(|m| &m.id == sid) {
                        members.push(KnownMember::bare(sid));
                    }
                }
            }
            let title = manifest.as_ref().map(|m| m.title.clone()).filter(|t| !t.is_empty()).unwrap_or(if title.is_empty() { slug.clone() } else { title });
            Known {
                id,
                slug,
                title,
                flow: manifest.as_ref().is_some_and(|m| m.flow),
                start: manifest.as_ref().and_then(|m| m.start.clone()),
                genres: manifest.as_ref().map(|m| m.genres.clone()).unwrap_or_default(),
                description: manifest.as_ref().map(|m| m.description.clone()).unwrap_or_default(),
                category: manifest.as_ref().map(|m| m.category.clone()).unwrap_or_default(),
                category_title: manifest.as_ref().map(|m| m.category_title.clone()).unwrap_or_default(),
                variant_label: manifest.as_ref().map(|m| m.variant_label.clone()).unwrap_or_default(),
                aliases: manifest.as_ref().map(|m| m.aliases.clone()).unwrap_or_default(),
                needs: manifest.as_ref().map(|m| m.needs.clone()).unwrap_or_default(),
                related: manifest.as_ref().map(|m| m.related.clone()).unwrap_or_default(),
                members,
            }
        })
        .collect()
}

/// 工具箱里的合集行：至少有一个成员在（启用、停用都算）才出现。
pub fn groups(skills: &[toolbox::Skill]) -> Vec<Group> {
    let all = known(skills);
    let catalog = super::catalog::load();
    let names = catalog.by_id();
    let titles_of = |member: &str, except: &str| -> Vec<String> {
        all.iter()
            .filter(|k| k.id != except && k.members.iter().any(|m| m.id == member))
            .map(|k| k.title.clone())
            .collect()
    };
    all.iter()
        .filter_map(|k| {
            let members: Vec<GroupMember> = k
                .members
                .iter()
                .map(|m| {
                    let found = skills.iter().find(|s| s.id.as_deref() == Some(&m.id));
                    GroupMember {
                        id: m.id.clone(),
                        slug: m.slug.clone(),
                        title: found.map(|s| s.name.clone()).unwrap_or_else(|| m.slug.clone()),
                        role: m.role.clone(),
                        note: m.note.clone(),
                        optional: m.optional,
                        required: m.required,
                        dir: found.map(|s| s.dir.clone()),
                        on: found.map(|s| s.on.clone()).unwrap_or_default(),
                        also: titles_of(&m.id, &k.id),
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
                .filter(|m| {
                    !m.latest.is_empty()
                        && skills.iter().find(|s| s.id.as_deref() == Some(&m.id)).and_then(|s| s.version.as_deref()).is_some_and(|v| v != m.latest)
                })
                .map(|m| m.slug.clone())
                .collect();
            Some(Group {
                id: k.id.clone(),
                slug: k.slug.clone(),
                title: k.title.clone(),
                flow: k.flow,
                start: k.start.clone(),
                genres: k.genres.clone(),
                description: k.description.clone(),
                category: k.category.clone(),
                category_title: k.category_title.clone(),
                variant_label: k.variant_label.clone(),
                aliases: k.aliases.clone(),
                media: k.needs.iter().any(|n| n == "pontex-one"),
                related: k
                    .related
                    .iter()
                    .map(|r| GroupRelated {
                        slug: r.slug.clone(),
                        title: names.get(r.id.as_str()).map(|e| e.title.clone()).unwrap_or_else(|| r.slug.clone()),
                        note: r.note.clone(),
                        dir: skills.iter().find(|s| s.id.as_deref() == Some(&r.id)).map(|s| s.dir.clone()),
                    })
                    .collect(),
                members,
                missing,
                outdated,
            })
        })
        .collect()
}

/// 整套启用 / 停用：只动装着的成员；中途失败把改过的改回来，要么都成、要么都不动。
pub fn toggle(skills: &[toolbox::Skill], id: &str, agent: AgentId, enabled: bool) -> Result<(), String> {
    let todo = to_toggle(&groups(skills), id, agent, enabled)?;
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

/// 整套开关要动哪些技能文件夹。
fn to_toggle(all: &[Group], id: &str, agent: AgentId, enabled: bool) -> Result<Vec<String>, String> {
    let group = all.iter().find(|g| g.id == id).ok_or("SKILL_MISSING")?;
    // 停用一套时，另一套还在这个 Agent 里用着的共用岗位留着（否则那一套就缺人了）。
    let shared_in_use = |member: &GroupMember| {
        all.iter().filter(|g| g.id != id && g.members.iter().any(|x| x.id == member.id)).any(|g| {
            g.members.iter().any(|x| x.id != member.id && x.dir.is_some() && x.on.contains(&agent) && !group.members.iter().any(|y| y.id == x.id))
        })
    };
    let todo: Vec<String> = group
        .members
        .iter()
        .filter(|m| m.on.contains(&agent) != enabled)
        .filter(|m| enabled || !shared_in_use(m))
        .filter_map(|m| m.dir.clone())
        .collect();
    Ok(todo)
}

/// 移除一套时删哪些、留哪些。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Removal {
    /// 要移除的技能文件夹。
    pub remove: Vec<String>,
    /// 留着：还在别的套件里用（文件夹名）。
    pub shared: Vec<String>,
    /// 留着：用户自己单独装的（文件夹名）。
    pub chosen: Vec<String>,
}

/// 移除一套：装着的成员里，别的套件还在用的、用户单独装的留着，其余的移除。
pub fn removal(skills: &[toolbox::Skill], all: &[Group], id: &str) -> Result<Removal, String> {
    let group = all.iter().find(|g| g.id == id).ok_or("SKILL_MISSING")?;
    let mut out = Removal { remove: Vec::new(), shared: Vec::new(), chosen: Vec::new() };
    for member in &group.members {
        let Some(dir) = member.dir.clone() else { continue };
        let elsewhere = all.iter().any(|g| g.id != id && g.members.iter().any(|x| x.id == member.id));
        let chosen = skills.iter().any(|s| s.dir == dir && s.chosen);
        if elsewhere {
            out.shared.push(dir);
        } else if chosen {
            out.chosen.push(dir);
        } else {
            out.remove.push(dir);
        }
    }
    Ok(out)
}

/// 照 `removal` 移除，再忘掉「这几个是一起装的」。
pub fn remove(skills: &[toolbox::Skill], id: &str) -> Result<Removal, String> {
    let plan = removal(skills, &groups(skills), id)?;
    for dir in &plan.remove {
        toolbox::delete(dir)?;
    }
    skills::forget_collection(id);
    Ok(plan)
}

#[cfg(test)]
mod tests;
