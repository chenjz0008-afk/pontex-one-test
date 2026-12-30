// AI 工具箱：技能和 MCP 放一页，上面一个切换，默认是技能。
// 每一行右边是每个装着的 Agent 的图标：亮着 = 已启用，点一下就启用或停用（先变，后台再写）。
// MCP 页分两块：「PonteX 内置」只能开关；「你的 MCP」是从 Agent 里读进来的和自己加的。
import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, type AgentId, type McpHealth, type McpWhy, type MediaChoices, type MediaModel, type Removal, type Snapshot, type Toolbox as Data, type ToolGroup, type ToolMcp, type ToolSkill } from "./api";
import { list, reason, type T } from "./i18n";
import { pasteHint, StartLine } from "./Collection";
import { OpenButton, opensIn } from "./Launch";
import { fillHole, holes, isLocal, named, PRESETS, recognize, risks, runtimeOf, target, type Draft, type Server } from "./mcpPaste";
import { ALL, arrange, groupKey, marks, nameOf, OTHER, skillKey, summaryOf, UNSORTED, type Entry, type Member, type Section, type Sort } from "./skillList";
import { AgentGlyph, Button, Copyable, CopyButton, Dialog, MARK_TILE, Notice, useToast } from "./ui";
import githubLogo from "@/icons/extracted/github.svg";
import playwrightLogo from "@/assets/brand/playwright-logo.svg";

type Tab = "skills" | "mcp";
/** `again`：显示的是上次的结果，正在重新检查。 */
type Health = { state: McpHealth | "checking"; why?: McpWhy | null; again?: boolean };
/** 记到本机的只有查完了的结果（编号 → 能用 / 要登录 / 连不上）。 */
const settled = (all: Record<string, Health>) =>
  Object.fromEntries(Object.entries(all).filter(([, v]) => v.state !== "checking").map(([id, v]) => [id, { state: v.state, why: v.why ?? null }]));

/** One 内置的媒体 MCP（后端 `media::MCP_ID`）：地址和凭据由 One 维护，只能按 Agent 开关。 */
const BUILTIN_MCP = "pontex";
/** One 内置的「AI API 接入」：让用户做的程序运行时能调模型。同样只能按 Agent 开关。 */
const API_MCP = "pontex-api";
const BUILTINS = [BUILTIN_MCP, API_MCP];
/** 媒体 MCP 的几类能力，按这个顺序显示。 */
const ABILITIES = ["image", "video", "transcription", "speech", "music"];
/** 上次看到的已开通的能力：再看到新开通的，提示一次。 */
const CAN_KEY = "px.media.can";
type Abilities = { key: string; can: Record<string, boolean> };

/** 上次的结果：再打开工具箱时先显示它，后台再刷新，不出现「正在检查」。
 *  软件刚打开时内存里还没有：先拿后端记下的上一份（`api.toolboxCached`），一样先显示、后台换新。 */
let last: Data | null = null;
/** 各 MCP 上次检查的结果（只有编号和结果，不含配置）：打开 MCP 页先显示它，同时重新检查。 */
const HEALTH_KEY = "px.mcp.health";
const OPEN_KEY = "px-open-groups";
function readOpen(): Set<string> {
  return new Set(load<string[]>(OPEN_KEY, []));
}
/** 本机记住的小偏好（展开、置顶、排序）：读不到就用默认，写不进也不影响使用。 */
function load<V>(key: string, fallback: V): V {
  try {
    const raw = localStorage.getItem(key);
    return raw ? (JSON.parse(raw) as V) : fallback;
  } catch {
    return fallback;
  }
}
function save(key: string, value: unknown) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // 记不住也没关系，只是下次回到默认。
  }
}
const PIN_KEY = "px-pinned-skills";
const SORT_KEY = "px-skill-sort";
/** 技能到这么多个才出现搜索框和排序：一屏放得下时它们只是多余的东西。 */
const FIND_AT = 8;
/** 一个 Agent 启用的技能到这么多，它的技能清单可能放不下（Codex 占上下文的 2%，Claude Code 约 1%）。 */
const CROWD_AT = 30;
const SORTS: Sort[] = ["category", "name", "recent"];
/** 网站上的 slug；不是 PonteX 的技能没有。 */
const slugOf = (skill: ToolSkill) => (skill.id?.startsWith("@pontex/") ? skill.id.slice("@pontex/".length) : null);
/** 网站上有新版本。 */
const outdated = (skill: ToolSkill) => Boolean(skill.id && skill.latest && skill.version && skill.latest !== skill.version);
type Removing = { kind: "group"; group: ToolGroup; plan: Removal } | { kind: "skill"; skill: ToolSkill };

/** 装好以后「在 AI 工具箱里查看」：滚到它、闪一下。 */
export type Reveal = { kind: "skill" | "collection"; slug: string };

export function Toolbox({
  snapshot,
  t,
  tab,
  onTab,
  onCollection,
  onSkill,
  reveal,
  onRevealed,
}: {
  snapshot: Snapshot;
  t: T;
  tab: Tab;
  onTab: (tab: Tab) => void;
  /** 打开合集确认窗；`focus` 是只勾的那几个成员（补齐、更新）。 */
  onCollection: (slug: string, focus: string[]) => void;
  /** 打开单个技能的安装窗（安装、更新）。 */
  onSkill: (slug: string) => void;
  reveal?: Reveal | null;
  onRevealed?: () => void;
}) {
  const [data, setData] = useState<Data | null>(last);
  const [expanded, setExpanded] = useState<Set<string>>(readOpen);
  const [failed, setFailed] = useState<string | null>(null);
  const [health, setHealth] = useState<Record<string, Health>>(() => load<Record<string, Health>>(HEALTH_KEY, {}));
  // 这次打开软件以来检查过的 MCP：上次的结果只是先摆着，每个都要重新查一次。
  const checked = useRef<Set<string>>(new Set());
  const [busy, setBusy] = useState<string | null>(null);
  const [broken, setBroken] = useState<Record<string, AgentId>>({});
  const [open, setOpen] = useState<string | null>(null);
  const [fresh, setFresh] = useState<string[]>([]);
  const [editing, setEditing] = useState<ToolMcp | "new" | null>(null);
  // 输入框里的字（typed）和拿来搜的字（query）分开：用拼音输入法打字时，选字之前框里是一串字母，
  // 不拿它去搜（不然列表会一闪「没有找到 shipin」），选好字再搜。
  const [typed, setTyped] = useState("");
  const [query, setQueryOnly] = useState("");
  const setQuery = useCallback((value: string) => {
    setTyped(value);
    setQueryOnly(value);
  }, []);
  const [sort, setSort] = useState<Sort>(() => {
    const saved = load<string>(SORT_KEY, "category");
    return SORTS.includes(saved as Sort) ? (saved as Sort) : "category";
  });
  const [removing, setRemoving] = useState<Removing | null>(null);
  const [removeBusy, setRemoveBusy] = useState(false);
  const [updatingAll, setUpdatingAll] = useState(false);
  const [pins, setPins] = useState<string[]>(() => load<string[]>(PIN_KEY, []));
  const [flash, setFlash] = useState<string | null>(null);
  const [current, setCurrent] = useState(false);
  const [abilities, setAbilities] = useState<Abilities | null>(null);
  const findRef = useRef<HTMLInputElement>(null);
  const toast = useToast();
  const label = useCallback((id: AgentId) => snapshot.agents.find((a) => a.id === id)?.label ?? id, [snapshot.agents]);

  // 开关是「先变、后台再改」：改的时候正在读的那份列表是改之前的，拿回来会把开关又变回去。
  // 所以读的时候记下改过几次；读回来发现中间改过，或者还有没改完的，就不用这份，等都改完了再读一次。
  const edits = useRef(0);
  const pending = useRef(0);
  const stale = useRef(false);
  const pull = useCallback(
    (): Promise<Data | null> => {
      const at = edits.current;
      return api
        .toolbox()
        .then((next) => {
          if (edits.current !== at || pending.current > 0) {
            // 还有没改完的：等改完再读（见 optimistic）；都改完了：马上再读一次，不然列表就停在旧的那份上。
            if (pending.current > 0) stale.current = true;
            else void pullRef.current();
            return null;
          }
          setData(next);
          setFailed(null);
          setCurrent(true);
          return next;
        })
        .catch((cause) => {
          setFailed(reason(t, String(cause)));
          return null;
        });
    },
    [t],
  );
  const pullRef = useRef(pull);
  pullRef.current = pull;
  /** 一次「先变、后台再改」：改完（成功或失败）后，中间丢掉过的列表再读一次。 */
  const optimistic = useCallback(
    async <R,>(work: () => Promise<R>): Promise<R> => {
      edits.current += 1;
      pending.current += 1;
      try {
        return await work();
      } finally {
        pending.current -= 1;
        if (pending.current === 0 && stale.current) {
          stale.current = false;
          void pull();
        }
      }
    },
    [pull],
  );
  useEffect(() => {
    let fresh = false;
    if (!last)
      void api
        .toolboxCached()
        .then((saved) => !fresh && saved && setData((now) => now ?? saved))
        .catch(() => undefined);
    void pull().then(() => {
      fresh = true;
    });
  }, [pull]);
  // 这把 Key 能做哪几类：打开时查一次，回到窗口时再查（管理员可能刚在控制台开通）；新开通的报一声。
  // 返回这次查到的；查不到时 null。
  const lookAbilities = useCallback(
    () =>
      api.mediaAbilities().then((next) => {
        if (!next) return null;
        setAbilities(next);
        const now = ABILITIES.filter((k) => next.can[k]);
        const before = load<string[] | null>(CAN_KEY, null);
        const added = before ? now.filter((k) => !before.includes(k)) : [];
        // 一下子全开通了说「媒体生成」，不把五个名字排一长串。
        const names = added.length === ABILITIES.length ? t.mediaAll : list(t, added.map((k) => t.abilityNames[k]));
        if (added.length) toast({ text: t.mediaEnabled(names), sub: t.mediaEnabledSub });
        save(CAN_KEY, now);
        return next;
      }),
    [t, toast],
  );
  useEffect(() => {
    const look = () => void lookAbilities().catch(() => undefined);
    look();
    window.addEventListener("focus", look);
    return () => window.removeEventListener("focus", look);
  }, [lookAbilities]);
  // 「重新检测」：管理员在别的电脑上开通时窗口一直在前面，不会触发上面的回到窗口。开通了的由上面报，没变的说一声还没开通。
  const [rechecking, setRechecking] = useState(false);
  const recheckAbilities = async () => {
    setRechecking(true);
    try {
      const next = await lookAbilities();
      if (!next) toast({ bad: true, text: reason(t, "NETWORK") });
      else if (ABILITIES.every((k) => next.can[k] === abilities?.can[k])) toast({ info: true, text: t.stillOff });
    } catch (cause) {
      toast({ bad: true, text: reason(t, String(cause)) });
    } finally {
      setRechecking(false);
    }
  };
  // 「默认型号」下拉框：展开 PonteX 媒体生成时读一次（和 Agent 调 pontex_list_models 看到的同一份）。
  const [choices, setChoices] = useState<MediaChoices | null | "failed">(null);
  const loadChoices = useCallback(
    () =>
      api
        .mediaChoices()
        .then((found) => setChoices(found ?? "failed"))
        .catch(() => setChoices("failed")),
    [],
  );
  useEffect(() => {
    if (open === BUILTIN_MCP) void loadChoices();
  }, [open, loadChoices]);
  const pinModel = async (kind: string, model: string | null, name: string) => {
    try {
      await api.mediaPin(kind, model);
      await loadChoices();
      toast({ text: model ? t.mediaPinned(t.abilityNames[kind], name) : t.mediaFollowing(t.abilityNames[kind]), sub: t.mediaPinnedSub });
    } catch (cause) {
      toast({ bad: true, text: reason(t, String(cause)) });
    }
  };
  const missing = ABILITIES.filter((k) => abilities && !abilities.can[k]);
  const missingNames = list(t, missing.map((k) => t.abilityNames[k]));
  // 五样都没开通时说「媒体生成」，不把五个名字排一长串。
  const allMissing = missing.length === ABILITIES.length;
  const missingWhat = allMissing ? t.mediaAll : missingNames;
  useEffect(() => {
    if (data) last = data;
  }, [data]);
  // 合集清单在后台换新（缓存超过一天的才联网），有变化再取一次：「有新版本」不用等。
  const groupSlugs = data?.groups.map((g) => g.slug).join("\n") ?? "";
  const refreshed = useRef(false);
  useEffect(() => {
    if (!groupSlugs || refreshed.current) return;
    refreshed.current = true;
    void api
      .collectionRefresh(groupSlugs.split("\n"))
      .then((changed) => {
        if (changed) void pull();
      })
      .catch(() => undefined);
  }, [groupSlugs, pull]);
  // 技能目录（中文名、分类、示例、最新版本）也一样：超过一天才联网，有变化再取一次。
  useEffect(() => {
    void api
      .catalogRefresh()
      .then((changed) => {
        if (changed) void pull();
      })
      .catch(() => undefined);
  }, [pull]);

  function expand(id: string) {
    setExpanded((now) => {
      const next = new Set(now);
      if (!next.delete(id)) next.add(id);
      save(OPEN_KEY, [...next]);
      return next;
    });
  }

  function pin(key: string) {
    setPins((now) => {
      const next = now.includes(key) ? now.filter((k) => k !== key) : [...now, key];
      save(PIN_KEY, next);
      return next;
    });
  }

  function pickSort(next: Sort) {
    setSort(next);
    save(SORT_KEY, next);
  }

  // ⌘F / Ctrl+F：在技能页直接跳到搜索框。
  useEffect(() => {
    if (tab !== "skills") return;
    const onKey = (event: KeyboardEvent) => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "f" && findRef.current) {
        event.preventDefault();
        findRef.current.focus();
        findRef.current.select();
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [tab]);

  // 装好以后跳过来：等拿到最新的列表再找；找到就滚过去闪一下，最新的列表里也没有就算了。
  useEffect(() => {
    if (!reveal || !data) return;
    const group = reveal.kind === "collection" ? data.groups.find((g) => g.slug === reveal.slug) : undefined;
    const key = group ? groupKey(group.id) : reveal.kind === "skill" && data.skills.some((s) => s.dir === reveal.slug) ? skillKey(reveal.slug) : null;
    if (!key) {
      if (current) onRevealed?.();
      return;
    }
    // 属于合集的技能在合集里面：先把合集展开，再滚到那一步。
    // 刚装好的合集：展开给您看它的每一步。
    const host = reveal.kind === "skill" ? data.groups.find((g) => g.members.some((m) => m.dir === reveal.slug)) : group;
    if (host && !expanded.has(host.id)) expand(host.id);
    setQuery("");
    onRevealed?.();
    setFlash(key);
    requestAnimationFrame(() =>
      document.querySelector(`[data-key="${CSS.escape(key)}"]`)?.scrollIntoView({ block: "center", behavior: matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" }),
    );
    const done = setTimeout(() => setFlash(null), 1800);
    return () => clearTimeout(done);
    // 只在要跳的目标或列表变了时跑；展开状态是这里自己改的。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reveal, data, current, onRevealed]);

  /** 整套启用 / 停用：先变，后台再挪；能撤销，撤销是把这次改过的成员一个个改回去。 */
  async function toggleGroup(group: ToolGroup, agent: AgentId) {
    if (!data) return;
    const dirs = group.members.flatMap((m) => (m.dir ? [m.dir] : []));
    const onIn = (dir: string) => data.skills.find((s) => s.dir === dir)?.on.includes(agent) ?? false;
    // 和开关显示同一个口径：这个套件自己的技能都开着，点一下就是停用。
    const own = dirs.filter((dir) => !heldBy(group, group.members.find((m) => m.dir === dir)!, agent));
    const enabled = !(own.length ? own : dirs).every(onIn);
    // 停用时，另一个套件还在这个 Agent 里用着的共用技能留着（和后台同一条规则）：先算出来，界面不用跳一下。
    const keptBy = (m: Member) => heldBy(group, m, agent);
    const kept = enabled ? [] : group.members.filter((m) => m.dir && onIn(m.dir) && keptBy(m));
    const keptDirs = kept.map((m) => m.dir);
    const changed = dirs.filter((dir) => onIn(dir) !== enabled && !keptDirs.includes(dir));
    const before = data;
    setData((d) => d && { ...d, skills: d.skills.map((s) => (changed.includes(s.dir) ? { ...s, on: enabled ? [...s.on, agent] : s.on.filter((a) => a !== agent) } : s)) });
    const key = `group:${group.id}:${agent}`;
    const slow = setTimeout(() => setBusy(key), 300);
    try {
      await optimistic(() => api.collectionToggle(group.id, agent, enabled));
      toast({
        text: t.collectionToggled(label(agent), enabled, group.title),
        sub: kept.length ? t.stillOnWith(kept.map(nameOfMember), keptBy(kept[0])!.title) : undefined,
        undo: () => Promise.all(changed.map((dir) => api.skillToggle(dir, agent, !enabled))).finally(pull),
      });
    } catch (cause) {
      setData(before);
      toast({ bad: true, text: `${t.toggleFailed(label(agent))}：${reason(t, String(cause))}` });
    } finally {
      clearTimeout(slow);
      setBusy(null);
      void pull();
    }
  }

  // MCP 页打开时自己检查一遍能不能连上，不用点。
  // 打开时的例行检查：查过的照旧显示上次的结果，点外加一圈「正在重新检查」；没查过的才是灰点「正在检查」。
  // `forget`：刚改了配置、或者您点了「重新检查」，上次的结果不算数了，直接显示「正在检查」。
  const check = useCallback((ids: string[], forget = false) => {
    if (!ids.length) return;
    ids.forEach((id) => checked.current.add(id));
    setHealth((h) => ({ ...h, ...Object.fromEntries(ids.map((id) => [id, !forget && h[id] && h[id].state !== "checking" ? { ...h[id], again: true } : { state: "checking" as const }])) }));
    void api
      .mcpCheck(ids)
      .then((rows) =>
        setHealth((h) => {
          const next = { ...h, ...Object.fromEntries(rows.map(([id, state, why]) => [id, { state, why }])) };
          save(HEALTH_KEY, settled(next));
          return next;
        }),
      )
      .catch(() => setHealth((h) => ({ ...h, ...Object.fromEntries(ids.map((id) => [id, { state: "failed" as const }])) })));
  }, []);
  const mcpIds = useMemo(() => data?.mcps.map((m) => m.id).join("\n") ?? "", [data]);
  // 删掉的 MCP：记下的结果也不要了。
  useEffect(() => {
    if (!mcpIds) return;
    const keep = new Set(mcpIds.split("\n"));
    const saved = load<Record<string, Health>>(HEALTH_KEY, {});
    if (Object.keys(saved).some((id) => !keep.has(id))) save(HEALTH_KEY, Object.fromEntries(Object.entries(saved).filter(([id]) => keep.has(id))));
  }, [mcpIds]);
  useEffect(() => {
    if (tab === "mcp" && mcpIds) check(mcpIds.split("\n").filter((id) => !checked.current.has(id)));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tab, mcpIds]);

  async function toggle(kind: Tab, id: string, agent: AgentId, on: boolean) {
    if (!data) return;
    const key = `${kind}:${id}:${agent}`;
    const flip = (enabled: boolean) => (row: { on: AgentId[] }) => ({ ...row, on: enabled ? [...row.on, agent] : row.on.filter((a) => a !== agent) });
    const apply = (enabled: boolean) =>
      setData((d) =>
        d && {
          ...d,
          skills: kind === "skills" ? d.skills.map((s) => (s.dir === id ? { ...s, ...flip(enabled)(s) } : s)) : d.skills,
          mcps: kind === "mcp" ? d.mcps.map((m) => (m.id === id ? { ...m, ...flip(enabled)(m) } : m)) : d.mcps,
        },
      );
    apply(!on);
    setBroken((b) => Object.fromEntries(Object.entries(b).filter(([k]) => k !== `${kind}:${id}`)));
    const slow = setTimeout(() => setBusy(key), 300);
    try {
      await optimistic(() => (kind === "skills" ? api.skillToggle(id, agent, !on) : api.mcpToggle(id, agent, !on)));
    } catch (cause) {
      apply(on);
      setBroken((b) => ({ ...b, [`${kind}:${id}`]: agent }));
      toast({ bad: true, text: `${t.toggleFailed(label(agent))}：${reason(t, String(cause))}` });
    } finally {
      clearTimeout(slow);
      setBusy(null);
    }
  }

  async function remove(mcp: ToolMcp) {
    try {
      await api.mcpDelete(mcp.id);
      setOpen(null);
      await pull();
      toast({
        text: t.mcpDeleted(mcp.name),
        sub: t.mcpDeletedSub,
        undo: () => api.mcpSave(mcp.id, mcp.name, mcp.server, mcp.on).then(pull),
      });
    } catch (cause) {
      toast({ bad: true, text: reason(t, String(cause)) });
    }
  }

  /** locked：套件里导演离不开的岗位，只显示开没开，开关跟着整套那一行。 */
  const toggles = (kind: Tab, id: string, on: AgentId[], agents: AgentId[], locked = false) => (
    <span className="toggles">
      {agents.map((agent) => {
        const lit = on.includes(agent);
        const fail = broken[`${kind}:${id}`] === agent;
        return (
          <button
            key={agent}
            type="button"
            role="switch"
            aria-checked={lit}
            aria-disabled={locked || undefined}
            aria-label={`${label(agent)}`}
            className={`tg${lit ? " on" : ""}${locked ? " locked" : ""}${busy === `${kind}:${id}:${agent}` ? " busy" : ""}${fail ? " fail" : ""}`}
            data-tip={fail ? t.toggleFailed(label(agent)) : locked ? t.collectionFollows(label(agent), lit) : t.toggleTip(label(agent), lit)}
            onClick={() => !locked && void toggle(kind, id, agent, lit)}
          >
            <AgentGlyph id={agent} />
          </button>
        );
      })}
    </span>
  );

  const mcpRow = (mcp: ToolMcp) => {
    if (!data) return null;
    const h = health[mcp.id] ?? { state: "checking" };
    const tone = (h.state === "ok" ? "ok" : h.state === "login" ? "warn" : h.state === "failed" ? "bad" : "pulse") + (h.again ? " again" : "");
    const builtin = mcp.id === BUILTIN_MCP;
    const apiRow = mcp.id === API_MCP;
    const ours = builtin || apiRow;
    // 第二行：能用时是它在做什么 / 连到哪；不能用时直接说怎么了。
    const sub =
      h.state === "login"
        ? { cls: "warn", text: t.mcpNeedLogin, how: open !== mcp.id ? t.howToLogin : undefined }
        : h.state === "failed"
          ? { cls: "bad", text: t.mcpWhy[h.why ?? "command"] }
          : builtin && missing.length
            ? { cls: "", text: t.mediaMissingShort(allMissing ? null : missingNames), how: open !== mcp.id ? t.howToEnable : undefined }
            : { cls: ours ? "" : "path", text: apiRow ? t.apiMcpShort : builtin ? t.mediaMcpShort : target(mcp.server) };
    return (
      <li key={mcp.id} className={fresh.includes(mcp.id) ? "fresh" : undefined}>
        <div className="agent-row">
          <button type="button" className="agent-main" aria-expanded={open === mcp.id} onClick={() => setOpen(open === mcp.id ? null : mcp.id)}>
            <McpIcon builtin={ours} name={mcp.name} server={mcp.server} />
            <span className="agent-text">
              <strong>
                <span className={`dot ${tone}`} title={h.again ? `${t.health[h.state]} · ${t.rechecking}` : t.health[h.state]} aria-hidden />
                {apiRow ? t.apiMcp : builtin ? t.mediaMcp : mcp.name}
              </strong>
              <small className={sub.cls || undefined}>
                {sub.text}
                {/* 怎么办：收起时像链接一样提示能点开；展开后说明就在下面，不再重复。 */}
                {"how" in sub && sub.how && <> · <span className="inline-link">{sub.how}</span></>}
              </small>
            </span>
          </button>
          <div className="agent-actions">{toggles("mcp", mcp.id, mcp.on, data.mcp_agents)}</div>
        </div>
        {open === mcp.id && (
          <div className="detail">
            {h.state === "login" && <LoginSteps t={t} name={mcp.name} agents={mcp.on} label={label} />}
            {/* 点「怎么开通」进来的：怎么办放最上面，和 Agent 页 Gemini CLI 那一处同一套（一段话 + 复制给管理员 + 打开控制台 + 重新检测）。 */}
            {builtin && abilities && missing.length > 0 && (
              <>
                <p className="note" style={{ marginTop: 0 }}>
                  {t.mediaMissing(missingWhat, abilities.key).map((line) => <span key={line} className="note-line">{line}</span>)}
                </p>
                <div className="row" style={{ marginBottom: 12 }}>
                  <CopyButton text={t.mediaAdminText(missingNames, abilities.key)} label={t.mediaCopyForAdmin} done={t.copied} />
                  <Button kind="quiet" onClick={() => void api.open("console")}>{t.mediaOpenConsole} ↗</Button>
                  <Button kind="quiet" busy={rechecking} onClick={() => void recheckAbilities()}>{t.recheck}</Button>
                </div>
              </>
            )}
            {h.state === "failed" && (
              <div className="row" style={{ marginTop: 0, marginBottom: 12 }}>
                {(h.why === "node" || h.why === "uv") && <Button kind="plain" onClick={() => void api.open(`runtime-${h.why}`)}>{t.mcpHowInstall(h.why === "node" ? "Node.js" : "uv")} ↗</Button>}
                {h.why === "auth" && !ours && <Button kind="plain" onClick={() => setEditing(mcp)}>{t.mcpChangeKey}</Button>}
                <Button kind="quiet" onClick={() => check([mcp.id], true)}>{t.mcpRecheck}</Button>
              </div>
            )}
            <dl>
              {/* 内置的不写在哪运行：上面分组已经写了「PonteX 内置」，程序路径对用户也没有意义。用户自己加的照旧显示，方便核对跑的是什么 */}
              {!ours && (
                <>
                  <dt>{isLocal(mcp.server) ? t.mcpRunsLocal : t.mcpConnects}</dt>
                  <dd className="path">{target(mcp.server)}</dd>
                </>
              )}
              <dt>{t.enabledIn}</dt>
              <dd>{list(t, mcp.on.map(label)) || "—"}</dd>
              {builtin && <MediaDefaults t={t} choices={choices} onPin={pinModel} />}
            </dl>
            {/* 只说怎么用，不列项目：接入、上线、换 Key、移除都跟 Agent 说一声。 */}
            {apiRow && (
              <div className="api-empty">
                <p>{t.apiEmpty}</p>
                <Copyable text={t.apiExample} t={t} />
                <p>{t.apiMore}</p>
              </div>
            )}
            {ours ? (
              <p className="note">{t.mediaMcpNote}</p>
            ) : (
              <div className="row">
                <Button kind="plain" onClick={() => setEditing(mcp)}>{t.edit}</Button>
                <Button kind="danger" onClick={() => void remove(mcp)}>{t.remove}</Button>
              </div>
            )}
          </div>
        )}
      </li>
    );
  };

  const onOf = (dir: string) => data?.skills.find((s) => s.dir === dir)?.on ?? [];
  const byDir = useMemo(() => new Map((data?.skills ?? []).map((s) => [s.dir, s])), [data]);
  const builtin = data?.mcps.find((m) => m.id === BUILTIN_MCP);
  // 单独装的技能（不在任何套件里）：更新、计数都按它算。
  const inGroups = useMemo(() => new Set((data?.groups ?? []).flatMap((g) => g.members.flatMap((m) => (m.dir ? [m.dir] : [])))), [data]);
  const newerGroups = data?.groups.filter((g) => g.outdated.length > 0) ?? [];
  const newerSkills = data?.skills.filter((s) => !inGroups.has(s.dir) && outdated(s)) ?? [];
  const newerCount = newerGroups.length + newerSkills.length;
  const onlyNewer = newerCount === 1 ? (newerGroups[0]?.title ?? nameOf(newerSkills[0])) : null;
  // 每个 Agent 已启用几个技能：Agent 的清单是按技能算的。
  const enabledIn = (agent: AgentId) => data?.skills.filter((s) => s.on.includes(agent)).length ?? 0;
  const crowded = data?.skill_agents.filter((a) => enabledIn(a) >= CROWD_AT) ?? [];

  async function turnOnMedia(agents: AgentId[]) {
    try {
      for (const agent of agents) await api.mcpToggle(BUILTIN_MCP, agent, true);
      toast({ text: t.mediaTurnedOn(list(t, agents.map(label))) });
    } catch (cause) {
      toast({ bad: true, text: reason(t, String(cause)) });
    } finally {
      void pull();
    }
  }

  async function askRemoveGroup(group: ToolGroup) {
    try {
      setRemoving({ kind: "group", group, plan: await api.collectionRemoval(group.id) });
    } catch (cause) {
      toast({ bad: true, text: reason(t, String(cause)) });
    }
  }

  async function confirmRemove() {
    if (!removing) return;
    setRemoveBusy(true);
    try {
      if (removing.kind === "group") await api.collectionRemove(removing.group.id);
      else await api.skillDelete(removing.skill.dir);
      const name = removing.kind === "group" ? removing.group.title : nameOf(removing.skill);
      setRemoving(null);
      toast({ text: t.removed(name), sub: t.removeBackup });
    } catch (cause) {
      toast({ bad: true, text: reason(t, String(cause)) });
    } finally {
      setRemoveBusy(false);
      void pull();
    }
  }

  /** 全部更新：只换内容的一次装好；要新增技能的打开确认窗给您看。已经停用的 Agent 不动（只更新装着的那几份）。 */
  async function updateAll() {
    if (!data || updatingAll) return;
    setUpdatingAll(true);
    const changing = (kind: string) => kind === "update" || kind === "modified";
    let groups = 0;
    let skills = 0;
    const failed: string[] = [];
    const later = newerGroups.filter((g) => g.missing.length > 0);
    try {
      for (const group of newerGroups.filter((g) => !g.missing.length)) {
        try {
          const preview = await api.collectionPrepare(group.slug);
          const members = preview.members.filter((m) => m.preview && group.outdated.includes(m.slug));
          const agents = [...new Set(members.flatMap((m) => m.preview!.targets.filter((x) => changing(x.state.kind)).map((x) => x.agent)))];
          if (!agents.length) continue;
          const done = await api.collectionCommit(group.slug, agents, members.map((m) => m.slug));
          if (done.some((r) => r.error || r.installed.some((x) => !x.ok))) failed.push(`「${group.title}」`);
          else groups++;
        } catch {
          failed.push(`「${group.title}」`);
        }
      }
      for (const skill of newerSkills) {
        const slug = slugOf(skill)!;
        try {
          const preview = await api.skillPrepare(slug);
          const agents = preview.targets.filter((x) => changing(x.state.kind)).map((x) => x.agent);
          if (!agents.length) continue;
          const done = await api.skillCommit(slug, agents);
          if (done.some((x) => !x.ok)) failed.push(`「${nameOf(skill)}」`);
          else skills++;
        } catch {
          failed.push(`「${nameOf(skill)}」`);
        }
      }
    } finally {
      setUpdatingAll(false);
      await pull();
    }
    if (groups + skills > 0) toast({ text: t.updatedAll(groups, skills, groups + skills === 1 && newerCount === 1 ? onlyNewer : null) });
    if (failed.length) toast({ bad: true, text: t.updateFailed(failed.join(t.lang === "zh" ? "" : ", ")) });
    if (later.length) onCollection(later[0].slug, later[0].outdated);
  }

  /** 每行最前面一个 34px 的图形格，和 Agent 页的图标同宽：标题在两页都从同一条线开始。 */
  const tile = (kind: "skill" | "set") => (
    <span className={`tile ${kind}`} aria-hidden>
      <svg viewBox="0 0 24 24" width="17" height="17" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round">
        {kind === "set" ? (
          <>
            <path d="M12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83Z" />
            <path d="m22 12.65-9.17 4.16a2 2 0 0 1-1.66 0L2 12.65" />
            <path d="m22 17.65-9.17 4.16a2 2 0 0 1-1.66 0L2 17.65" />
          </>
        ) : (
          <>
            <path d="M14 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8Z" />
            <path d="M14 2v6h6M16 13H8M16 17H8M10 9H8" />
          </>
        )}
      </svg>
    </span>
  );

  /** 置顶按钮：平时藏着，指到这一行（或用键盘走到）才出现；置顶了一直亮着。 */
  const pinButton = (key: string, name: string) => {
    const on = pins.includes(key);
    return (
      <button type="button" className={`pin${on ? " on" : ""}`} aria-pressed={on} aria-label={t.pinLabel(name, on)} data-tip={t.pinTip(on)} onClick={() => pin(key)}>
        <svg viewBox="0 0 24 24" width="15" height="15" fill={on ? "currentColor" : "none"} stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
          <path d="M12 17v5" />
          <path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z" />
        </svg>
      </button>
    );
  };
  /** 搜索时把对上的字标出来。 */
  const hl = (text: string) => marks(text, query).map((part, i) => (part.on ? <mark key={i}>{part.text}</mark> : part.text));

  /** 共用的说法：「与「A」共用」「与「A」「B」共用」「与「A」等 3 个套件共用」。 */
  /** 停用 group 时，m 会不会因为另一个套件还在这个 Agent 里用着而留下。和后台同一条规则。 */
  const heldBy = (group: ToolGroup, m: Member, agent: AgentId) =>
    data?.groups.find(
      (g) =>
        g.id !== group.id &&
        g.members.some((x) => x.id === m.id) &&
        g.members.some((x) => x.dir && !group.members.some((y) => y.id === x.id) && onOf(x.dir).includes(agent)),
    );
  const nameOfMember = (m: Member) => m.role || (m.dir ? byDir.get(m.dir)?.title : null) || m.title;
  const agentsOf = (dirs: string[]) => (data ? data.skill_agents.filter((a) => dirs.some((dir) => onOf(dir).includes(a))) : []);

  /** 粘到哪里、还没打开怎么办：只说这一套（这个技能）启用了的 Agent；一个都没启用就说全部。 */
  const hint = (dirs: string[]) => {
    if (!data) return null;
    const on = agentsOf(dirs);
    const agents = on.length ? on : data.skill_agents;
    const openers = snapshot.agents.filter((a) => agents.includes(a.id) && opensIn(a));
    return (
      <>
        {pasteHint(t, agents)}
        {openers.length > 0 && (
          <span className="open-links">
            {t.notOpenYet}
            {openers.map((a, i) => (
              <Fragment key={a.id}>
                {i > 0 && <span aria-hidden> · </span>}
                <OpenButton agent={a} t={t} firstTime={!snapshot.prefs.launched_once} link={t.openAgent(a.label)} />
              </Fragment>
            ))}
          </span>
        )}
      </>
    );
  };

  /** 第二行只说一件事，按先后：缺少技能 → 需要启用媒体生成 → 有新版本 → 能做什么。要处理的事，按钮放在开关左边。 */
  type Status = { text: string; tone?: "warn"; act?: { label: string; run: () => void } };
  const groupStatus = (group: ToolGroup): Status => {
    const missing = group.members.filter((m) => !m.dir && !m.optional);
    if (missing.length) return { text: t.missingSkills(missing.map(nameOfMember)), tone: "warn", act: { label: t.install, run: () => onCollection(group.slug, group.missing) } };
    const media = group.media && builtin ? agentsOf(group.members.flatMap((m) => (m.dir ? [m.dir] : []))).filter((a) => data!.mcp_agents.includes(a) && !builtin.on.includes(a)) : [];
    if (media.length) return { text: t.mediaNeeded(list(t, media.map(label))), tone: "warn", act: { label: t.mediaTurnOn, run: () => void turnOnMedia(media) } };
    if (group.outdated.length) return { text: t.newVersion(null), act: { label: t.collectionUpdate, run: () => onCollection(group.slug, group.outdated) } };
    const genres = group.genres ?? [];
    if (genres.length > 1) return { text: t.genreSummary(genres.slice(0, 3).map((g) => g.label), genres.length, group.variant_label || t.variantDefault) };
    if (group.description) return { text: group.description };
    if (group.flow && group.members.every((m) => m.role)) return { text: t.flowSummary(group.members.map((m) => m.role)) };
    return { text: t.collectionSkills(group.members.length) };
  };
  const skillStatus = (skill: ToolSkill): Status => {
    const slug = slugOf(skill);
    if (slug && outdated(skill)) return { text: t.newVersion(skill.latest ?? null), act: { label: t.collectionUpdate, run: () => onSkill(slug) } };
    return { text: summaryOf(skill) };
  };
  const statusAct = (status: Status) =>
    status.act && (
      <button type="button" className="btn plain row-act" onClick={status.act.run}>
        {status.act.label}
      </button>
    );

  /** 一行的左半边：图形格、名字（能展开）、第二行。套件和单个技能长得一样。 */
  const head = (key: string, kind: "skill" | "set", title: string, status: Status, open: boolean, locked: boolean, tip?: string) => (
    <div className="agent-main group-main">
      {tile(kind)}
      <span className="agent-text">
        <strong>
          <button type="button" className="expand" aria-expanded={open} disabled={locked} title={tip} onClick={() => expand(key)}>
            {hl(title)}
            <svg className="chev" viewBox="0 0 16 16" width="12" height="12" aria-hidden>
              <path d="M6 3.5 10.5 8 6 12.5" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" />
            </svg>
          </button>
        </strong>
        <small className={`group-sub${status.tone ? ` ${status.tone}` : ""}`} title={status.text}>{hl(status.text)}</small>
      </span>
    </div>
  );

  /** 展开后最底下一行：在网站上查看 · 移除。 */
  const foot = (links: { label: string; run: () => void; danger?: boolean; out?: boolean }[]) => (
    <div className="unfold-foot">
      {links.map((l, i) => (
        <Fragment key={l.label}>
          {i > 0 && <span aria-hidden className="sep">·</span>}
          <button type="button" className={`foot-link${l.danger ? " danger" : ""}`} onClick={l.run}>
            {l.label}
            {l.out && " ↗"}
          </button>
        </Fragment>
      ))}
    </div>
  );

  const groupRow = (entry: Extract<Entry, { kind: "group" }>) => {
    if (!data) return null;
    const group = entry.group;
    const open = entry.open || expanded.has(group.id);
    const present = group.members.flatMap((m) => (m.dir ? [m.dir] : []));
    const status = groupStatus(group);
    // 搜索时只对上了几个技能：只列那几个；对上的是片型或套件本身，整个展开。
    const whole = !entry.open || Boolean(entry.genre);
    const related = group.related ?? [];
    // 全都必需时说一次（写在「包含 N 个技能」后面），不在每一行重复；有可选的才逐行写「必需」。
    const allRequired = group.members.every((m) => m.required);
    // 共用也只说一次：同样和哪几个套件共用的技能合成一句。
    const shared = new Map<string, Member[]>();
    for (const m of entry.members) if (m.dir && m.also.length) shared.set(m.also.join("\n"), [...(shared.get(m.also.join("\n")) ?? []), m]);
    return (
      <li key={entry.key} className={`group${flash === entry.key ? " flash" : ""}${open ? " opened" : ""}`} data-key={entry.key}>
        <div className="agent-row">
          {head(group.id, "set", group.title, status, open, Boolean(entry.open))}
          <div className="agent-actions">
            {statusAct(status)}
            {pinButton(entry.key, group.title)}
            <span className="toggles">
              {data.skill_agents.map((agent) => {
                // 共用技能还被另一个套件在这个 Agent 里用着时，不算这个套件的开关状态：停用后显示「已停用」，不显示「部分启用」。
                const own = present.filter((dir) => !heldBy(group, group.members.find((m) => m.dir === dir)!, agent));
                const counted = own.length ? own : present;
                const lit = counted.filter((dir) => onOf(dir).includes(agent)).length;
                const all = lit === counted.length;
                const part = lit > 0 && !all;
                return (
                  <button
                    key={agent}
                    type="button"
                    role="switch"
                    aria-checked={part ? "mixed" : all}
                    aria-label={label(agent)}
                    className={`tg${all ? " on" : part ? " part" : ""}${busy === `group:${group.id}:${agent}` ? " busy" : ""}`}
                    data-tip={part ? t.collectionPartlyOn(label(agent)) : t.toggleTip(label(agent), all)}
                    onClick={() => void toggleGroup(group, agent)}
                  >
                    <AgentGlyph id={agent} />
                  </button>
                );
              })}
            </span>
          </div>
        </div>
        {open && (
          <div className="unfold">
            {whole && (group.start || group.genres?.length) && (
              <StartLine
                key={entry.genre ?? ""}
                start={group.start ?? null}
                genres={group.genres}
                initial={entry.genre}
                variant={group.variant_label}
                hint={hint(present)}
                t={t}
              />
            )}
            <p className="unfold-head">
              {t.contains(group.members.length)}
              {allRequired && <span className="head-note">{t.allRequired}</span>}
            </p>
            <ul className={`members${group.flow ? " flow" : ""}`}>
              {entry.members.map((m) => {
                const skill = m.dir ? byDir.get(m.dir) : undefined;
                const what = m.note || (skill ? summaryOf(skill) : "");
                const sub = !m.dir ? (m.optional ? t.collectionOptionalMissing : t.collectionNotInstalled) : what;
                return (
                  <li
                    key={m.id}
                    data-key={m.dir ? skillKey(m.dir) : undefined}
                    className={[m.dir ? "" : "absent", m.dir && flash === skillKey(m.dir) ? "flash" : ""].filter(Boolean).join(" ") || undefined}
                  >
                    <div className="agent-row">
                      <div className="agent-main">
                        <span className="step-col" aria-hidden>
                          {group.flow ? <span className="step">{group.members.indexOf(m) + 1}</span> : <span className="dot-step" />}
                        </span>
                        <span className="agent-text">
                          <strong title={t.agentName(skill?.name ?? m.slug)}>{hl(nameOfMember(m))}</strong>
                          {sub && <small>{hl(sub)}</small>}
                        </span>
                      </div>
                      <div className="agent-actions">
                        {!m.dir ? (
                          <button type="button" className="btn plain row-act" onClick={() => onCollection(group.slug, [m.slug])}>{t.install}</button>
                        ) : m.required ? (
                          !allRequired && <span className="req" data-tip={t.requiredTip}>{t.required}</span>
                        ) : (
                          toggles("skills", m.dir, onOf(m.dir), data.skill_agents)
                        )}
                      </div>
                    </div>
                  </li>
                );
              })}
            </ul>
            {[...shared.values()].map((ms) => (
              <p key={ms[0].id} className="unfold-note">
                {t.sharedLine(ms.map(nameOfMember), ms[0].also)}
              </p>
            ))}
            {whole && related.length > 0 && (
              <>
                <p className="unfold-head">{t.collectionOffer}</p>
                <ul className="members">
                  {related.map((r) => (
                    <li key={r.slug}>
                      <div className="agent-row">
                        <div className="agent-main">
                          <span className="step-col" aria-hidden><span className="dot-step plus">+</span></span>
                          <span className="agent-text">
                            <strong>{hl(r.dir ? nameOf(byDir.get(r.dir)!) : r.title)}</strong>
                            {r.note && <small>{r.note}</small>}
                          </span>
                        </div>
                        <div className="agent-actions">
                          {r.dir ? <span className="req">{t.installed}</span> : <button type="button" className="btn plain row-act" onClick={() => onSkill(r.slug)}>{t.install}</button>}
                        </div>
                      </div>
                    </li>
                  ))}
                </ul>
              </>
            )}
            {whole &&
              foot([
                { label: t.viewOnSite, out: true, run: () => void api.open("collection-page", undefined, group.slug) },
                { label: t.removeSuite, danger: true, run: () => void askRemoveGroup(group) },
              ])}
          </div>
        )}
      </li>
    );
  };

  const skillRow = (entry: Extract<Entry, { kind: "skill" }>) => {
    if (!data) return null;
    const skill = entry.skill;
    const open = expanded.has(entry.key);
    const status = skillStatus(skill);
    const slug = slugOf(skill);
    const name = nameOf(skill);
    return (
      <li key={entry.key} data-key={entry.key} className={`${flash === entry.key ? "flash" : ""}${open ? " opened" : ""}`.trim() || undefined}>
        <div className="agent-row">
          {head(entry.key, "skill", name, status, open, false, skill.title && skill.title !== skill.name ? t.agentName(skill.name) : undefined)}
          <div className="agent-actions">
            {statusAct(status)}
            {pinButton(entry.key, name)}
            {toggles("skills", skill.dir, skill.on, data.skill_agents)}
          </div>
        </div>
        {open && (
          <div className="unfold">
            {skill.example ? (
              <StartLine start={skill.example} hint={hint([skill.dir])} t={t} />
            ) : (
              // 第二行放不下的长介绍，展开后看全文；短的第二行已经说完了，不再重复。
              summaryOf(skill).length > 48 && <p className="unfold-text">{summaryOf(skill)}</p>
            )}
            {slug ? (
              foot([
                ...(outdated(skill) ? [{ label: t.viewChanges, out: true, run: () => void api.open("skill-changes", undefined, slug) }] : []),
                { label: t.viewOnSite, out: true, run: () => void api.open("skill-page", undefined, slug) },
                { label: t.removeSkill, danger: true, run: () => setRemoving({ kind: "skill", skill }) },
              ])
            ) : (
              <p className="unfold-foot quiet">{t.agentName(skill.dir)}</p>
            )}
          </div>
        )}
      </li>
    );
  };

  const skills = tab === "skills";
  // 技能多了才有搜索和排序；正在搜的时候即使删到只剩几个也保留着。
  const findable = Boolean(data && (data.skills.length >= FIND_AT || typed));
  const view = data
    ? { ...arrange(data, { query: findable ? query : "", sort: findable ? sort : "name", pins }), searching: findable && query.trim().length > 0 }
    : null;
  const sortName = (x: Sort) => (x === "category" ? t.sortCategory : x === "recent" ? t.sortRecent : t.sortName);
  // 看得见的是一段文字加小箭头（宽度跟着文字走）；上面叠一个透明的原生下拉，菜单和键盘操作都是系统的。
  const sorter = findable ? (
    <span className="sorter">
      {sortName(sort)}
      <svg viewBox="0 0 16 16" width="11" height="11" aria-hidden>
        <path d="m4.5 6.5 3.5 3.5 3.5-3.5" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
      <select value={sort} aria-label={t.sortLabel} onChange={(event) => pickSort(event.target.value as Sort)}>
        {SORTS.map((x) => (
          <option key={x} value={x}>{sortName(x)}</option>
        ))}
      </select>
    </span>
  ) : null;
  const row = (entry: Entry) => (entry.kind === "group" ? groupRow(entry) : skillRow(entry));
  const sectionTitle = (section: Section) =>
    section.id === OTHER ? t.otherSources : section.id === UNSORTED ? t.unsorted : section.id === ALL ? t.othersHead : section.title || section.id;
  // MCP 页最上面那一组的标题右边：「启用于」和各 Agent 的图标（列头）。
  const mcpColumns = data && (
    <span className="col-counts">
      <span className="col-label">{t.enabledIn}</span>
      <span className="toggles">
        {data.mcp_agents.map((agent) => (
          <span key={agent} className="cnt" data-tip={label(agent)} aria-label={label(agent)}>
            <AgentGlyph id={agent} />
          </span>
        ))}
      </span>
    </span>
  );
  // 先显示的上次那份没带 MCP：MCP 页等真的列表到了再显示（短短一下，显示占位行）。
  const mcpData = data && !data.partial ? data : null;
  const builtins = BUILTINS.flatMap((id) => data?.mcps.filter((m) => m.id === id) ?? []);
  const mine = data?.mcps.filter((m) => !BUILTINS.includes(m.id)) ?? [];
  return (
    <section>
      <h1 className="sr-only">{t.tabToolbox}</h1>
      <div className="page-head">
        <div className="segment ext-seg" role="tablist">
          <button role="tab" type="button" aria-selected={skills} className={skills ? "on" : undefined} onClick={() => onTab("skills")}>
            {t.skillsTab}
            <span className="count">{data?.skills.length ?? "–"}</span>
          </button>
          <button role="tab" type="button" aria-selected={!skills} className={skills ? undefined : "on"} onClick={() => onTab("mcp")}>
            {t.mcpTab}
            <span className="count">{mcpData?.mcps.length ?? "–"}</span>
          </button>
        </div>
        {skills && findable && (
          <label className="find">
            <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden>
              <circle cx="7" cy="7" r="4.6" fill="none" stroke="currentColor" strokeWidth="1.5" />
              <path d="m10.5 10.5 3 3" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
            </svg>
            <input
              ref={findRef}
              type="search"
              value={typed}
              placeholder={t.searchSkills(data?.skills.length ?? 0)}
              aria-label={t.searchSkills(data?.skills.length ?? 0)}
              spellCheck={false}
              autoComplete="off"
              onChange={(event) => {
                setTyped(event.target.value);
                if (!(event.nativeEvent as InputEvent).isComposing) setQueryOnly(event.target.value);
              }}
              onCompositionEnd={(event) => setQueryOnly(event.currentTarget.value)}
              onKeyDown={(event) => {
                // 输入法还在选字：Esc 是取消选字，交给输入法。
                if (event.key !== "Escape" || event.nativeEvent.isComposing || event.keyCode === 229) return;
                event.preventDefault();
                if (typed) setQuery("");
                else event.currentTarget.blur();
              }}
            />
            {typed ? (
              <button type="button" className="find-clear" aria-label={t.searchClear} onClick={() => { setQuery(""); findRef.current?.focus(); }}>
                <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden><path d="m4.5 4.5 7 7m0-7-7 7" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" /></svg>
              </button>
            ) : (
              <kbd aria-hidden>{navigator.userAgent.includes("Mac") ? "⌘F" : "Ctrl F"}</kbd>
            )}
          </label>
        )}
        <span className="agent-actions">
          {skills ? (
            <Button kind="plain" onClick={() => void api.open("skills")}>{t.browseSkills} ↗</Button>
          ) : (
            // 还没装 Agent 时加了也看不到（MCP 页只说先装 Agent），先不让加。
            <Button kind="plain" disabled={!mcpData || mcpData.mcp_agents.length === 0} onClick={() => setEditing("new")}>{t.addMcp}</Button>
          )}
        </span>
      </div>
      {failed && <Notice tone="bad" action={<Button kind="quiet" onClick={() => void pull()}>{t.retry}</Button>}>{failed}</Notice>}
      {!skills && mcpData && mcpData.imported > 0 && !snapshot.prefs.toolbox_notice_seen && (
        <Notice action={<Button kind="quiet" onClick={() => void api.setPrefs({ ...snapshot.prefs, toolbox_notice_seen: true })}>{t.gotIt}</Button>}>
          {t.importedNotice(mcpData.imported)}
        </Notice>
      )}
      {/* 从没读过（第一次打开工具箱），或 MCP 页还在等真的列表：几行占位，和真的列表一样高，读到了直接换上。 */}
      {!failed && (!data || (!skills && !mcpData)) && (
        <ul className="list skeleton-list" aria-busy="true" aria-label={t.loadingList}>
          {[0, 1, 2, 3].map((i) => (
            <li key={i} aria-hidden>
              <div className="agent-row">
                <span className="skeleton skeleton-icon" />
                <span className="agent-text">
                  <span className="skeleton skeleton-title" />
                  <span className="skeleton skeleton-sub" />
                </span>
              </div>
            </li>
          ))}
        </ul>
      )}
      {data && skills && (
        <>
          {data.skill_agents.length === 0 ? (
            <p className="note">{t.noAgentsYet}</p>
          ) : data.skills.length === 0 ? (
            <p className="note">{t.noSkills}</p>
          ) : (
            <>
              {view && (
                <>
                  {!view.searching && newerCount > 0 && (
                    <Notice action={<Button kind="quiet" busy={updatingAll} disabled={updatingAll} onClick={() => void updateAll()}>{updatingAll ? t.updating : t.updateAll}</Button>}>
                      {t.updatesAvailable(newerGroups.length, newerSkills.length, onlyNewer)}
                    </Notice>
                  )}
                  {!view.searching && crowded.length > 0 && (
                    <Notice tone="warn">
                      {crowded.length === 1 ? t.crowdOne(label(crowded[0]), enabledIn(crowded[0])) : t.crowdMany(list(t, crowded.map(label)), CROWD_AT)}
                    </Notice>
                  )}
                  <div className="section-head list-top">
                    <span className="head-start">{view.searching ? <span role="status">{t.searchCount(view.count)}</span> : sorter}</span>
                    <span className="col-counts">
                      <span className="col-label">{t.enabledHead}</span>
                      <span className="toggles">
                        {data.skill_agents.map((agent) => {
                          const n = enabledIn(agent);
                          return (
                            <span key={agent} className={`cnt${n >= CROWD_AT ? " warn" : ""}`} data-tip={t.enabledCount(label(agent), n)} aria-label={t.enabledCount(label(agent), n)}>
                              <AgentGlyph id={agent} />
                              {n}
                            </span>
                          );
                        })}
                      </span>
                    </span>
                  </div>
                  {view.searching ? (
                    view.count > 0 && <ul className="list">{[...view.pinned, ...view.sections.flatMap((x) => x.entries)].map(row)}</ul>
                  ) : (
                    <>
                      {view.pinned.length > 0 && (
                        <>
                          <p className="cat-head">{t.pinnedHead}</p>
                          <ul className="list">{view.pinned.map(row)}</ul>
                        </>
                      )}
                      {view.sections.map((section) => (
                        <Fragment key={section.id}>
                          {(view.sections.length > 1 || view.pinned.length > 0) && <p className="cat-head">{sectionTitle(section)}</p>}
                          <ul className="list">{section.entries.map(row)}</ul>
                        </Fragment>
                      ))}
                    </>
                  )}
                  {view.searching && view.count === 0 && (
                    <div className="find-none">
                      <p>{t.searchNone(query.trim())}</p>
                      <Button kind="plain" onClick={() => void api.open("skills-search", undefined, query.trim())}>{t.searchSite} ↗</Button>
                    </div>
                  )}
                </>
              )}
            </>
          )}
          <p className="note">{t.skillsNote}</p>
        </>
      )}
      {mcpData && !skills && mcpData.mcp_agents.length === 0 && <p className="note">{t.noAgentsYet}</p>}
      {mcpData && !skills && mcpData.mcp_agents.length > 0 && (
        <>
          {builtins.length > 0 && (
            <>
              <div className="section-head">
                <b>{t.mcpBuiltin}</b>
                {mcpColumns}
              </div>
              <ul className="list">{builtins.map(mcpRow)}</ul>
            </>
          )}
          <div className="section-head">
            <b>{t.mcpMine}</b>
            {builtins.length === 0 && mcpColumns}
          </div>
          {mine.length ? (
            <ul className="list">{mine.map(mcpRow)}</ul>
          ) : (
            <div className="empty-mine">
              <span>{t.noMcps}</span>
              <Button kind="plain" onClick={() => setEditing("new")}>{t.addMcp}</Button>
            </div>
          )}
          <p className="note">{t.mcpNote}</p>
        </>
      )}
      {removing && data && (() => {
        // 留着的说清楚为什么：别的套件在用（说是哪几个套件），或是您单独装的。
        const names = (dirs: string[]) => dirs.map((dir) => (byDir.get(dir) ? nameOf(byDir.get(dir)!) : dir));
        const group = removing.kind === "group" ? removing.group : null;
        const plan = removing.kind === "group" ? removing.plan : null;
        const memberName = (dir: string) => {
          const m = group?.members.find((x) => x.dir === dir);
          return m ? nameOfMember(m) : names([dir])[0];
        };
        const sharedBy = group && plan ? [...new Set(group.members.filter((m) => m.dir && plan.shared.includes(m.dir)).flatMap((m) => m.also))] : [];
        return (
          <Dialog title={t.removeTitle(group ? group.title : nameOf((removing as { skill: ToolSkill }).skill))} onClose={() => !removeBusy && setRemoving(null)} locked={removeBusy}>
            <div className="remove-body">
              {plan ? (
                <>
                  {plan.remove.length > 0 ? <p>{t.removeWill(plan.remove.map(memberName))}</p> : <p>{t.removeNothing}</p>}
                  {plan.shared.length > 0 && <p>{t.removeKeepShared(plan.shared.map(memberName), sharedBy)}</p>}
                  {plan.chosen.length > 0 && <p>{t.removeKeepChosen(plan.chosen.map(memberName))}</p>}
                </>
              ) : (
                <p>{t.removeWillOne(list(t, (removing as { skill: ToolSkill }).skill.on.length ? (removing as { skill: ToolSkill }).skill.on.map(label) : data.skill_agents.map(label)))}</p>
              )}
              {(!plan || plan.remove.length > 0) && <p className="note">{t.removeBackup}</p>}
            </div>
            <div className="row end">
              <Button kind="quiet" disabled={removeBusy} onClick={() => setRemoving(null)}>{t.cancel}</Button>
              <Button kind="danger" busy={removeBusy} disabled={removeBusy} autoFocus onClick={() => void confirmRemove()}>{t.removeConfirm}</Button>
            </div>
          </Dialog>
        );
      })()}
      {editing && data && (
        <McpDialog
          t={t}
          mcp={editing === "new" ? null : editing}
          all={data.mcps}
          agents={data.mcp_agents}
          label={label}
          onClose={() => setEditing(null)}
          onSaved={async (saved, on) => {
            const wasNew = editing === "new";
            setEditing(null);
            await pull();
            const ids = saved.map((s) => s.id);
            check(ids, true);
            setFresh(ids);
            setTimeout(() => setFresh([]), 2600);
            if (saved.length === 1) setOpen(null);
            toast(
              !wasNew
                ? { text: t.mcpSaved(saved[0].name) }
                : saved.length > 1
                  ? { text: t.mcpAddedMany(saved.length), sub: t.mcpAddedSub(list(t, on.map(label))) }
                  : { text: t.mcpAdded(saved[0].name), sub: t.mcpAddedSub(list(t, on.map(label))), undo: () => api.mcpDelete(saved[0].id).then(pull) },
            );
          }}
        />
      )}
    </section>
  );
}

/** 要先登录：登录在各个 Agent 里做（凭据由 Agent 自己保存），这里告诉你在每个 Agent 里怎么登。 */
function LoginSteps({ t, name, agents, label }: { t: T; name: string; agents: AgentId[]; label: (id: AgentId) => string }) {
  const how: Partial<Record<AgentId, { say: string; copy?: string }>> = {
    "claude-code": { say: t.loginIn.claude(name), copy: "/mcp" },
    codex: { say: t.loginIn.codex, copy: `codex mcp login ${name}` },
    "gemini-cli": { say: t.loginIn.gemini, copy: `/mcp auth ${name}` },
    "grok-build": { say: t.loginIn.grok },
    workbuddy: { say: t.loginIn.workbuddy },
  };
  return (
    <div className="login-steps">
      <p>{t.loginWhy}</p>
      {agents.map((agent) => (
        <div key={agent} className="login-step">
          <b>{label(agent)}</b>
          <span>{how[agent]?.say}</span>
          {how[agent]?.copy && <Copyable text={how[agent]!.copy!} t={t} />}
        </div>
      ))}
    </div>
  );
}

type Item = Draft & { preset?: string };

/** 认得的服务随软件带 logo（按它连到哪 / 跑什么认，不按名字，名字用户能改）。 */
const LOGOS: { match: (server: Server) => boolean; src: string; mono?: boolean }[] = [
  { match: (s) => /githubcopilot\.com|server-github|github-mcp-server/.test(target(s)), src: githubLogo, mono: true },
  { match: (s) => /@playwright\/mcp/.test(target(s)), src: playwrightLogo },
];

/**
 * 左边的图标只回答「这是谁」：内置的是 PonteX 图形；认得的用随软件带的官方 logo；其余是名字首字母（灰底）。
 * 本机 / 远程不用图标表示，第二行的命令或网址已经说清楚了。
 */
function McpIcon({ builtin, name, server }: { builtin?: boolean; name: string; server: Server }) {
  if (builtin) return <span className="mini pontex" aria-hidden dangerouslySetInnerHTML={{ __html: MARK_TILE }} />;
  const logo = LOGOS.find((l) => l.match(server));
  if (logo)
    return (
      <span className="mini logo" aria-hidden>
        <img src={logo.src} alt="" className={logo.mono ? "mono" : undefined} draggable={false} />
      </span>
    );
  return <span className="mini letter" aria-hidden>{[...name.trim()][0]?.toUpperCase() ?? "?"}</span>;
}

/** 改 JSON 时密钥显示成圆点；没改的圆点存回原值。 */
const DOTS = "••••••";
function mask(server: Server): Server {
  const out = { ...server };
  for (const k of ["env", "headers"]) {
    const pairs = out[k] as Record<string, string> | undefined;
    if (pairs) out[k] = Object.fromEntries(Object.entries(pairs).map(([key, v]) => [key, v && !/^</.test(v) ? DOTS : v]));
  }
  return out;
}
function unmask(server: Server, original: Server): Server {
  const out = { ...server };
  for (const k of ["env", "headers"]) {
    const pairs = out[k] as Record<string, string> | undefined;
    const was = (original[k] as Record<string, string>) ?? {};
    if (pairs) out[k] = Object.fromEntries(Object.entries(pairs).map(([key, v]) => [key, v === DOTS ? was[key] ?? "" : v]));
  }
  return out;
}

/**
 * 添加 / 编辑。添加：一个输入框——空着时下面是常用；粘贴（命令、网址、README 里的 JSON、Codex TOML、
 * `claude mcp add …`、安装链接）就换成确认卡，加之前把要运行的东西原样给你看。
 */
function McpDialog(props: {
  t: T;
  mcp: ToolMcp | null;
  all: ToolMcp[];
  agents: AgentId[];
  label: (id: AgentId) => string;
  onClose: () => void;
  onSaved: (saved: { id: string; name: string }[], on: AgentId[]) => void;
}) {
  const { t, mcp, all, agents, label } = props;
  const [text, setText] = useState("");
  const [preset, setPreset] = useState<string | null>(null);
  const [names, setNames] = useState<Record<number, string>>({});
  const [values, setValues] = useState<Record<string, string>>({});
  const [skip, setSkip] = useState<Record<number, boolean>>({});
  const [on, setOn] = useState<AgentId[]>(mcp?.on ?? agents);
  const [pickAgents, setPickAgents] = useState(false);
  const [json, setJson] = useState<string | null>(null);
  const [runtimes, setRuntimes] = useState<Record<string, boolean>>({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => void api.mcpRuntimes().then(setRuntimes).catch(() => undefined), []);

  const rec = useMemo(() => recognize(text), [text]);
  const items: Item[] = useMemo(() => {
    if (mcp) return [{ name: mcp.name, server: mcp.server }];
    if (preset) {
      const p = PRESETS.find((x) => x.id === preset)!;
      return [{ name: p.id, server: p.server, preset: p.id }];
    }
    return (rec?.items ?? []).map(named);
  }, [mcp, preset, rec]);
  // 直接改 JSON（只有一条时）
  const jsonServer = useMemo(() => {
    if (json === null) return null;
    try {
      const v = JSON.parse(json);
      return v && typeof v === "object" && !Array.isArray(v) ? unmask(v as Server, items[0].server) : undefined;
    } catch {
      return undefined;
    }
  }, [json]);
  const serverOf = (i: number) => (i === 0 && jsonServer ? jsonServer : items[i].server);
  const nameOf = (i: number) => (names[i] ?? items[i].name).trim();
  const existing = (name: string) => all.find((m) => m.id === name || m.name === name);

  // 要填的：添加时是空的或占位的；编辑时是所有环境变量 / 请求头（不改就保持原样）。
  const fieldsOf = (i: number) => {
    const server = serverOf(i);
    if (!mcp) return holes(server);
    const out: { where: "env" | "headers"; key: string; value: string }[] = [];
    for (const where of ["env", "headers"] as const) for (const [key, value] of Object.entries((server[where] as Record<string, string>) ?? {})) out.push({ where, key, value });
    return out;
  };
  const chosen = items.map((_, i) => i).filter((i) => !skip[i] && !(items.length > 1 && existing(nameOf(i)) && skip[i] !== false));
  const missing = chosen.some((i) => !nameOf(i) || (!mcp && fieldsOf(i).some((f) => !values[`${i}:${f.where}:${f.key}`]?.trim())));
  const risky = chosen.flatMap((i) => risks(serverOf(i)));

  function reset(next: string) {
    setText(next);
    setPreset(null);
    setNames({});
    setValues({});
    setSkip({});
    setJson(null);
    setError(null);
  }

  async function paste() {
    try {
      const clip = await api.clipboardText();
      if (clip.trim()) reset(clip);
    } catch (cause) {
      setError(reason(t, String(cause)));
    }
  }

  async function save() {
    setBusy(true);
    setError(null);
    try {
      const saved: { id: string; name: string }[] = [];
      for (const i of chosen) {
        const server = JSON.parse(JSON.stringify(serverOf(i))) as Server;
        for (const f of fieldsOf(i)) {
          const input = values[`${i}:${f.where}:${f.key}`];
          if (input) (server[f.where] as Record<string, string>)[f.key] = mcp ? input : fillHole(f.value, input);
        }
        const name = nameOf(i);
        const id = await api.mcpSave(mcp?.id ?? existing(name)?.id ?? null, name, server, on);
        saved.push({ id, name });
      }
      props.onSaved(saved, on);
    } catch (cause) {
      setError(reason(t, String(cause)));
    } finally {
      setBusy(false);
    }
  }

  const card = (i: number) => {
    const server = serverOf(i);
    const need = runtimeOf(server);
    const p = PRESETS.find((x) => x.id === items[i].preset);
    const same = !mcp && existing(nameOf(i));
    return (
      <>
        <div className="field">
          <label htmlFor={`px-mcp-name-${i}`}>{t.mcpName}</label>
          <input id={`px-mcp-name-${i}`} type="text" spellCheck={false} value={names[i] ?? items[i].name} onChange={(e) => setNames({ ...names, [i]: e.target.value })} />
        </div>
        <dl className="facts">
          <dt>{isLocal(server) ? t.mcpRunsLocal : t.mcpConnects}</dt>
          <dd className="path">{target(server)}</dd>
        </dl>
        {need && runtimes[need] === false && <p className="caution">{t.mcpNeedRuntime(need === "node" ? "Node.js" : need === "uv" ? "uv" : "Docker")}</p>}
        {!mcp && isLocal(server) && <p className="hint">{t.mcpLocalWarn}</p>}
        {fieldsOf(i).map((f) => {
          const key = `${i}:${f.where}:${f.key}`;
          return (
            <div className="field" key={key}>
              <label htmlFor={`px-${key}`}>{p?.secret?.key === f.key ? p.secret.label : f.key}</label>
              <div className="secret-row">
                <input
                  id={`px-${key}`}
                  type="password"
                  autoComplete="off"
                  placeholder={mcp ? t.mcpKeepValue : ""}
                  value={values[key] ?? ""}
                  onChange={(e) => setValues({ ...values, [key]: e.target.value })}
                />
                {p?.secret?.key === f.key && (
                  <Button kind="plain" onClick={() => void api.open(p.secret!.link)}>{t.mcpGetToken} ↗</Button>
                )}
              </div>
              {p?.secret?.key === f.key && <p className="hint">{t.mcpGithubTokenHint}</p>}
            </div>
          );
        })}
        {same && <p className="hint">{t.mcpSameName(nameOf(i))}</p>}
      </>
    );
  };

  const agentsLine = (
    <div className="field">
      {pickAgents ? (
        <>
          <span className="label">{t.enabledIn}</span>
          <span className="toggles">
            {agents.map((agent) => {
              const lit = on.includes(agent);
              return (
                <button key={agent} type="button" role="switch" aria-checked={lit} aria-label={label(agent)} className={lit ? "tg on" : "tg"} data-tip={t.toggleTip(label(agent), lit)} onClick={() => setOn(lit ? on.filter((a) => a !== agent) : [...on, agent])}>
                  <AgentGlyph id={agent} />
                </button>
              );
            })}
          </span>
        </>
      ) : (
        <p className="hint" style={{ marginTop: 0 }}>
          {on.length ? t.mcpWillEnable(list(t, on.map(label))) : t.mcpWillEnableNone} ·{" "}
          <button type="button" className="linkish" onClick={() => setPickAgents(true)}>{t.mcpChange}</button>
        </p>
      )}
    </div>
  );

  const confirm = items.length > 0;
  const addLabel = mcp ? t.save : risky.length ? t.mcpAddAnyway : chosen.length > 1 ? t.mcpAddN(chosen.length) : t.add;

  return (
    <Dialog title={mcp ? t.mcpEditTitle(mcp.name) : t.addMcp} onClose={props.onClose} locked={busy}>
      {!mcp && !preset && (
        <div className="field" style={{ marginTop: 8 }}>
          <div className="paste-row">
            <textarea
              aria-label={t.mcpPasteHint}
              rows={text.includes("\n") ? 5 : 1}
              autoFocus
              spellCheck={false}
              placeholder={t.mcpPasteHint}
              value={text}
              onChange={(e) => reset(e.target.value)}
            />
            {text ? <Button kind="quiet" onClick={() => reset("")}>{t.mcpClear}</Button> : <Button kind="plain" onClick={() => void paste()}>{t.mcpPaste}</Button>}
          </div>
          {!text && <p className="hint">{t.mcpPasteHow}</p>}
          {rec && rec.items.length > 0 && <p className="hint ok">{t.mcpRecognizedAs[rec.format](rec.items.length)}</p>}
        </div>
      )}

      {/* 空着：常用 */}
      {!mcp && !preset && !text && (
        <>
          <div className="section-head" style={{ marginTop: 18 }}><b>{t.mcpCommon}</b></div>
          <ul className="list compact presets-list">
            {PRESETS.map((p) => {
              const have = existing(p.id);
              const need = runtimeOf(p.server);
              return (
                <li key={p.id}>
                  <div className="agent-row">
                    <div className="agent-main">
                      <McpIcon name={p.id} server={p.server} />
                      <span className="agent-text">
                        <strong>{t.presetName[p.id]}</strong>
                        <small>{t.presetWhat[p.id]}</small>
                      </span>
                    </div>
                    <div className="agent-actions">
                      <span className={need && runtimes[need] === false ? "need missing" : "need"}>{p.secret ? t.mcpNeeds.token : need === "node" ? t.mcpNeeds.node : t.mcpNeeds.none}</span>
                      <Button kind={have ? "quiet" : "plain"} disabled={Boolean(have)} onClick={() => setPreset(p.id)}>{have ? t.mcpAlready : t.add}</Button>
                    </div>
                  </div>
                </li>
              );
            })}
          </ul>
        </>
      )}

      {/* 贴了但没认出来 */}
      {!mcp && !preset && text && rec && rec.items.length === 0 && (
        <div className="hint" style={{ marginTop: 10 }}>
          <p>{rec.incomplete ? t.mcpJsonIncomplete : t.mcpUnknown}</p>
          <ul className="examples">
            <li><code>npx -y @scope/server</code></li>
            <li><code>https://example.com/mcp</code></li>
            <li><code>{'{"mcpServers": { … }}'}</code></li>
          </ul>
        </div>
      )}

      {/* 认出来了：确认卡 */}
      {confirm && items.length === 1 && (
        <div className="mcp-card">
          {preset && <button type="button" className="linkish back" onClick={() => setPreset(null)}>‹ {t.mcpBack}</button>}
          {card(0)}
          {json === null && (
            <button type="button" className="linkish" style={{ marginTop: 12, fontSize: 12 }} onClick={() => setJson(JSON.stringify(mask(items[0].server), null, 2))}>{t.mcpEditJson}</button>
          )}
          {json !== null && (
            <div className="field">
              <textarea aria-label={t.mcpEditJson} rows={7} spellCheck={false} value={json} onChange={(e) => setJson(e.target.value)} />
              {jsonServer === undefined && <p className="hint bad">{t.mcpJsonBad}</p>}
            </div>
          )}
        </div>
      )}
      {confirm && items.length > 1 && (
        <ul className="list compact batch">
          {items.map((item, i) => {
            const have = existing(nameOf(i));
            const lit = chosen.includes(i);
            return (
              <li key={i}>
                <label className="batch-row">
                  <input type="checkbox" checked={lit} onChange={() => setSkip({ ...skip, [i]: lit })} />
                  <span className="agent-text">
                    <strong>
                      {nameOf(i)}
                      {have && <span className="need">{t.mcpExists}</span>}
                    </strong>
                    <small className="path">{target(item.server)}</small>
                  </span>
                </label>
                {lit && fieldsOf(i).length > 0 && <div className="batch-fields">{card(i)}</div>}
              </li>
            );
          })}
        </ul>
      )}

      {risky.length > 0 && <Notice tone="warn">{t.mcpRisky(risky.join("、"))}</Notice>}
      {confirm && agentsLine}
      {error && <Notice tone="bad">{error}</Notice>}
      <div className="row end">
        <Button kind="quiet" disabled={busy} onClick={props.onClose}>{t.cancel}</Button>
        {confirm && (
          <Button kind="primary" busy={busy} disabled={!chosen.length || missing || jsonServer === undefined} onClick={() => void save()}>{addLabel}</Button>
        )}
      </div>
    </Dialog>
  );
}

/** 下拉框里各类的顺序。 */
const KINDS = ["image", "video", "speech", "transcription", "music"];
const STALE = "__stale";

/**
 * PonteX 媒体生成的「默认型号」：Agent 没点名型号时用哪个。和 Agent 调 pontex_list_models 看到的同一份数据，
 * 所以「跟随推荐 · X」一定就是实际会用的那个。固定了的型号这把 Key 用不了时，说清楚现在按推荐用、请重新选。
 */
function MediaDefaults({ t, choices, onPin }: { t: T; choices: MediaChoices | null | "failed"; onPin: (kind: string, model: string | null, name: string) => Promise<void> }) {
  const [busy, setBusy] = useState<string | null>(null);
  // 放在详情的同一个 dl 里（和「启用于」一列对齐），所以这里只出 dt / dd。
  if (choices === null) return <><dt /><dd className="muted busy-line"><span className="spinner" aria-hidden />{t.mediaDefaultsLoading}</dd></>;
  if (choices === "failed") return <><dt /><dd className="muted">{t.mediaDefaultsFailed}</dd></>;
  const about = (m: MediaModel | undefined) => {
    if (!m) return "";
    const extra = [m.durations, m.price].filter(Boolean).join(" · ");
    if (m.note) return [m.note, extra].filter(Boolean).join(" · ");
    const head = [m.label, m.when && t.suits(m.when)].filter(Boolean).join(" · ");
    return [head, extra].filter(Boolean).join(" · ");
  };
  return (
    <>
      {KINDS.map((kind) => {
        const type = choices.types[kind];
        const all = type ? [...type.recommended, ...type.more] : [];
        const usable = choices.abilities[kind] !== false && all.length > 0;
        const pinned = choices.pinned[kind];
        const stale = Boolean(pinned) && !all.some((m) => m.id === pinned);
        const value = stale ? STALE : pinned ?? "";
        const first = type?.recommended[0];
        const shown = value && value !== STALE ? all.find((m) => m.id === value) : first;
        const id = `media-default-${kind}`;
        return (
          <Fragment key={kind}>
            <dt><label htmlFor={id}>{t.mediaDefaultLabel[kind]}</label></dt>
            <dd>
              {usable ? (
                <select
                  id={id}
                  className="media-pick"
                  value={value}
                  disabled={busy === kind}
                  onChange={(event) => {
                    const next = event.target.value;
                    if (next === STALE) return;
                    const name = all.find((m) => m.id === next)?.name ?? next;
                    setBusy(kind);
                    void onPin(kind, next || null, name).finally(() => setBusy(null));
                  }}
                >
                  {stale && <option value={STALE} disabled>{t.mediaStaleOption}</option>}
                  <option value="">{first ? t.mediaFollow(first.name) : t.mediaNoRecommend}</option>
                  {type!.recommended.length > 0 && (
                    <optgroup label={t.mediaRecommended}>
                      {type!.recommended.map((m) => (
                        <option key={m.id} value={m.id}>{m.name}{m.note ? ` · ${t.mediaStandInShort}` : m.label ? ` · ${m.label}` : ""}</option>
                      ))}
                    </optgroup>
                  )}
                  {type!.more.length > 0 && (
                    <optgroup label={t.mediaMore(type!.more.length)}>
                      {type!.more.map((m) => (
                        <option key={m.id} value={m.id}>{m.name}{m.durations ? `（${m.durations}）` : ""}{m.price ? ` · ${m.price}` : ""}</option>
                      ))}
                    </optgroup>
                  )}
                </select>
              ) : (
                <select id={id} className="media-pick" disabled><option>{t.mediaNotEnabled}</option></select>
              )}
              {usable && <small className={stale ? "media-about warn" : "media-about"}>{stale ? t.mediaPinStale(pinned!) : about(shown)}</small>}
            </dd>
          </Fragment>
        );
      })}
    </>
  );
}
