import { describe, expect, it } from "vitest";
import type { ToolGroup, ToolSkill } from "./api";
import { arrange, groupKey, initial, marks, skillKey } from "./skillList";

const skill = (dir: string, name: string, added: number, description = ""): ToolSkill => ({
  dir, name, description, on: ["claude-code"], id: null, version: null, collections: [], added,
});
const member = (slug: string, role: string, dir: string | null) => ({
  id: `@pontex/${slug}`, slug, title: slug, role, optional: false, dir, on: [], also: [],
});
const drama: ToolGroup = {
  id: "@pontex/collections/ai-drama", slug: "ai-drama", title: "AI 短剧全流程", flow: true,
  members: [member("drama", "总导演", "drama"), member("drama-script", "编剧", "drama-script"), member("drama-shoot", "出片", null)],
  missing: ["drama-shoot"], outdated: [],
};
const data = {
  groups: [drama],
  skills: [
    skill("drama", "AI 短剧总导演", 50),
    skill("drama-script", "短剧编剧", 300, "写剧本"),
    skill("pdf", "pdf", 100, "读、拆、合并 PDF"),
    skill("frontend", "界面视觉设计", 200, "做网页、界面时用"),
    skill("brand", "品牌手册", 10),
  ],
};
const keys = (list: { key: string }[]) => list.map((e) => e.key);

describe("工具箱技能列表", () => {
  it("合集在前；单个技能按名称排，中文按拼音，合集成员不重复出现", () => {
    const { pinned, rest, count } = arrange(data, {});
    expect(pinned).toEqual([]);
    // 界面(J) 在 P 前面；同一个首字母里中文在前、英文在后（品牌、pdf）
    expect(keys(rest)).toEqual([groupKey(drama.id), skillKey("frontend"), skillKey("brand"), skillKey("pdf")]);
    expect(count).toBe(4);
  });

  it("首字母：中文按拼音和英文混排，数字符号放最后", () => {
    expect(["界面", "pdf", "品牌", "律师", "日报", "中文", "AI 短剧", "3D 建模"].map(initial)).toEqual(["J", "P", "P", "L", "R", "Z", "A", "~"]);
  });

  it("最近安装在前：合集按成员里最晚的那个算", () => {
    expect(keys(arrange(data, { sort: "recent" }).rest)).toEqual([
      groupKey(drama.id), // 编剧 300
      skillKey("frontend"),
      skillKey("pdf"),
      skillKey("brand"),
    ]); // 时间一样时才看名称
  });

  it("置顶的按置顶先后排在最上面，不在下面重复", () => {
    const pins = [skillKey("pdf"), groupKey(drama.id), skillKey("gone")];
    const { pinned, rest } = arrange(data, { pins });
    expect(keys(pinned)).toEqual([skillKey("pdf"), groupKey(drama.id)]);
    expect(keys(rest)).toEqual([skillKey("frontend"), skillKey("brand")]);
  });

  it("开关不改变位置：顺序只看名称、时间和置顶", () => {
    const toggled = { ...data, skills: data.skills.map((s) => (s.dir === "pdf" ? { ...s, on: [] } : s)) };
    expect(keys(arrange(toggled, {}).rest)).toEqual(keys(arrange(data, {}).rest));
  });

  it("搜索：几个词都要对上；查名称、说明、文件夹名", () => {
    expect(keys(arrange(data, { query: "网页" }).rest)).toEqual([skillKey("frontend")]);
    expect(keys(arrange(data, { query: "PDF 合并" }).rest)).toEqual([skillKey("pdf")]);
    expect(keys(arrange(data, { query: "pdf 网页" }).rest)).toEqual([]);
    expect(arrange(data, { query: "ｐｄｆ" }).count).toBe(1); // 全角也能搜到
  });

  it("搜索合集：合集名对上显示整套；只对上成员就只显示那几个，并展开", () => {
    const whole = arrange(data, { query: "短剧全流程" }).rest[0];
    expect(whole.kind === "group" && whole.members.length).toBe(3);
    const part = arrange(data, { query: "剧本" }).rest;
    expect(part).toHaveLength(1);
    expect(part[0].kind === "group" && part[0].members.map((m) => m.slug)).toEqual(["drama-script"]);
    expect(part[0].kind === "group" && part[0].open).toBe(true);
    expect(keys(arrange(data, { query: "出片" }).rest)).toEqual([groupKey(drama.id)]); // 没装的成员也能搜到
  });

  it("搜索时置顶的照样排在前面", () => {
    const { pinned, rest } = arrange(data, { query: "设计 ", pins: [skillKey("frontend")] });
    expect(keys(pinned)).toEqual([skillKey("frontend")]);
    expect(rest).toEqual([]);
  });

  it("标出对上的文字", () => {
    expect(marks("读、拆、合并 PDF", "pdf 合并")).toEqual([
      { text: "读、拆、", on: false },
      { text: "合并", on: true },
      { text: " ", on: false },
      { text: "PDF", on: true },
    ]);
    expect(marks("pdf", "")).toEqual([{ text: "pdf", on: false }]);
  });
});
