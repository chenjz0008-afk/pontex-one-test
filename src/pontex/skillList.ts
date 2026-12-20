// AI 工具箱技能列表的排法：分组、搜索、置顶、排序。只是计算，不碰界面，方便单独测。
//
// 规则：
// - 一行 = 您自己选来装的东西：一个套件，或一个单独装的技能。随套件装进来的技能在套件里面，不单独占一行。
// - 默认按分类分组（网站上的分类，按网站的顺序）；不是 PonteX 的技能放在最后的「其他来源」。
//   也可以按名称（中文按拼音）或按安装时间，这时不分组。每组里套件在前（像访达的「文件夹在前」）。
// - 常用 = 您自己置顶的：在最上面，按置顶的先后。用了多少次我们不知道，也不去读 Agent 的对话记录来猜。
// - 开关一个技能不改变它的位置：顺序只跟分类、名称、安装时间、置顶有关。
// - 搜索：几个词都要对上（空格分开），查名称、介绍、片型、常见说法、包含的技能、所在的分类。
//   套件本身对上了显示整套；对上的是片型，展开时那个片型已经选好；只对上了其中几个技能，就只显示那几个，并且展开着。
//   几个词可以分在套件和它的技能上（「视频 字幕」：套件名有「视频」，里面的一个技能讲「字幕」）。
import type { Toolbox, ToolGroup, ToolSkill } from "./api";

export type Sort = "category" | "name" | "recent";
export type Member = ToolGroup["members"][number];
export type Entry =
  | { kind: "group"; key: string; group: ToolGroup; members: Member[]; open?: boolean; genre?: string }
  | { kind: "skill"; key: string; skill: ToolSkill };
/** 一组：网站上的一个分类，或「其他来源」。按名称、按安装时间时只有一组，id 是 ALL。 */
export type Section = { id: string; title: string; entries: Entry[] };

export const groupKey = (id: string) => `group:${id}`;
export const skillKey = (dir: string) => `skill:${dir}`;
/** 不是从 PonteX 装的技能。 */
export const OTHER = "~other";
/** PonteX 的技能，但本机的技能目录里还没有它（刚装、还没联网换新）。 */
export const UNSORTED = "~unsorted";
export const ALL = "~all";
/** 给人看的名字：技能目录里的中文名，没有就用它在 Agent 里的名字。 */
export const nameOf = (skill: ToolSkill) => skill.title || skill.name;
/** 给人看的一句介绍。 */
export const summaryOf = (skill: ToolSkill) => skill.summary || skill.description;
// 名称排序像通讯录：按首字母 A–Z 分，中文按拼音首字母和英文混在一起（「界面」在 J，「品牌」「pdf」在 P；
// 同一个字母里中文在前），数字和符号开头的放最后。拼音用系统自带的排序规则，不另带拼音库：每个字母取拼音最靠前的一个字当分界。
const pinyin = new Intl.Collator("zh-Hans-CN-u-co-pinyin", { numeric: true, sensitivity: "base" });
const LETTERS = "ABCDEFGHJKLMNOPQRSTWXYZ";
const FIRSTS = "阿八嚓哒妸发旮哈讥咔垃妈拏噢妑七呥仨他屲夕丫帀";
// 系统的拼音排序不可靠时（分界字不是从小到大）就不分首字母，只按排序规则排，不会排错。
const bucketed = [...FIRSTS].every((ch, i) => i === 0 || pinyin.compare(FIRSTS[i - 1], ch) < 0);
export function initial(name: string): string {
  const ch = name.trim().charAt(0);
  if (/[a-z]/i.test(ch)) return ch.toUpperCase();
  if (bucketed && /\p{Script=Han}/u.test(ch)) {
    let found = "";
    for (let i = 0; i < FIRSTS.length && pinyin.compare(ch, FIRSTS[i]) >= 0; i++) found = LETTERS[i];
    if (found) return found;
  }
  return "~"; // 排在 Z 后面
}
const byName = (a: string, b: string) => {
  const x = initial(a);
  const y = initial(b);
  return x === y ? pinyin.compare(a, b) : x < y ? -1 : 1;
};
export const fold = (text: string) => text.normalize("NFKC").toLowerCase();
export const terms = (query: string) => fold(query).split(/\s+/).filter(Boolean);
const hit = (words: string[], ...texts: (string | null | undefined)[]) => {
  const all = fold(texts.filter(Boolean).join("\n"));
  return words.every((w) => all.includes(w));
};

export function arrange(
  data: Pick<Toolbox, "skills" | "groups"> & { categories?: Toolbox["categories"] },
  { query = "", sort = "category", pins = [] }: { query?: string; sort?: Sort; pins?: string[] },
): { pinned: Entry[]; sections: Section[]; count: number } {
  const words = terms(query);
  const byDir = new Map(data.skills.map((s) => [s.dir, s]));
  const grouped = new Set(data.groups.flatMap((g) => g.members.flatMap((m) => (m.dir ? [m.dir] : []))));
  const added = (dir: string | null) => (dir ? byDir.get(dir)?.added ?? 0 : 0);
  const categoryTitle = (id: string | null | undefined) => (id ? data.categories?.find((c) => c.id === id)?.title : undefined);
  const skillText = (s: ToolSkill | undefined) => (s ? [s.title, s.name, s.summary, s.description, s.dir, s.example, categoryTitle(s.category)] : []);

  const groups: Entry[] = data.groups.flatMap((group) => {
    const key = groupKey(group.id);
    if (!words.length) return [{ kind: "group" as const, key, group, members: group.members }];
    // 对上的是片型：展开、选好那一种（不管名字、介绍里有没有这个词），拿那句话最快。
    const genre = group.genres?.find((g) => hit(words, g.label, g.start));
    if (genre) return [{ kind: "group" as const, key, group, members: group.members, open: true, genre: genre.id }];
    const own = [group.title, group.slug, group.description, group.category_title, categoryTitle(group.category), ...(group.aliases ?? [])];
    if (hit(words, ...own)) return [{ kind: "group" as const, key, group, members: group.members }];
    // 套件本身已经对上的词，技能那边就不用再对。
    const rest = words.filter((w) => !hit([w], ...own));
    const members = group.members.filter((m) => hit(rest, m.role, m.title, m.slug, m.note, ...skillText(m.dir ? byDir.get(m.dir) : undefined)));
    return members.length ? [{ kind: "group" as const, key, group, members, open: true }] : [];
  });
  const skills: Entry[] = data.skills
    .filter((s) => !grouped.has(s.dir) && (!words.length || hit(words, ...skillText(s))))
    .map((skill) => ({ kind: "skill" as const, key: skillKey(skill.dir), skill }));

  const name = (e: Entry) => (e.kind === "group" ? e.group.title : nameOf(e.skill));
  const time = (e: Entry) => (e.kind === "group" ? Math.max(0, ...e.group.members.map((m) => added(m.dir))) : e.skill.added ?? 0);
  const order = (a: Entry, b: Entry) => (sort === "recent" && time(b) - time(a)) || byName(name(a), name(b));

  const all = [...groups.sort(order), ...skills.sort(order)];
  const pinned = pins.flatMap((key) => all.filter((e) => e.key === key));
  const rest = all.filter((e) => !pins.includes(e.key));
  const count = all.length;
  // 搜索、按名称、按安装时间：一组。
  if (words.length || sort !== "category") return { pinned, sections: rest.length ? [{ id: ALL, title: "", entries: rest }] : [], count };

  const known = data.categories ?? [];
  const sectionOf = (e: Entry): { id: string; title: string } => {
    if (e.kind === "group") return e.group.category ? { id: e.group.category, title: e.group.category_title ?? "" } : { id: UNSORTED, title: "" };
    if (!e.skill.id) return { id: OTHER, title: "" };
    return e.skill.category ? { id: e.skill.category, title: "" } : { id: UNSORTED, title: "" };
  };
  const sections = new Map<string, Section>();
  for (const e of rest) {
    const { id, title } = sectionOf(e);
    const found = sections.get(id) ?? { id, title: known.find((c) => c.id === id)?.title || title || "", entries: [] };
    if (!found.title && title) found.title = title;
    found.entries.push(e);
    sections.set(id, found);
  }
  // 网站的顺序；网站上没有的分类（本机目录旧了）排在后面；最后是还没归类的、其他来源。
  const rank = (id: string) => {
    if (id === OTHER) return 1e6 + 1;
    if (id === UNSORTED) return 1e6;
    const at = known.findIndex((c) => c.id === id);
    return at >= 0 ? at : 1e5;
  };
  const list = [...sections.values()].sort((a, b) => rank(a.id) - rank(b.id) || byName(a.title || a.id, b.title || b.id));
  return { pinned, sections: list, count };
}

/** 把文字按搜索词切开，对上的部分标出来（大小写、全角半角都不敏感，和搜索同一个口径）。 */
export function marks(text: string, query: string): { text: string; on: boolean }[] {
  const words = terms(query);
  if (!words.length || !text) return [{ text, on: false }];
  // 逐字折叠（全角 Ａ → a），长度不变才能按位置标；个别字折叠后变长的，退回只比大小写。
  const folded = [...text].map((ch) => fold(ch)).join("");
  const lower = folded.length === text.length ? folded : text.toLowerCase();
  const on = new Array<boolean>(text.length).fill(false);
  for (const w of words) {
    for (let at = lower.indexOf(w); at >= 0; at = lower.indexOf(w, at + 1)) on.fill(true, at, at + w.length);
  }
  const out: { text: string; on: boolean }[] = [];
  for (let i = 0; i < text.length; i++) {
    const last = out[out.length - 1];
    if (last && last.on === on[i]) last.text += text[i];
    else out.push({ text: text[i], on: on[i] });
  }
  return out;
}
