// AI 工具箱：技能和 MCP 放一页，上面一个切换，默认是技能。
// 每一行右边是每个装着的 Agent 的图标：亮着 = 已启用，点一下就启用或停用（先变，后台再写）。
// MCP 页分两块：「PonteX 内置」只能开关；「你的 MCP」是从 Agent 里读进来的和自己加的。
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, type AgentId, type McpHealth, type McpWhy, type Snapshot, type Toolbox as Data, type ToolGroup, type ToolMcp } from "./api";
import { list, reason, type T } from "./i18n";
import { fillHole, holes, isLocal, named, PRESETS, recognize, risks, runtimeOf, target, type Draft, type Server } from "./mcpPaste";
import { arrange, groupKey, marks, skillKey, type Entry, type Sort } from "./skillList";
import { AgentGlyph, Button, Copyable, Dialog, MARK_TILE, Notice, useToast } from "./ui";
import githubLogo from "@/icons/extracted/github.svg";
import playwrightLogo from "@/assets/brand/playwright-logo.svg";

type Tab = "skills" | "mcp";
type Health = { state: McpHealth | "checking"; why?: McpWhy | null };

/** One 内置的媒体 MCP（后端 `media::MCP_ID`）：地址和凭据由 One 维护，只能按 Agent 开关。 */
const BUILTIN_MCP = "pontex";

/** 上次的结果：再打开工具箱时先显示它，后台再刷新，不出现「正在检查」。 */
let last: Data | null = null;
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

/** 装好以后「在 AI 工具箱里查看」：滚到它、闪一下。 */
export type Reveal = { kind: "skill" | "collection"; slug: string };

export function Toolbox({
  snapshot,
  t,
  tab,
  onTab,
  onCollection,
  reveal,
  onRevealed,
}: {
  snapshot: Snapshot;
  t: T;
  tab: Tab;
  onTab: (tab: Tab) => void;
  /** 打开合集确认窗；`focus` 是只勾的那几个成员（补齐、更新）。 */
  onCollection: (slug: string, focus: string[]) => void;
  reveal?: Reveal | null;
  onRevealed?: () => void;
}) {
  const [data, setData] = useState<Data | null>(last);
  const [expanded, setExpanded] = useState<Set<string>>(readOpen);
  const [failed, setFailed] = useState<string | null>(null);
  const [health, setHealth] = useState<Record<string, Health>>({});
  const [busy, setBusy] = useState<string | null>(null);
  const [broken, setBroken] = useState<Record<string, AgentId>>({});
  const [open, setOpen] = useState<string | null>(null);
  const [fresh, setFresh] = useState<string[]>([]);
  const [editing, setEditing] = useState<ToolMcp | "new" | null>(null);
  const [query, setQuery] = useState("");
  const [sort, setSort] = useState<Sort>(() => (load<string>(SORT_KEY, "name") === "recent" ? "recent" : "name"));
  const [pins, setPins] = useState<string[]>(() => load<string[]>(PIN_KEY, []));
  const [flash, setFlash] = useState<string | null>(null);
  const [current, setCurrent] = useState(false);
  const findRef = useRef<HTMLInputElement>(null);
  const toast = useToast();
  const label = useCallback((id: AgentId) => snapshot.agents.find((a) => a.id === id)?.label ?? id, [snapshot.agents]);

  const pull = useCallback(
    () =>
      api
        .toolbox()
        .then((next) => {
          setData(next);
          setFailed(null);
          setCurrent(true);
          return next;
        })
        .catch((cause) => {
          setFailed(reason(t, String(cause)));
          return null;
        }),
    [t],
  );
  useEffect(() => void pull(), [pull]);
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
    const host = reveal.kind === "skill" ? data.groups.find((g) => g.members.some((m) => m.dir === reveal.slug)) : undefined;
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
    const enabled = !dirs.every(onIn);
    const changed = dirs.filter((dir) => onIn(dir) !== enabled);
    const before = data;
    setData((d) => d && { ...d, skills: d.skills.map((s) => (changed.includes(s.dir) ? { ...s, on: enabled ? [...s.on, agent] : s.on.filter((a) => a !== agent) } : s)) });
    const key = `group:${group.id}:${agent}`;
    const slow = setTimeout(() => setBusy(key), 300);
    try {
      await api.collectionToggle(group.id, agent, enabled);
      toast({
        text: t.collectionToggled(label(agent), enabled, group.title),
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
  const check = useCallback((ids: string[]) => {
    if (!ids.length) return;
    setHealth((h) => ({ ...h, ...Object.fromEntries(ids.map((id) => [id, { state: "checking" as const }])) }));
    void api
      .mcpCheck(ids)
      .then((rows) => setHealth((h) => ({ ...h, ...Object.fromEntries(rows.map(([id, state, why]) => [id, { state, why }])) })))
      .catch(() => setHealth((h) => ({ ...h, ...Object.fromEntries(ids.map((id) => [id, { state: "failed" as const }])) })));
  }, []);
  const mcpIds = useMemo(() => data?.mcps.map((m) => m.id).join("\n") ?? "", [data]);
  useEffect(() => {
    if (tab === "mcp" && mcpIds) check(mcpIds.split("\n").filter((id) => !health[id]));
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
      await (kind === "skills" ? api.skillToggle(id, agent, !on) : api.mcpToggle(id, agent, !on));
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

  const toggles = (kind: Tab, id: string, on: AgentId[], agents: AgentId[]) => (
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
            aria-label={`${label(agent)}`}
            className={`tg${lit ? " on" : ""}${busy === `${kind}:${id}:${agent}` ? " busy" : ""}${fail ? " fail" : ""}`}
            data-tip={fail ? t.toggleFailed(label(agent)) : t.toggleTip(label(agent), lit)}
            onClick={() => void toggle(kind, id, agent, lit)}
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
    const tone = h.state === "ok" ? "ok" : h.state === "login" ? "warn" : h.state === "failed" ? "bad" : "pulse";
    const builtin = mcp.id === BUILTIN_MCP;
    // 第二行：能用时是它在做什么 / 连到哪；不能用时直接说怎么了。
    const sub =
      h.state === "login" ? { cls: "warn", text: t.mcpNeedLogin } : h.state === "failed" ? { cls: "bad", text: t.mcpWhy[h.why ?? "command"] } : { cls: builtin ? "" : "path", text: builtin ? t.mediaMcpShort : target(mcp.server) };
    return (
      <li key={mcp.id} className={fresh.includes(mcp.id) ? "fresh" : undefined}>
        <div className="agent-row">
          <button type="button" className="agent-main" aria-expanded={open === mcp.id} onClick={() => setOpen(open === mcp.id ? null : mcp.id)}>
            <McpIcon builtin={builtin} name={mcp.name} server={mcp.server} />
            <span className="agent-text">
              <strong>
                <span className={`dot ${tone}`} title={t.health[h.state]} aria-hidden />
                {builtin ? t.mediaMcp : mcp.name}
              </strong>
              <small className={sub.cls || undefined}>{sub.text}</small>
            </span>
          </button>
          <div className="agent-actions">{toggles("mcp", mcp.id, mcp.on, data.mcp_agents)}</div>
        </div>
        {open === mcp.id && (
          <div className="detail">
            {h.state === "login" && <LoginSteps t={t} name={mcp.name} agents={mcp.on} label={label} />}
            {h.state === "failed" && (
              <div className="row" style={{ marginTop: 0, marginBottom: 12 }}>
                {(h.why === "node" || h.why === "uv") && <Button kind="plain" onClick={() => void api.open(`runtime-${h.why}`)}>{t.mcpHowInstall(h.why === "node" ? "Node.js" : "uv")} ↗</Button>}
                {h.why === "auth" && !builtin && <Button kind="plain" onClick={() => setEditing(mcp)}>{t.mcpChangeKey}</Button>}
                <Button kind="quiet" onClick={() => check([mcp.id])}>{t.mcpRecheck}</Button>
              </div>
            )}
            <dl>
              <dt>{isLocal(mcp.server) ? t.mcpRunsLocal : t.mcpConnects}</dt>
              <dd className="path">{target(mcp.server)}</dd>
              <dt>{t.enabledIn}</dt>
              <dd>{list(t, mcp.on.map(label)) || "—"}</dd>
            </dl>
            {builtin ? (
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

  const groupRow = (entry: Extract<Entry, { kind: "group" }>) => {
    if (!data) return null;
    const group = entry.group;
    const open = entry.open || expanded.has(group.id);
    const present = group.members.flatMap((m) => (m.dir ? [m.dir] : []));
    // 第二行只说最要紧的一件事，后半句就是链接。
    const missing = group.missing.length;
    const newer = group.outdated.length > 0;
    const action = missing && newer ? t.collectionFillUpdate : missing ? t.collectionFill : newer ? t.collectionUpdate : null;
    const why = [missing ? t.collectionMissing(missing) : "", newer ? t.collectionNewer : ""].filter(Boolean).join(t.lang === "zh" ? "、" : ", ");
    return (
      <li key={entry.key} className={`group${flash === entry.key ? " flash" : ""}`} data-key={entry.key}>
        <div className="agent-row">
          <div className="agent-main group-main">
            {tile("set")}
            <span className="agent-text">
              <strong>
                <button type="button" className="expand" aria-expanded={open} disabled={entry.open} onClick={() => expand(group.id)}>
                  {hl(group.title)}
                  <svg className="chev" viewBox="0 0 16 16" width="12" height="12" aria-hidden>
                    <path d="M6 3.5 10.5 8 6 12.5" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" />
                  </svg>
                </button>
              </strong>
              <small className="group-sub">
              {t.collectionSkills(group.members.length)}
              {action && (
                <>
                  {" · "}{why}{t.lang === "zh" ? "，" : " · "}
                  <button type="button" className="linkish" onClick={() => onCollection(group.slug, [...group.missing, ...group.outdated])}>{action}</button>
                </>
              )}
              </small>
            </span>
          </div>
          <div className="agent-actions">
            {pinButton(entry.key, group.title)}
            <span className="toggles">
              {data.skill_agents.map((agent) => {
                const lit = present.filter((dir) => onOf(dir).includes(agent)).length;
                const all = lit === present.length;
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
          <ul className={`members${group.flow ? " flow" : ""}`}>
            {entry.members.map((m) => (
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
                      <strong>
                        {hl(m.role || m.title)}
                        {m.role && <span className="soft">{hl(m.title)}</span>}
                      </strong>
                      <small>
                        {!m.dir
                          ? m.optional
                            ? t.collectionOptionalMissing
                            : t.collectionNotInstalled
                          : entry.open
                            ? hl(data.skills.find((x) => x.dir === m.dir)?.description ?? "") // 搜索时说明也显示，看得出为什么对上了
                            : m.also.length
                              ? t.collectionAlso(m.also.join("」「"))
                              : ""}
                      </small>
                    </span>
                  </div>
                  <div className="agent-actions">
                    {m.dir ? (
                      toggles("skills", m.dir, onOf(m.dir), data.skill_agents)
                    ) : (
                      <Button kind="plain" onClick={() => onCollection(group.slug, [m.slug])}>{t.install}</Button>
                    )}
                  </div>
                </div>
              </li>
            ))}
          </ul>
        )}
      </li>
    );
  };

  const skills = tab === "skills";
  // 技能多了才有搜索和排序；正在搜的时候即使删到只剩几个也保留着。
  const findable = Boolean(data && (data.skills.length >= FIND_AT || query));
  const view = data
    ? { ...arrange(data, { query: findable ? query : "", sort: findable ? sort : "name", pins }), searching: findable && query.trim().length > 0 }
    : null;
  // 看得见的是一段文字加小箭头（宽度跟着文字走）；上面叠一个透明的原生下拉，菜单和键盘操作都是系统的。
  const sorter = findable ? (
    <span className="sorter">
      {sort === "recent" ? t.sortRecent : t.sortName}
      <svg viewBox="0 0 16 16" width="11" height="11" aria-hidden>
        <path d="m4.5 6.5 3.5 3.5 3.5-3.5" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
      <select value={sort} aria-label={t.sortLabel} onChange={(event) => pickSort(event.target.value as Sort)}>
        <option value="name">{t.sortName}</option>
        <option value="recent">{t.sortRecent}</option>
      </select>
    </span>
  ) : null;
  const row = (entry: Entry) =>
    entry.kind === "group" ? (
      groupRow(entry)
    ) : (
      <li key={entry.key} data-key={entry.key} className={flash === entry.key ? "flash" : undefined}>
        <div className="agent-row">
          <div className="agent-main">
            {tile("skill")}
            <span className="agent-text">
              <strong>{hl(entry.skill.name)}</strong>
              {entry.skill.description && <small>{hl(entry.skill.description)}</small>}
            </span>
          </div>
          <div className="agent-actions">
            {pinButton(entry.key, entry.skill.name)}
            {toggles("skills", entry.skill.dir, entry.skill.on, data!.skill_agents)}
          </div>
        </div>
      </li>
    );
  const builtins = data?.mcps.filter((m) => m.id === BUILTIN_MCP) ?? [];
  const mine = data?.mcps.filter((m) => m.id !== BUILTIN_MCP) ?? [];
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
            <span className="count">{data?.mcps.length ?? "–"}</span>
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
              value={query}
              placeholder={t.searchSkills(data?.skills.length ?? 0)}
              aria-label={t.searchSkills(data?.skills.length ?? 0)}
              spellCheck={false}
              autoComplete="off"
              onChange={(event) => setQuery(event.target.value)}
              onKeyDown={(event) => {
                if (event.key !== "Escape") return;
                event.preventDefault();
                if (query) setQuery("");
                else event.currentTarget.blur();
              }}
            />
            {query ? (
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
            <Button kind="primary" disabled={!data} onClick={() => setEditing("new")}>{t.addMcp}</Button>
          )}
        </span>
      </div>
      {failed && <Notice tone="bad" action={<Button kind="quiet" onClick={() => void pull()}>{t.retry}</Button>}>{failed}</Notice>}
      {!skills && data && data.imported > 0 && !snapshot.prefs.toolbox_notice_seen && (
        <Notice action={<Button kind="quiet" onClick={() => void api.setPrefs({ ...snapshot.prefs, toolbox_notice_seen: true })}>{t.gotIt}</Button>}>
          {t.importedNotice(data.imported)}
        </Notice>
      )}
      {!data && !failed && <p className="note">{t.checking}</p>}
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
                  {view.searching ? (
                    <div className="section-head" role="status">
                      <span>{t.searchCount(view.count)}</span>
                      <span>{t.enabledIn}</span>
                    </div>
                  ) : view.pinned.length > 0 ? (
                    <div className="section-head">
                      <b>{t.pinnedHead}</b>
                      <span>{t.enabledIn}</span>
                    </div>
                  ) : (
                    <div className="section-head">
                      <span className="head-start">{sorter}</span>
                      <span>{t.enabledIn}</span>
                    </div>
                  )}
                  {view.searching ? (
                    view.count > 0 && <ul className="list">{[...view.pinned, ...view.rest].map(row)}</ul>
                  ) : (
                    <>
                      {view.pinned.length > 0 && <ul className="list">{view.pinned.map(row)}</ul>}
                      {view.pinned.length > 0 && view.rest.length > 0 && (
                        <div className="section-head">
                          <span className="head-start">
                            <b>{t.othersHead}</b>
                            {sorter}
                          </span>
                        </div>
                      )}
                      {view.rest.length > 0 && <ul className="list">{view.rest.map(row)}</ul>}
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
      {data && !skills && (
        <>
          <div className="section-head">
            <b>{t.mcpBuiltin}</b>
            <span>{t.enabledIn}</span>
          </div>
          <ul className="list">{builtins.map(mcpRow)}</ul>
          <div className="section-head">
            <b>{t.mcpMine}</b>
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
            check(ids);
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
