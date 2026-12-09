//! 技能目录：网站的 `skills-index.json`，在本机留一份。
//!
//! AI 工具箱靠它把 PonteX 的技能显示成人看的样子：中文名、一句介绍、「试试这样说」、
//! 属于哪个分类（分组标题），以及网站上的最新版本（单个技能的「有新版本」）。
//! 技能文件夹里的 `SKILL.md` 是写给 Agent 的，名字是英文标识、介绍是长句，不直接给人看。
//!
//! 和合集清单一样：先用本机这份，不等网络；超过一天的在后台换新，有变化界面再取一次。

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::consts::skills_origin;
use super::skills;
use super::upstream;

const MAX_INDEX: usize = 4 << 20;
const FRESH: i64 = 24 * 3600;

/// 网站上的一个分类：按网站的顺序排。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Category {
    pub id: String,
    pub title: String,
}

/// 目录里的一个技能：只认这几个字段，网站以后加字段不影响。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub slug: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub example: Option<String>,
    #[serde(default)]
    pub version: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catalog {
    #[serde(default)]
    pub categories: Vec<Category>,
    #[serde(default)]
    pub skills: Vec<Entry>,
}

impl Catalog {
    pub fn by_id(&self) -> BTreeMap<&str, &Entry> {
        self.skills.iter().map(|e| (e.id.as_str(), e)).collect()
    }

    pub fn category_title(&self, id: &str) -> Option<&str> {
        self.categories.iter().find(|c| c.id == id).map(|c| c.title.as_str())
    }

    /// 只留认得出的：id 和 slug 对得上、有名字。
    fn clean(mut self) -> Self {
        self.skills.retain(|e| {
            super::links::valid_slug(&e.slug) && e.id == format!("@pontex/{}", e.slug) && !e.title.trim().is_empty()
        });
        self.categories.retain(|c| !c.id.is_empty() && !c.title.trim().is_empty());
        self
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Cached {
    at: i64,
    catalog: Catalog,
}

fn cache_path() -> PathBuf {
    upstream::device_dir().join("catalog.json")
}

fn cached() -> Option<Cached> {
    let bytes = std::fs::read(cache_path()).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// 本机这份；没有就是空的（工具箱照常显示，只是没有中文名和分组）。
pub fn load() -> Catalog {
    cached().map(|c| c.catalog).unwrap_or_default()
}

fn store(catalog: &Catalog) {
    let cached = Cached { at: chrono::Utc::now().timestamp(), catalog: catalog.clone() };
    let path = cache_path();
    let written = std::fs::create_dir_all(path.parent().unwrap_or(&path))
        .map_err(|e| e.to_string())
        .and_then(|()| serde_json::to_vec(&cached).map_err(|e| e.to_string()))
        .and_then(|bytes| upstream::write_private(&path, &bytes));
    if let Err(error) = written {
        log::warn!("[PONTEX] 技能目录记不下: {error}");
    }
}

pub fn parse(bytes: &[u8]) -> Option<Catalog> {
    serde_json::from_slice::<Catalog>(bytes).ok().map(Catalog::clean)
}

/// 超过一天（或从没取过）就去网站取。返回有没有变化。
pub async fn refresh() -> bool {
    let now = chrono::Utc::now().timestamp();
    let before = cached();
    if before.as_ref().is_some_and(|c| now - c.at < FRESH && c.at <= now) {
        return false;
    }
    let url = format!("{}/skills-index.json", skills_origin());
    let Ok(bytes) = skills::fetch(&url, MAX_INDEX, 15).await else {
        return false;
    };
    let Some(after) = parse(&bytes) else {
        return false;
    };
    store(&after);
    before.map(|c| c.catalog) != Some(after)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_what_it_recognizes() {
        let json = r#"{
            "site": "x", "count": 3,
            "categories": [{ "id": "video", "title": "视频创作" }, { "id": "", "title": "坏的" }],
            "skills": [
                { "id": "@pontex/pontex-video", "slug": "pontex-video", "title": "剪辑导演", "category": "video",
                  "description": "剪视频", "example": "把素材剪成一条片子", "version": "1.2.0", "extra": 1 },
                { "id": "@pontex/other", "slug": "wrong", "title": "对不上" },
                { "id": "@pontex/notitle", "slug": "notitle", "title": " " }
            ]
        }"#;
        let catalog = parse(json.as_bytes()).unwrap();
        assert_eq!(catalog.skills.len(), 1);
        assert_eq!(catalog.categories.len(), 1);
        assert_eq!(catalog.category_title("video"), Some("视频创作"));
        let entry = catalog.by_id()["@pontex/pontex-video"];
        assert_eq!(entry.example.as_deref(), Some("把素材剪成一条片子"));
    }

    #[test]
    fn an_old_index_without_categories_still_reads() {
        let json = r#"{ "skills": [{ "id": "@pontex/a", "slug": "a", "title": "甲" }] }"#;
        let catalog = parse(json.as_bytes()).unwrap();
        assert!(catalog.categories.is_empty());
        assert_eq!(catalog.skills[0].example, None);
    }
}
