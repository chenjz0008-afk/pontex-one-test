//! 后台配置 `GET /v1/one/config`（中台需求 R1，契约见 `pontex/项目规划-One0.15-中台-One0.16-20261217.md` 第 6 节）。
//!
//! 运营在后台改推荐、默认参数、能力开关，几小时内所有 One 生效，不用发版。中台还没上线、返回 404、
//! 内容不对、连不上：一律用缓存，没有缓存就用随包的 `policy.json`。**配置出任何问题都不影响生成。**
//!
//! - 什么时候取：启动时、换了 Key、之后每 6 小时；失败按 1、5、30 分钟退避；
//! - 按 Key 指纹分开缓存（不同 Key 看到的型号不同，后台按 Key 给）；
//! - `schema` 比这一版认识的新：整份不用；`revision` 比缓存的旧：丢掉；单个类型写坏了只丢那一类（见 `policy::Config::of`）；
//! - 不认识的字段一律忽略。

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::super::consts::api_origin;
use super::super::key::Secret;
use super::super::upstream;
use super::policy;

/// 这一版认识的配置结构版本。
pub const SCHEMA: u64 = 1;
/// 成功后隔多久再取。
pub const EVERY: Duration = Duration::from_secs(6 * 3600);
/// 失败后依次隔多久再试（之后一直按最后一个）。
pub const BACKOFF: [Duration; 3] = [Duration::from_secs(60), Duration::from_secs(5 * 60), Duration::from_secs(30 * 60)];

static VERSION: OnceLock<String> = OnceLock::new();

/// 启动时记下 One 自己的版本号（请求头里带上，后台以后可以按版本给不同配置）。
pub fn set_version(version: String) {
    let _ = VERSION.set(version);
}

/// 缓存在本机的一份。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Cached {
    pub etag: Option<String>,
    pub body: Value,
}

impl Cached {
    fn revision(&self) -> u64 {
        self.body["revision"].as_u64().unwrap_or(0)
    }
}

/// 取一次的结果。
#[derive(Debug, PartialEq)]
pub enum Fetched {
    /// 新内容（已经检查过 `schema`）。
    Fresh { etag: Option<String>, body: Value },
    /// 304：和缓存一样。
    Same,
    /// 404：后台没给（中台还没上线，或整体回退）。按契约回到随包的。
    None,
    /// 连不上、出错、内容认不出：下次再试，这次照旧。
    Failed,
}

/// 按契约检查一份返回：结构版本新于这一版、不是对象 → 认不出。
pub fn accept(body: Value) -> Option<Value> {
    if !body.is_object() {
        return None;
    }
    let schema = body["schema"].as_u64().unwrap_or(1);
    (schema <= SCHEMA).then_some(body)
}

pub async fn fetch(key: &Secret, etag: Option<&str>) -> Fetched {
    let origin = api_origin();
    let Ok(client) = upstream::http(&origin) else { return Fetched::Failed };
    let os = if cfg!(target_os = "macos") { "macos" } else if cfg!(windows) { "windows" } else { "linux" };
    let version = VERSION.get().map(String::as_str).unwrap_or("0");
    let mut request = client
        .get(format!("{origin}/v1/one/config"))
        .bearer_auth(key.expose())
        .header("User-Agent", format!("PonteX-One/{version} ({os})"))
        .header("X-PonteX-One-Contract", format!("media={}", super::CONTRACT))
        .timeout(Duration::from_secs(15));
    if let Some(etag) = etag {
        request = request.header("If-None-Match", etag);
    }
    let Ok(response) = super::super::key::send(request).await else { return Fetched::Failed };
    match response.status().as_u16() {
        304 => Fetched::Same,
        404 => Fetched::None,
        200 => {
            let etag = response.headers().get("etag").and_then(|v| v.to_str().ok()).map(str::to_string);
            match response.json::<Value>().await.ok().and_then(accept) {
                Some(body) => Fetched::Fresh { etag, body },
                None => Fetched::Failed,
            }
        }
        _ => Fetched::Failed,
    }
}

fn path(fingerprint: &str) -> PathBuf {
    upstream::device_dir().join("one-config").join(format!("{fingerprint}.json"))
}

fn load(fingerprint: &str) -> Option<Cached> {
    serde_json::from_slice(&std::fs::read(path(fingerprint)).ok()?).ok()
}

fn store(fingerprint: &str, cached: &Cached) {
    let file = path(fingerprint);
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match serde_json::to_vec_pretty(cached) {
        Ok(bytes) => {
            if let Err(error) = upstream::write_private(&file, &bytes) {
                log::warn!("[PONTEX] 后台配置存不下来: {error}");
            }
        }
        Err(error) => log::warn!("[PONTEX] 后台配置存不下来: {error}"),
    }
}

fn forget(fingerprint: &str) {
    let _ = std::fs::remove_file(path(fingerprint));
}

/// 当前这把 Key 用的后台配置（内存里一份，磁盘上按 Key 一份）。
#[derive(Default)]
pub struct Remote {
    /// （Key 指纹，配置）。
    current: RwLock<Option<(String, Cached)>>,
    /// 连续失败了几次（退避用）。
    failures: Mutex<usize>,
}

impl Remote {
    /// 这把 Key 的配置：先看内存，没有就读磁盘缓存。
    fn get(&self, fingerprint: &str) -> Option<Cached> {
        if let Some((fp, cached)) = self.current.read().ok()?.as_ref() {
            if fp == fingerprint {
                return Some(cached.clone());
            }
        }
        let cached = load(fingerprint)?;
        if let Ok(mut slot) = self.current.write() {
            *slot = Some((fingerprint.to_string(), cached.clone()));
        }
        Some(cached)
    }

    /// 模型配置：后台给了就用后台的（某一类写坏了那一类回到随包的），没有就随包的。
    pub fn policy(&self, fingerprint: Option<&str>) -> policy::Config {
        fingerprint
            .and_then(|fp| self.get(fp))
            .and_then(|cached| serde_json::from_value::<policy::Config>(cached.body).ok())
            .unwrap_or_else(policy::Config::builtin)
    }

    /// 能力开关：后台明确写了 `true` 才算开（没写、写错一律当关）。
    pub fn feature(&self, fingerprint: Option<&str>, name: &str) -> bool {
        fingerprint.and_then(|fp| self.get(fp)).is_some_and(|cached| cached.body["features"][name].as_bool() == Some(true))
    }

    /// 关停开关：后台明确写了 `false` 才算关（没写、写错一律照常）。给默认开着的功能留一个远程关掉的口子。
    pub fn switched_off(&self, fingerprint: Option<&str>, name: &str) -> bool {
        fingerprint.and_then(|fp| self.get(fp)).is_some_and(|cached| cached.body["features"][name].as_bool() == Some(false))
    }

    /// 取一次并落盘。返回下一次该隔多久再取。
    pub async fn refresh(&self, key: &Secret) -> Duration {
        let fingerprint = key.fingerprint();
        let cached = self.get(&fingerprint);
        let fetched = fetch(key, cached.as_ref().and_then(|c| c.etag.as_deref())).await;
        self.apply(&fingerprint, cached, fetched)
    }

    /// 按取回来的结果更新缓存（单独拿出来，方便测试）。
    pub fn apply(&self, fingerprint: &str, cached: Option<Cached>, fetched: Fetched) -> Duration {
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        match fetched {
            Fetched::Fresh { etag, body } => {
                *failures = 0;
                let fresh = Cached { etag, body };
                // 比缓存旧的（后台回滚以外，网络上偶尔会有旧副本）：丢掉，用手里新的。
                if cached.as_ref().is_some_and(|old| fresh.revision() < old.revision()) {
                    log::warn!("[PONTEX] 后台配置的 revision 比本地的旧，没有用");
                    return EVERY;
                }
                store(fingerprint, &fresh);
                if let Ok(mut slot) = self.current.write() {
                    *slot = Some((fingerprint.to_string(), fresh));
                }
                EVERY
            }
            Fetched::Same => {
                *failures = 0;
                EVERY
            }
            Fetched::None => {
                // 后台没给，或者整体回退：回到随包的。
                *failures = 0;
                forget(fingerprint);
                if let Ok(mut slot) = self.current.write() {
                    *slot = None;
                }
                EVERY
            }
            Fetched::Failed => {
                let wait = BACKOFF[(*failures).min(BACKOFF.len() - 1)];
                *failures += 1;
                wait
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_newer_schema_or_a_non_object_is_ignored() {
        assert!(accept(json!({ "schema": 1, "revision": 3 })).is_some());
        assert!(accept(json!({ "revision": 3 })).is_some(), "没写 schema 当作 1");
        assert!(accept(json!({ "schema": 2, "revision": 3 })).is_none());
        assert!(accept(json!([1, 2])).is_none());
    }

    #[test]
    #[serial_test::serial]
    fn the_cache_follows_the_contract() {
        let home = tempfile::tempdir().unwrap();
        let _env = crate::test_support::EnvVars::new().set("CC_SWITCH_TEST_HOME", home.path()).set("HOME", home.path());
        let remote = Remote::default();
        let fp = "test-fp";
        // 什么都没有：随包的，开关全关。
        assert_eq!(remote.policy(Some(fp)), policy::Config::builtin());
        assert!(!remote.feature(Some(fp), "media_idempotent_retry"));

        // 新配置：图片推荐改成别的，开关打开。
        let body = json!({ "schema": 1, "revision": 5, "types": { "image": { "recommended": [{ "id": "x/new", "label": "新推荐" }] } }, "features": { "media_idempotent_retry": true, "unknown": 1 } });
        assert_eq!(remote.apply(fp, None, Fetched::Fresh { etag: Some("\"e5\"".into()), body: body.clone() }), EVERY);
        assert_eq!(remote.policy(Some(fp)).of(policy::Type::Image).recommended[0].id, "x/new");
        // 后台没配的类型照旧用随包的。
        assert_eq!(remote.policy(Some(fp)).of(policy::Type::Video), policy::Config::builtin().of(policy::Type::Video));
        assert!(remote.feature(Some(fp), "media_idempotent_retry"));
        // 别的 Key 不受影响。
        assert!(!remote.feature(Some("other"), "media_idempotent_retry"));
        // 重开 One：从磁盘读回来。
        let reopened = Remote::default();
        assert_eq!(reopened.policy(Some(fp)).of(policy::Type::Image).recommended[0].id, "x/new");

        // 更旧的 revision：丢掉。
        let older = json!({ "schema": 1, "revision": 4, "types": { "image": { "recommended": [{ "id": "x/old" }] } } });
        reopened.apply(fp, reopened.get(fp), Fetched::Fresh { etag: None, body: older });
        assert_eq!(reopened.policy(Some(fp)).of(policy::Type::Image).recommended[0].id, "x/new");

        // 失败：退避 1、5、30、30 分钟，配置照旧。
        let waits: Vec<Duration> = (0..4).map(|_| reopened.apply(fp, reopened.get(fp), Fetched::Failed)).collect();
        assert_eq!(waits, [BACKOFF[0], BACKOFF[1], BACKOFF[2], BACKOFF[2]]);
        assert!(reopened.feature(Some(fp), "media_idempotent_retry"));
        // 成功一次就清零。
        reopened.apply(fp, reopened.get(fp), Fetched::Same);
        assert_eq!(reopened.apply(fp, reopened.get(fp), Fetched::Failed), BACKOFF[0]);

        // 404：后台整体回退，回到随包的。
        reopened.apply(fp, reopened.get(fp), Fetched::None);
        assert_eq!(reopened.policy(Some(fp)), policy::Config::builtin());
        assert!(!reopened.feature(Some(fp), "media_idempotent_retry"));
    }
}
