import { describe, expect, it } from "vitest";
import type { AgentId, CollectionMemberPreview, SkillTarget } from "./api";
import { defaultAgents, needsWork } from "./Collection";

const target = (agent: AgentId, kind: SkillTarget["state"]["kind"], over: Partial<SkillTarget> = {}): SkillTarget =>
  ({ agent, label: agent, installed: true, verified: true, state: { kind } as SkillTarget["state"], dir: `/x/${agent}`, ...over });

const member = (slug: string, targets: SkillTarget[]): CollectionMemberPreview => ({
  slug, id: `@pontex/${slug}`, dir: slug, role: "", note: "", entry: false, optional: false, optionalNote: null, version: "1.0",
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

  it("整套在某个 Agent 上都是最新的：不勾它", () => {
    const members = [member("a", [target("codex", "up-to-date")]), member("b", [target("codex", "linked")])];
    expect(defaultAgents(members)).toEqual([]);
    expect(needsWork(members[0], ["codex"])).toBe(false);
    expect(needsWork(members[1], ["codex"])).toBe(false);
  });

  it("校验失败的成员不影响别的成员", () => {
    const broken: CollectionMemberPreview = { ...member("x", []), preview: null, error: "NETWORK" };
    expect(defaultAgents([broken, member("a", [target("codex", "update", { state: { kind: "update", from: "1.0" } })])])).toEqual(["codex"]);
  });
});
