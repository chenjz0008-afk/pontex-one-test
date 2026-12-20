import { describe, expect, it } from "vitest";
import type { ToolGroup, ToolSkill } from "./api";
import { ALL, arrange as sections, groupKey, initial, marks, OTHER, skillKey, UNSORTED } from "./skillList";

/** 旧测试看的是一整列：把各组接起来。 */
const arrange = (...args: Parameters<typeof sections>) => {
  const out = sections(...args);
  return { ...out, rest: out.sections.flatMap((s) => s.entries) };
};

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
  it("套件在前；单个技能按名称排，中文按拼音，合集成员不重复出现", () => {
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

  it("按分类分组：网站的顺序，还没归类的在后，其他来源最后；按名称时不分组", () => {
    const categorized = {
      categories: [{ id: "design", title: "设计与多媒体" }, { id: "video", title: "视频创作" }],
      groups: [{ ...drama, category: "video", category_title: "视频创作" }],
      skills: [
        ...data.skills.slice(0, 2),
        { ...skill("frontend", "frontend-design", 200), id: "@pontex/frontend", title: "界面视觉设计", category: "design" },
        { ...skill("viral", "viral", 1), id: "@pontex/viral", title: "爆款视频拆解", category: "video" },
        { ...skill("new", "new", 1), id: "@pontex/new" },
        skill("pdf", "pdf", 100),
      ],
    };
    const out = sections(categorized, {});
    expect(out.sections.map((s) => [s.id, s.title, keys(s.entries)])).toEqual([
      ["design", "设计与多媒体", [skillKey("frontend")]],
      ["video", "视频创作", [groupKey(drama.id), skillKey("viral")]],
      [UNSORTED, "", [skillKey("new")]],
      [OTHER, "", [skillKey("pdf")]],
    ]);
    expect(sections(categorized, { sort: "name" }).sections.map((s) => s.id)).toEqual([ALL]);
    expect(sections(categorized, { query: "设计" }).sections.map((s) => s.id)).toEqual([ALL]);
  });

  it("搜索查片型和常见说法：对上片型时展开并选好它", () => {
    const suite = {
      ...drama,
      aliases: ["公司介绍视频"],
      genres: [{ id: "factory", label: "工厂与外贸", start: "把工厂拍的素材剪成一条宣传片" }],
    };
    const both = { groups: [suite], skills: data.skills };
    const alias = arrange(both, { query: "公司介绍" }).rest[0];
    expect(alias.kind === "group" && !alias.open).toBe(true);
    const genre = arrange(both, { query: "工厂" }).rest[0];
    expect(genre.kind === "group" && [genre.open, genre.genre]).toEqual([true, "factory"]);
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

  it("几个词可以分在套件和它的技能上：「全流程 剧本」：「全流程」只在套件名里，「剧本」只在一步里", () => {
    const { rest } = arrange(data, { query: "全流程 剧本" });
    expect(keys(rest)).toEqual([groupKey(drama.id)]);
    const found = rest[0] as Extract<(typeof rest)[number], { kind: "group" }>;
    expect(found.members.map((m) => m.slug)).toEqual(["drama-script"]);
    expect(found.open).toBe(true);
  });

  it("搜分类名能找到这个分类里的技能", () => {
    const categorized = { ...data, skills: data.skills.map((s) => (s.dir === "pdf" ? { ...s, category: "office" } : s)), categories: [{ id: "office", title: "办公文档" }] };
    expect(keys(arrange(categorized, { query: "办公" }).rest)).toEqual([skillKey("pdf")]);
  });

  it("标出对上的字：全角半角、大小写都算", () => {
    expect(marks("读写 ＰＤＦ 文件", "pdf")).toEqual([{ text: "读写 ", on: false }, { text: "ＰＤＦ", on: true }, { text: " 文件", on: false }]);
  });
});
