//! 本机通道认得的项目：口令、写在哪个文件、用哪些型号。
//!
//! 只为在这台电脑上开发时能用，不是给用户管理的清单，界面上也不列：同一个系统可能几个人一起做，
//! 上线后在哪里跑、Key 停没停，One 都看不到。上线用的 Key 存进项目自己的 [`LIVE_FILE`]，One 不另外记。

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::super::core::Core;
use super::super::consts::API_ORIGIN;
use super::super::key::Secret;
use super::super::media::policy::Type;
use super::project::{self, Entry};
use super::{model_var, BASE_URL, KEY};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    /// 短编号：请求号里带着它，查得到是哪个项目出的错。
    pub id: String,
    /// 这个系统叫什么。窗口和控制台里那把 Key 的名称都用它。
    pub name: String,
    pub dir: String,
    /// 本机口令：只在这台电脑、One 开着时有效，可以单独撤销。
    pub token: String,
    /// 环境变量写在哪个文件（`.env` 或 `.env.local`）。
    pub env_file: String,
    /// 每一类用的型号。
    pub models: BTreeMap<String, String>,
    pub added_at: i64,
}

/// 上线时整份带过去的文件。名字和各种框架会自动读的都不同，不会被误当成本机的配置。
pub const LIVE_FILE: &str = ".env.pontex";

pub fn is_token(text: &str) -> bool {
    text.starts_with("pxl_")
}

impl Project {
    pub fn path(&self) -> &Path {
        Path::new(&self.dir)
    }

    fn model_entries(&self) -> impl Iterator<Item = Entry> + '_ {
        self.models.iter().map(|(ty, model)| (model_var(ty), model.clone()))
    }

    /// 写 `.env` 和 `.env.example`（存过上线用的 Key 的，那份也跟上型号），返回用户自己已经定义、我们没碰的变量名。
    pub fn write(&self, port: u16) -> Result<project::Written, String> {
        let dir = self.path();
        let mut entries = vec![(BASE_URL.to_string(), format!("http://127.0.0.1:{port}")), (KEY.to_string(), self.token.clone())];
        entries.extend(self.model_entries());
        // 用户自己已经写了 Key：那是要直连的，不能再把地址指到本机（本机只认口令）。
        if own_key(self).is_some() {
            entries.retain(|(name, _)| name != BASE_URL);
        }
        let written = project::write_env(dir, &self.env_file, &entries, project::For::Local)?;
        let mut example = vec![(KEY.to_string(), String::new())];
        example.extend(self.model_entries());
        project::write_example(dir, &example)?;
        if let Some(key) = live_key(self) {
            self.write_live(&key)?;
        }
        Ok(written)
    }

    /// 上线用的那一份。地址写明是正式的：本机的 `.env` 万一一起被带过去，也不会连到服务器自己身上。
    fn write_live(&self, key: &Secret) -> Result<(), String> {
        let mut entries = vec![(BASE_URL.to_string(), API_ORIGIN.to_string()), (KEY.to_string(), key.expose().to_string())];
        entries.extend(self.model_entries());
        project::write_env(self.path(), LIVE_FILE, &entries, project::For::Live).map(|_| ())
    }
}

/// 项目里已经定好的型号。`.env.example` 跟着代码走，同事改过的以它为准；没有才用这台电脑上记着的。
pub fn decided(core: &Core, dir: &Path) -> BTreeMap<String, String> {
    let mut models = at(core, dir).map(|p| p.models).unwrap_or_default();
    if let Ok(text) = project::env_text(dir, ".env.example") {
        for ty in Type::API {
            if let Some(model) = project::value(&text, &model_var(ty.key())) {
                models.insert(ty.key().into(), model);
            }
        }
    }
    models
}

/// 登记（或更新）一个项目。同一个文件夹再接一次：口令、编号不变，型号合并（先接文字再接出图，两样都在）。
pub fn register(core: &Core, dir: &Path, name: Option<&str>, env_file: &str, models: &BTreeMap<String, String>) -> Result<Project, String> {
    let dir_text = dir.display().to_string();
    core.edit_api(|state| {
        let at = state.projects.iter().position(|p| p.dir == dir_text).unwrap_or_else(|| {
            let fresh = uuid::Uuid::new_v4().simple().to_string();
            state.projects.push(Project {
                id: fresh[..8].to_string(),
                name: dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| dir_text.clone()),
                dir: dir_text.clone(),
                token: format!("pxl_{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple()),
                added_at: chrono::Utc::now().timestamp(),
                ..Project::default()
            });
            state.projects.len() - 1
        });
        let project = &mut state.projects[at];
        if let Some(name) = name.and_then(tidy_name) {
            project.name = name;
        }
        project.env_file = env_file.to_string();
        project.models.extend(models.clone());
        project.clone()
    })
}

/// 系统的名字：一行、不太长（控制台里 Key 的名称最多 64 个字，还要接上「上线用」）。
fn tidy_name(raw: &str) -> Option<String> {
    let line = raw.split(|c: char| c.is_control()).collect::<Vec<_>>().join(" ");
    let name: String = line.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(40).collect();
    let name = name.trim().to_string();
    (!name.is_empty()).then_some(name)
}

pub fn find(core: &Core, id: &str) -> Option<Project> {
    core.api_state().projects.into_iter().find(|p| p.id == id)
}

pub fn at(core: &Core, dir: &Path) -> Option<Project> {
    let dir = dir.display().to_string();
    core.api_state().projects.into_iter().find(|p| p.dir == dir)
}

/// 用户在 One 窗口里填好了：把 Key 存进上线用的那份，本机的 `.env` 不动。
pub fn fill(core: &Core, id: &str, key: &Secret) -> Result<(), String> {
    let project = find(core, id).ok_or("PROJECT_GONE")?;
    let dir = project.path();
    if !dir.is_dir() {
        return Err("PROJECT_FOLDER_GONE".into());
    }
    if project::tracked(dir, LIVE_FILE) {
        return Err("ENV_TRACKED".into());
    }
    project::ensure_ignored(dir, LIVE_FILE)?;
    project.write_live(key)
}

/// 这台电脑上不再用 PonteX：撤销口令，去掉 `.env` 里我们那一段。
/// `.env.example` 跟着代码给同事用，[`LIVE_FILE`] 可能正被上线的程序读着，都不动。
pub fn remove(core: &Core, project: &Project) -> Result<(), String> {
    if project.path().is_dir() {
        project::erase(project.path(), &[&project.env_file])?;
    }
    core.edit_api(|state| state.projects.retain(|p| p.id != project.id))
}

/// 本机端口和项目里写的不一样时改过来。
pub fn follow_port(core: &Core, port: u16) {
    let wanted = format!("http://127.0.0.1:{port}");
    for project in core.api_state().projects.iter() {
        let Ok(text) = project::env_text(project.path(), &project.env_file) else { continue };
        // 只改我们写过、而且地址不对的；用户删掉那一段的不替他加回来。
        if project::ours(&text, BASE_URL).is_some_and(|now| now != wanted) {
            if let Err(error) = project.write(port) {
                log::warn!("[PONTEX] 项目 {} 的本机地址没改成: {error}", project.id);
            }
        }
    }
}

/// 上线用的那把 Key。只在 One 里用，不返回给 Agent。用户把文件删了就是没有。
pub fn live_key(project: &Project) -> Option<Secret> {
    let text = project::env_text(project.path(), LIVE_FILE).ok()?;
    super::super::key::parse(&project::value(&text, KEY)?).ok()
}

/// 用户自己写在 `.env` 里的 Key：程序直接连 PonteX，不经过 One。
pub fn own_key(project: &Project) -> Option<String> {
    project::users_own(&project::env_text(project.path(), &project.env_file).ok()?, KEY)
}
