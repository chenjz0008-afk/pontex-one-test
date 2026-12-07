// AI 工具箱技能列表的排法：搜索、置顶、排序。只是计算，不碰界面，方便单独测。
//
// 规则：
// - 常用 = 您自己置顶的。用了多少次我们不知道，也不去读 Agent 的对话记录来猜。
// - 置顶的在最上面，按置顶的先后（新置顶的排在后面，位置不跳来跳去）。
// - 其余：合集在前（像访达的「文件夹在前」），再是单个技能；按名称（中文按拼音）或最近安装。
// - 开关一个技能不改变它的位置：顺序只跟名称、安装时间、置顶有关。
// - 搜索：几个词都要对上（空格分开），查名称、说明、文件夹名、合集名、合集里的角色。
//   合集名对上了显示整套；只对上了其中几个成员，就只显示那几个，并且展开着。
import type { Toolbox, ToolGroup, ToolSkill } from "./api";

export type Sort = "name" | "recent";
export type Member = ToolGroup["members"][number];
export type Entry =
  | { kind: "group"; key: string; group: ToolGroup; members: Member[]; open?: boolean }
  | { kind: "skill"; key: string; skill: ToolSkill };

export const groupKey = (id: string) => `group:${id}`;
export const skillKey = (dir: string) => `skill:${dir}`;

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
  data: Pick<Toolbox, "skills" | "groups">,
  { query = "", sort = "name", pins = [] }: { query?: string; sort?: Sort; pins?: string[] },
): { pinned: Entry[]; rest: Entry[]; count: number } {
  const words = terms(query);
  const byDir = new Map(data.skills.map((s) => [s.dir, s]));
  const grouped = new Set(data.groups.flatMap((g) => g.members.flatMap((m) => (m.dir ? [m.dir] : []))));
  const added = (dir: string | null) => (dir ? byDir.get(dir)?.added ?? 0 : 0);

  const groups: Entry[] = data.groups.flatMap((group) => {
    const key = groupKey(group.id);
    if (!words.length || hit(words, group.title, group.slug)) return [{ kind: "group" as const, key, group, members: group.members }];
    const members = group.members.filter((m) => hit(words, m.role, m.title, m.slug, m.dir && byDir.get(m.dir)?.description));
    return members.length ? [{ kind: "group" as const, key, group, members, open: true }] : [];
  });
  const skills: Entry[] = data.skills
    .filter((s) => !grouped.has(s.dir) && (!words.length || hit(words, s.name, s.description, s.dir)))
    .map((skill) => ({ kind: "skill" as const, key: skillKey(skill.dir), skill }));

  const name = (e: Entry) => (e.kind === "group" ? e.group.title : e.skill.name);
  const time = (e: Entry) => (e.kind === "group" ? Math.max(0, ...e.group.members.map((m) => added(m.dir))) : e.skill.added ?? 0);
  const order = (a: Entry, b: Entry) => (sort === "recent" && time(b) - time(a)) || byName(name(a), name(b));

  const all = [...groups.sort(order), ...skills.sort(order)];
  const pinned = pins.flatMap((key) => all.filter((e) => e.key === key));
  const rest = all.filter((e) => !pins.includes(e.key));
  return { pinned, rest, count: all.length };
}

/** 把文字按搜索词切开，对上的部分标出来（大小写不敏感）。 */
export function marks(text: string, query: string): { text: string; on: boolean }[] {
  const words = terms(query);
  if (!words.length || !text) return [{ text, on: false }];
  const lower = text.toLowerCase();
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
