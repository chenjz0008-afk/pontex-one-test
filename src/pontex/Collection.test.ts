import { describe, expect, it } from "vitest";
import type { AgentId, CollectionMemberPreview, SkillTarget } from "./api";
import { alreadyThere, defaultAgents, needsWork, startOf, wanted } from "./Collection";

const target = (agent: AgentId, kind: SkillTarget["state"]["kind"], over: Partial<SkillTarget> = {}): SkillTarget =>
  ({ agent, label: agent, installed: true, verified: true, state: { kind } as SkillTarget["state"], dir: `/x/${agent}`, ...over });

const member = (slug: string, targets: SkillTarget[]): CollectionMemberPreview => ({
  slug, id: `@pontex/${slug}`, dir: slug, role: "", note: "", entry: false, optional: false, required: false, optionalNote: null, checked: true, version: "1.0",
  title: slug, disabled_in: [], error: null,
  preview: { slug, title: slug, description: "", version: "1.0", file_count: 1, bytes: 1, scripts: [], targets, collections: [] },
});

describe("合集确认窗的默认勾选", () => {
  it("装着、每个成员都验证过、有东西要装的 Agent 才默认勾上", () => {
    const members = [
      member("a", [target("claude-code", "new"), target("codex", "new"), target("gemini-cli", "new", { verified: false }), target("grok-build", "new", { installed: false })]),
      member("b", [target("claude-code", "up-to-date"), target("codex", "up-to-date"), target("gemini-cli", "new"), target("grok-build", "new", { installed: false })]),
    ];
    expect(defaultAgents(members)).toEqual(["claude-code", "codex"]);
  });

  it("没测过、但已经装着旧版的 Agent 也勾上（一起更新，免得版本不一致）；本地改过的不替用户覆盖", () => {
    const update = (agent: AgentId) => target(agent, "update", { verified: false, state: { kind: "update", from: "1.0" } });
    const members = [
      member("a", [update("codex"), target("gemini-cli", "new", { verified: false }), target("grok-build", "modified", { verified: false, state: { kind: "modified", from: "1.0" } })]),
      member("b", [target("codex", "new", { verified: false }), target("gemini-cli", "new", { verified: false }), target("grok-build", "new", { verified: false })]),
    ];
    expect(defaultAgents(members)).toEqual(["codex"]);
  });

  it("整套在某个 Agent 上都是最新的：不勾它", () => {
    const members = [member("a", [target("codex", "up-to-date")]), member("b", [target("codex", "linked")])];
    expect(defaultAgents(members)).toEqual([]);
    expect(needsWork(members[0], ["codex"])).toBe(false);
    expect(needsWork(members[1], ["codex"])).toBe(false);
  });

  it("网站写了默认不勾的可选成员：新装时不勾，本机已经装着时照常勾", () => {
    const quiet = (kind: SkillTarget["state"]["kind"]) => ({ ...member("shoot", [target("codex", kind)]), optional: true, checked: false });
    expect(wanted(quiet("new"))).toBe(false);
    expect(wanted(quiet("up-to-date"))).toBe(true);
    expect(wanted(member("edit", [target("codex", "new")]))).toBe(true);
    // 老网站的清单没有这个字段：照常勾
    expect(wanted({ ...member("edit", [target("codex", "new")]), checked: undefined as unknown as boolean })).toBe(true);
  });

  it("校验失败的成员不影响别的成员", () => {
    const broken: CollectionMemberPreview = { ...member("x", []), preview: null, error: "NETWORK" };
    expect(defaultAgents([broken, member("a", [target("codex", "update", { state: { kind: "update", from: "1.0" } })])])).toEqual(["codex"]);
  });
});

describe("装好后的那句开场白", () => {
  const genres = [
    { id: "vlog", label: "Vlog", start: "把旅行素材剪成一条抖音" },
    { id: "talking-head", label: "口播精剪", start: "这段口播去掉口误" },
  ];
  it("网页上选了片型：用那一种的", () => {
    expect(startOf({ start: "剪成能发的片子", genres }, "talking-head")).toBe("这段口播去掉口误");
  });
  it("没选、选了不认识的、或者合集没有片型：用合集的", () => {
    expect(startOf({ start: "剪成能发的片子", genres }, null)).toBe("剪成能发的片子");
    expect(startOf({ start: "剪成能发的片子", genres }, "nope")).toBe("剪成能发的片子");
    expect(startOf({ start: "我要做一集 AI 短剧" }, "vlog")).toBe("我要做一集 AI 短剧");
  });
});

describe("网页上又点了同一套（换了片型）", () => {
  const ok = (agent: AgentId) => target(agent, "up-to-date");
  it("每个装着、验证过的 Agent 上都是最新的：直接说已经装好了", () => {
    const members = [member("director", [ok("claude-code"), ok("codex"), target("gemini-cli", "new", { verified: false })]), member("edit", [ok("claude-code"), ok("codex"), target("gemini-cli", "new")])];
    expect(alreadyThere(members)).toBe(true);
  });
  it("可选的没装不算缺；可选的有新版本就要更新", () => {
    const optional = (kind: SkillTarget["state"]["kind"]) => ({ ...member("cut", [target("codex", kind, kind === "update" ? { state: { kind: "update", from: "1.0" } } : {})]), optional: true });
    expect(alreadyThere([member("director", [ok("codex")]), optional("new")])).toBe(true);
    expect(alreadyThere([member("director", [ok("codex")]), optional("update")])).toBe(false);
  });
  it("后来装的 Agent 里还没有、有成员要更新、或者还在校验：照常确认", () => {
    expect(alreadyThere([member("director", [ok("claude-code"), target("codex", "new")])])).toBe(false);
    expect(alreadyThere([member("director", [target("codex", "update", { state: { kind: "update", from: "1.0" } })])])).toBe(false);
    expect(alreadyThere([{ ...member("director", []), preview: null }])).toBe(false);
  });
});
