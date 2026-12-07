// 技能合集的确认窗：网页上点「安装整套」，或在 AI 工具箱里点「补齐」「更新」。
// 打开就有内容：合集名和成员先用本机缓存，校验在后台跑；按钮上写的永远是真正要装的个数。
import { useCallback, useEffect, useMemo, useState } from "react";
import {
  api,
  type AgentId,
  type CollectionInfo,
  type CollectionMemberPreview,
  type CollectionMemberResult,
  type CollectionPreview,
  type SkillTarget,
} from "./api";
import { placeText, reason, type T } from "./i18n";
import { AgentIcon, Button, Copyable, Dialog, Notice } from "./ui";

type Kind = SkillTarget["state"]["kind"];
/** 一个成员在几个 Agent 上状态不同时，说最要紧的那一种。 */
const WEIGHT: Record<Kind, number> = { modified: 5, renamed: 4, update: 3, new: 2, "up-to-date": 1, linked: 0 };

const targetsOf = (m: CollectionMemberPreview, agents: AgentId[]) => m.preview?.targets.filter((x) => agents.includes(x.agent)) ?? [];
const worst = (m: CollectionMemberPreview, agents: AgentId[]) =>
  [...targetsOf(m, agents)].sort((a, b) => WEIGHT[b.state.kind] - WEIGHT[a.state.kind])[0];
/** 在选中的 Agent 上真的要写文件（不是全都最新、或者被别的工具管着）。 */
export const needsWork = (m: CollectionMemberPreview, agents: AgentId[]) =>
  targetsOf(m, agents).some((x) => x.state.kind !== "up-to-date" && x.state.kind !== "linked");
const base = (path: string) => path.split(/[\\/]/).filter(Boolean).pop() ?? path;

/** 默认装到哪：装着、网站对每个成员都验证过、而且有东西要装的 Agent。 */
export function defaultAgents(members: CollectionMemberPreview[]): AgentId[] {
  const ready = members.filter((m) => m.preview);
  const first = ready[0]?.preview?.targets ?? [];
  return first
    .filter((x) => x.installed)
    .map((x) => x.agent)
    .filter((agent) => ready.every((m) => m.preview!.targets.find((x) => x.agent === agent)?.verified))
    .filter((agent) => ready.some((m) => needsWork(m, [agent])));
}

export function CollectionDialog({
  slug,
  focus,
  t,
  onClose,
  onManage,
}: {
  slug: string;
  /** 只勾这几个成员（补齐、更新时）。 */
  focus?: string[];
  t: T;
  onClose: () => void;
  onManage: () => void;
}) {
  const [info, setInfo] = useState<CollectionInfo | null>(null);
  const [preview, setPreview] = useState<CollectionPreview | null>(null);
  const [agents, setAgents] = useState<AgentId[]>([]);
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<CollectionMemberResult[] | null>(null);

  const prepare = useCallback(() => {
    let alive = true;
    setError("");
    setPreview(null);
    api
      .collectionPrepare(slug)
      .then((found) => {
        if (!alive) return;
        setPreview(found);
        setAgents(defaultAgents(found.members));
        // 默认全勾；补齐、更新时只勾那几个；停用着的不勾（尊重停用）；校验失败的不能勾。
        setPicked(
          new Set(
            found.members
              .filter((m) => m.preview && (focus ? focus.includes(m.slug) : m.disabled_in.length === 0))
              .map((m) => m.slug),
          ),
        );
      })
      .catch((cause) => alive && setError(reason(t, String(cause))));
    return () => {
      alive = false;
    };
    // 换了合集会整个重新挂载。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [slug]);

  useEffect(() => {
    let alive = true;
    void api.collectionInfo(slug).then((found) => alive && setInfo(found)).catch(() => undefined);
    const stop = prepare();
    return () => {
      alive = false;
      stop();
    };
  }, [slug, prepare]);

  const members = useMemo(() => preview?.members ?? [], [preview]);
  const todo = members.filter((m) => picked.has(m.slug) && needsWork(m, agents));
  const scripts = members.filter((m) => picked.has(m.slug)).flatMap((m) => m.preview?.scripts ?? []);
  const title = preview?.title ?? info?.title ?? t.collectionTitle;
  const flow = preview?.flow ?? info?.flow ?? false;

  async function install() {
    setBusy(true);
    setError("");
    try {
      setDone(await api.collectionCommit(slug, agents, todo.map((m) => m.slug)));
    } catch (cause) {
      setError(reason(t, String(cause)));
    } finally {
      setBusy(false);
    }
  }

  /* ───────── 结果 ───────── */
  if (done && preview) {
    const results = done.map((r) => ({ r, m: members.find((m) => m.slug === r.slug)! }));
    const good = (r: CollectionMemberResult) => !r.error && r.installed.length > 0 && r.installed.every((i) => i.ok);
    const okCount = results.filter(({ r }) => good(r)).length;
    const entry = results.some(({ r, m }) => m.entry && good(r)) && preview.start;
    const text = ({ r, m }: (typeof results)[number]): { bad: boolean; text: string } => {
      if (r.error) return { bad: true, text: reason(t, r.error) };
      const failed = r.installed.find((i) => !i.ok);
      if (failed) return { bad: true, text: `${m.preview?.targets.find((x) => x.agent === failed.agent)?.label ?? failed.agent}：${reason(t, failed.error)}` };
      const was = worst(m, agents);
      switch (was?.state.kind) {
        case "up-to-date":
          return { bad: false, text: t.collectionSkip };
        case "renamed":
          return { bad: false, text: t.collectionRenamed(base(was.dir)) };
        case "modified":
          return { bad: false, text: t.collectionBackedUp };
        case "update":
          return { bad: false, text: t.collectionUpdated };
        case "linked":
          return { bad: false, text: t.collectionLinked };
        default:
          return { bad: false, text: t.collectionNew };
      }
    };
    return (
      <Dialog title={okCount === results.length ? t.collectionDone : okCount ? t.collectionPartly : t.collectionFailed} onClose={onClose}>
        <ul className="list compact members">
          {results.map((row, i) => {
            const line = text(row);
            return (
              <li key={row.r.slug}>
                <span className="step" aria-hidden>{i + 1}</span>
                <span className="agent-text">
                  <strong>{row.m.role || row.m.title}{row.m.role && <span className="soft">{row.m.title}</span>}</strong>
                  <small className={line.bad ? "bad" : undefined}>{line.text}</small>
                </span>
              </li>
            );
          })}
        </ul>
        {okCount > 0 && (
          <div className="start">
            {entry ? (
              <>
                <p>{t.collectionStart}</p>
                <Copyable text={preview.start!} t={t} />
              </>
            ) : (
              <p>{t.collectionStartPlain}</p>
            )}
            <p className="note">{t.collectionSelfCheck}</p>
          </div>
        )}
        <div className="row end">
          {okCount > 0 && <Button kind="quiet" onClick={onManage}>{t.collectionManage}</Button>}
          <Button kind="primary" autoFocus onClick={onClose}>{t.done}</Button>
        </div>
      </Dialog>
    );
  }

  /* ───────── 确认 ───────── */
  const rows = preview
    ? members.map((m) => ({ slug: m.slug, role: m.role, title: m.title, optional: m.optional, optionalNote: m.optionalNote, m }))
    : (info?.members ?? []).map((m) => ({ slug: m.slug, role: m.role, title: "", optional: m.optional, optionalNote: m.optionalNote, m: null }));
  const status = (m: CollectionMemberPreview | null): { bad?: boolean; text: string } => {
    if (!m) return { text: error ? "" : t.collectionChecking };
    if (m.error) return { bad: true, text: reason(t, m.error) };
    if (!picked.has(m.slug) && m.disabled_in.some((a) => agents.includes(a))) return { text: t.collectionDisabled };
    const was = worst(m, agents);
    if (!was) return { text: "" };
    if (was.state.kind === "up-to-date") return { text: t.collectionSkip };
    if (was.state.kind === "new") return { text: t.collectionNew };
    return { text: placeText(t, was.state, was.dir) };
  };
  // 只列装着的 Agent：没装的反正选不了，列出来只占地方（要装去 Agent 页）。
  const targets = (members.find((m) => m.preview)?.preview?.targets ?? []).filter((x) => x.installed);
  const unverified = (agent: AgentId) => members.some((m) => m.preview && !m.preview.targets.find((x) => x.agent === agent)?.verified);
  const button = !preview ? t.collectionChecking : !agents.length ? t.collectionPickAgent : todo.length ? t.collectionInstall(todo.length) : t.collectionAllCurrent;

  return (
    <Dialog title={title} onClose={onClose} locked={busy}>
      {(preview?.description ?? info?.description) && <p className="muted lead-in">{preview?.description ?? info?.description}</p>}
      {rows.length > 0 && <p className="list-head">{t.collectionCount(rows.length, flow)}</p>}
      <ul className="list compact members">
        {rows.map((row, i) => {
          const line = status(row.m);
          const can = Boolean(row.m?.preview) && !busy;
          // 校验完之前先显示默认的勾（补齐时只勾那几个），校验完不会整排跳一下。
          const checked = row.m ? picked.has(row.slug) : focus ? focus.includes(row.slug) : true;
          return (
            <li key={row.slug}>
              <label className="pick">
                <input
                  type="checkbox"
                  disabled={!can}
                  checked={checked}
                  onChange={() =>
                    setPicked((now) => {
                      const next = new Set(now);
                      if (!next.delete(row.slug)) next.add(row.slug);
                      return next;
                    })
                  }
                />
                <span className="step" aria-hidden>{i + 1}</span>
                <span className="agent-text">
                  <strong>
                    {row.role || row.title || row.slug}
                    {row.role && row.title && <span className="soft">{row.title}</span>}
                    {row.optional && <span className="tag">{t.collectionOptional}</span>}
                  </strong>
                  <small className={line.bad ? "bad" : undefined}>
                    {line.text}
                    {row.optional && row.optionalNote && !line.bad ? `${line.text ? " · " : ""}${row.optionalNote}` : ""}
                  </small>
                </span>
              </label>
            </li>
          );
        })}
      </ul>
      {targets.length > 0 && (
        <div className="install-to">
          <span className="label">{t.collectionAgents}</span>
          <div className="chips">
            {targets.map((x) => {
              const on = agents.includes(x.agent);
              const note = unverified(x.agent) ? t.collectionUnverified(x.label) : "";
              return (
                <label key={x.agent} className={`chip${on ? " on" : ""}`} title={note || undefined}>
                  <input
                    type="checkbox"
                    checked={on}
                    disabled={busy}
                    onChange={() => setAgents((now) => (now.includes(x.agent) ? now.filter((a) => a !== x.agent) : [...now, x.agent]))}
                  />
                  <AgentIcon id={x.agent} />
                  {x.label}
                  {unverified(x.agent) && <span className="chip-note">{t.collectionUnverifiedShort}</span>}
                </label>
              );
            })}
          </div>
        </div>
      )}
      {preview && targets.length === 0 && <Notice tone="info">{t.noAgentsYet}</Notice>}
      {scripts.length > 0 && (
        <details className="scripts">
          <summary>{t.collectionScripts(scripts.length)}</summary>
          <ul>{scripts.map((path, i) => <li key={`${path}-${i}`}><code>{path}</code></li>)}</ul>
        </details>
      )}
      {error && (
        <Notice tone="bad" action={!preview ? <Button kind="quiet" onClick={() => void prepare()}>{t.retry}</Button> : undefined}>
          {error}
        </Notice>
      )}
      <div className="row end">
        <Button kind="quiet" disabled={busy} onClick={onClose}>{t.cancel}</Button>
        <Button kind="primary" busy={busy || (!preview && !error)} disabled={!preview || !agents.length || !todo.length} onClick={() => void install()}>
          {busy ? t.installing : button}
        </Button>
      </div>
    </Dialog>
  );
}
