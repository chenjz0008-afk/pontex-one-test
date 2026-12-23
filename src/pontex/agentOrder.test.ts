import { describe, expect, it } from "vitest";
import type { Agent, AgentId } from "./api";
import { arrange, rank } from "./agentOrder";

const DEFAULT: AgentId[] = ["claude-code", "codex", "gemini-cli", "grok-build", "workbuddy"];
const agent = (id: AgentId, usage = 0, missing = false) =>
  ({ id, usage, install: missing ? { state: "missing" } : { state: "installed", version: "1" } }) as unknown as Agent;

describe("Agent 页按常用程度排序", () => {
  it("都没用过：保持默认顺序", () => {
    expect(rank(DEFAULT.map((id) => agent(id)), [])).toEqual(DEFAULT);
  });

  it("常用的排到前面", () => {
    const list = [agent("claude-code", 1), agent("codex", 6), agent("gemini-cli", 0), agent("grok-build", 3), agent("workbuddy", 0)];
    expect(rank(list, DEFAULT)).toEqual(["codex", "grok-build", "claude-code", "gemini-cli", "workbuddy"]);
  });

  it("差不多常用的不来回换位置", () => {
    const list = [agent("claude-code", 5), agent("codex", 5.6)];
    expect(rank(list, ["claude-code", "codex"])).toEqual(["claude-code", "codex"]);
    expect(rank(list, ["codex", "claude-code"])).toEqual(["codex", "claude-code"]);
  });

  it("没装的永远在装了的后面", () => {
    const list = [agent("claude-code", 0), agent("gemini-cli", 9, true), agent("workbuddy", 0)];
    expect(rank(list, ["gemini-cli", "claude-code", "workbuddy"])).toEqual(["claude-code", "workbuddy", "gemini-cli"]);
  });

  it("上次的顺序里没有的 Agent 补在后面", () => {
    const list = DEFAULT.map((id) => agent(id));
    expect(rank(list, ["workbuddy", "codex"])).toEqual(["workbuddy", "codex", "claude-code", "gemini-cli", "grok-build"]);
  });

  it("按顺序摆，不认识的放最后", () => {
    const list = DEFAULT.map((id) => agent(id));
    expect(arrange(list, ["grok-build", "codex"]).map((a) => a.id)).toEqual(["grok-build", "codex", "claude-code", "gemini-cli", "workbuddy"]);
  });
});
