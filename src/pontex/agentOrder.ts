// Agent 页的顺序：常用的在前。
//
// 研究结论（Mitchell & Shneiderman 1989；Findlater & McGrenere 2004）：位置一直在变的菜单比固定的慢，
// 用户也不喜欢，问题出在「眼前的东西挪了位置」。所以：
// - 只在页面重新出现时排一次（打开 One、切回 Agent 页、从托盘把窗口叫出来），看着的时候绝不动；
// - 差不多常用的两个不换位置：后面的要明显更常用（多 25%，且至少多算 0.5 次）才排上去，不会两个来回跳；
// - 装了的永远在没装的前面；都没用过时保持原来的顺序（新用户看到的和以前一样）。
import type { Agent, AgentId } from "./api";

const KEY = "px-agent-order";
/** 后面的要比前面的常用多少，才往前挪。 */
const LEAD = 1.25;
const MARGIN = 0.5;

export function loadOrder(): AgentId[] {
  try {
    const raw = localStorage.getItem(KEY);
    const list = raw ? (JSON.parse(raw) as unknown) : null;
    return Array.isArray(list) ? (list.filter((x) => typeof x === "string") as AgentId[]) : [];
  } catch {
    return [];
  }
}

export function saveOrder(order: AgentId[]) {
  try {
    localStorage.setItem(KEY, JSON.stringify(order));
  } catch {
    // 记不住也没关系：下次按常用程度重新排。
  }
}

const installed = (a: Agent) => a.install.state !== "missing";

/** `a` 该不该排到 `b` 前面。 */
function ahead(a: Agent, b: Agent): boolean {
  if (installed(a) !== installed(b)) return installed(a);
  return (a.usage ?? 0) > (b.usage ?? 0) * LEAD + MARGIN;
}

/**
 * 从上次的顺序出发，只把明显更常用的往前挪（稳定的冒泡：分不出高下的保持原位）。
 * `previous` 里没有的 Agent 按默认顺序补在后面。
 */
export function rank(agents: Agent[], previous: AgentId[]): AgentId[] {
  const byId = new Map(agents.map((a) => [a.id, a]));
  const start = [...previous.filter((id) => byId.has(id)), ...agents.map((a) => a.id).filter((id) => !previous.includes(id))];
  const list = start.map((id) => byId.get(id)!);
  for (let moved = true; moved; ) {
    moved = false;
    for (let i = 1; i < list.length; i++) {
      if (ahead(list[i], list[i - 1])) {
        [list[i - 1], list[i]] = [list[i], list[i - 1]];
        moved = true;
      }
    }
  }
  return list.map((a) => a.id);
}

/** 按排好的顺序摆；排序之后才出现的 Agent 放最后。 */
export function arrange(agents: Agent[], order: AgentId[]): Agent[] {
  const position = new Map(order.map((id, i) => [id, i]));
  return [...agents].sort((a, b) => (position.get(a.id) ?? order.length) - (position.get(b.id) ?? order.length));
}
