use super::*;
use crate::pontex::toolbox::{CollectionRef, Skill};

fn member(slug: &str) -> Member {
    Member {
        slug: slug.into(),
        id: format!("@pontex/{slug}"),
        dir: slug.into(),
        role: String::new(),
        note: String::new(),
        entry: false,
        optional: false,
        optional_note: None,
        version: "1.0".into(),
    }
}

fn drama() -> Manifest {
    let mut members: Vec<Member> = ["pontex-drama", "pontex-drama-script", "pontex-drama-edit"].map(member).to_vec();
    members[0].entry = true;
    members[0].role = "总导演".into();
    members[2].optional = true;
    Manifest {
        id: "@pontex/collections/ai-drama".into(),
        kind: "collection".into(),
        slug: "ai-drama".into(),
        title: "AI 短剧全流程制作技能合集".into(),
        description: String::new(),
        flow: true,
        start: Some("我要做一集 AI 短剧".into()),
        updated: "2026-12-07".into(),
        members,
    }
}

#[test]
fn the_manifest_is_checked_strictly() {
    assert_eq!(check(&drama(), "ai-drama"), Ok(()));
    let bad: Vec<(&str, Box<dyn Fn(&mut Manifest)>)> = vec![
        ("id 前缀", Box::new(|m| m.id = "@evil/collections/ai-drama".into())),
        ("kind", Box::new(|m| m.kind = "skill".into())),
        ("slug 不一致", Box::new(|m| m.slug = "other".into())),
        ("只有一个成员", Box::new(|m| m.members.truncate(1))),
        ("21 个成员", Box::new(|m| m.members = (0..21).map(|i| member(&format!("s{i}"))).collect())),
        ("重复 slug", Box::new(|m| m.members[1] = m.members[0].clone())),
        ("重复目录", Box::new(|m| m.members[1].dir = m.members[0].dir.clone())),
        ("非法 slug", Box::new(|m| { m.members[1].slug = "A/../b".into(); m.members[1].id = "@pontex/A/../b".into(); })),
        ("成员 id 对不上", Box::new(|m| m.members[1].id = "@pontex/other".into())),
        ("两个入口", Box::new(|m| m.members[1].entry = true)),
        ("入口是可选的", Box::new(|m| m.members[0].optional = true)),
        ("非法目录", Box::new(|m| m.members[1].dir = "../x".into())),
    ];
    for (why, change) in bad {
        let mut m = drama();
        change(&mut m);
        assert_eq!(check(&m, "ai-drama"), Err(BAD_MANIFEST), "{why}");
    }
}

#[test]
fn installing_only_takes_members_that_were_previewed() {
    let manifest = drama();
    let ready = Ready {
        members: manifest.members.iter().map(|m| (m.clone(), Err::<skills::Ready, String>("NETWORK".into()))).collect(),
        manifest,
    };
    let agents = [AgentId::ClaudeCode];
    assert_eq!(ready.install(&agents, &["unknown".into()]).err(), Some(NOT_READY));
    assert_eq!(ready.install(&agents, &[]).err(), Some(NOT_READY));
    assert_eq!(ready.install(&[], &["pontex-drama".into()]).err(), Some(NOT_READY));
    // 校验失败的成员：结果里写原因，不装
    let results = ready.install(&agents, &["pontex-drama".into()]).unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].error.as_deref(), Some("NETWORK"));
}

fn skill(slug: &str, on: &[AgentId], version: &str, collections: &[&str]) -> Skill {
    Skill {
        dir: slug.into(),
        name: slug.into(),
        description: String::new(),
        on: on.to_vec(),
        id: Some(format!("@pontex/{slug}")),
        version: Some(version.into()),
        collections: collections
            .iter()
            .map(|c| CollectionRef { id: format!("{PREFIX}{c}"), slug: (*c).into(), title: format!("合集 {c}") })
            .collect(),
        added: None,
    }
}

struct Home {
    _dir: tempfile::TempDir,
    _env: crate::test_support::EnvVars,
}

fn home() -> Home {
    let dir = tempfile::tempdir().unwrap();
    let env = crate::test_support::EnvVars::new().set("CC_SWITCH_TEST_HOME", dir.path()).set("HOME", dir.path());
    let _ = crate::settings::reload_settings();
    Home { _dir: dir, _env: env }
}

#[test]
#[serial_test::serial]
fn groups_come_from_the_skills_themselves_and_need_one_member_present() {
    let _home = home();
    let codex = [AgentId::Codex];
    let skills = vec![
        skill("pontex-drama", &codex, "1.0", &["ai-drama"]),
        skill("pontex-drama-script", &[], "1.0", &["ai-drama"]),
        skill("pdf", &codex, "1.0", &[]),
    ];
    let groups = groups(&skills);
    assert_eq!(groups.len(), 1);
    let g = &groups[0];
    assert_eq!((g.slug.as_str(), g.title.as_str()), ("ai-drama", "合集 ai-drama"));
    assert_eq!(g.members.len(), 2, "没有清单时，成员就是自己说属于它的技能");
    assert_eq!(g.members[1].on, Vec::<AgentId>::new(), "停用的成员也在");
    assert!(g.missing.is_empty() && g.outdated.is_empty());
    // 一个成员都不在：不出现
    assert!(super::groups(&skills[2..]).is_empty());
}

#[test]
#[serial_test::serial]
fn the_cached_manifest_tells_what_is_missing_and_outdated() {
    let _home = home();
    let mut m = drama();
    m.members[1].version = "1.1".into();
    store(&m);
    let skills = vec![skill("pontex-drama", &[AgentId::ClaudeCode], "1.0", &["ai-drama"]), skill("pontex-drama-script", &[AgentId::ClaudeCode], "1.0", &["ai-drama"])];
    let g = &groups(&skills)[0];
    assert_eq!(g.title, "AI 短剧全流程制作技能合集", "清单里的标题最准");
    assert_eq!(g.members.iter().map(|x| x.slug.as_str()).collect::<Vec<_>>(), ["pontex-drama", "pontex-drama-script", "pontex-drama-edit"], "按清单顺序");
    assert_eq!(g.members[0].role, "总导演");
    assert!(g.missing.is_empty(), "剪辑是可选的，没装不算缺");
    assert_eq!(g.outdated, ["pontex-drama-script"]);
    // 必装的没装：算缺
    let g = &groups(&skills[..1])[0];
    assert_eq!(g.missing, ["pontex-drama-script"]);
}

#[test]
#[serial_test::serial]
fn a_skill_in_two_collections_shows_in_both() {
    let _home = home();
    let skills = vec![skill("shared", &[AgentId::Codex], "1.0", &["one", "two"])];
    let groups = groups(&skills);
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].members[0].also, ["合集 two"]);
    assert_eq!(groups[1].members[0].also, ["合集 one"]);
}

/// 真的从网站一次装好一整套（要联网，默认跳过）。在临时 HOME 里跑，不碰本机的 Agent。
///   线上：    cargo test --lib live_collection_installs_in_one_go -- --ignored
///   本机构建：PONTEX_ONE_DEV_SKILLS=http://127.0.0.1:3403 cargo test --lib live_collection_installs_in_one_go -- --ignored
#[tokio::test]
#[ignore]
#[serial_test::serial]
async fn live_collection_installs_in_one_go() {
    let _home = home();
    let agents = [AgentId::ClaudeCode, AgentId::Codex];

    // 1. 取合集、逐个校验成员：一个都不能出错
    let ready = prepare("ai-drama").await.expect("取得到合集，成员都校验得过");
    let all: Vec<String> = ready.manifest.members.iter().map(|m| m.slug.clone()).collect();
    assert_eq!(all.len(), 5);
    let preview = ready.preview(|_| true);
    for m in &preview.members {
        assert!(m.error.is_none(), "{} 校验失败: {:?}", m.member.slug, m.error);
    }

    // 2. 一次装整套
    let results = ready.install(&agents, &all).expect("能装");
    for r in &results {
        assert!(r.error.is_none(), "{}: {:?}", r.slug, r.error);
        assert!(r.installed.len() == agents.len() && r.installed.iter().all(|i| i.ok), "{} 没装好: {:?}", r.slug, r.installed);
    }
    for m in &ready.manifest.members {
        for agent in agents {
            let dir = super::super::upstream::skills_dir(agent).unwrap().join(&m.dir);
            assert!(dir.join("SKILL.md").is_file(), "{} 不在 {}", m.slug, dir.display());
        }
    }

    // 3. 再来一次：全部是「已是最新」，没有要装的
    let again = prepare("ai-drama").await.unwrap().preview(|_| true);
    for m in &again.members {
        let targets = &m.preview.as_ref().unwrap().targets;
        for agent in agents {
            let t = targets.iter().find(|t| t.agent == agent).unwrap();
            assert_eq!(t.state, skills::Place::UpToDate, "{} 在 {agent:?} 上应该已是最新", m.member.slug);
        }
    }

    // 4. AI 工具箱里收成一行，什么都不缺，每个成员在两个 Agent 上都启用着
    let skills = toolbox::list(&agents);
    let groups = groups(&skills);
    assert_eq!(groups.len(), 1, "收成一个合集");
    let g = &groups[0];
    assert!(g.missing.is_empty(), "不缺: {:?}", g.missing);
    assert!(g.members.iter().all(|m| agents.iter().all(|a| m.on.contains(a))), "都启用着");
}
