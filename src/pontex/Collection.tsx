// 技能合集的确认窗：网页上点「安装整套」，或在 AI 工具箱里点「补齐」「更新」。
// 打开就有内容：合集名和成员先用本机缓存，校验在后台跑；按钮上写的永远是真正要装的个数。
// 套件：必装的成员锁着勾（导演离了它们做不了事）；推荐搭配排在最后、默认不勾；
// 网页上选了片型时，装好后的那句开场白换成那一种的。
import { useCallback, useEffect, useMemo, useState } from "react";
import {
  api,
  type AgentId,
  type CollectionGenre,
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
  return defaultTargets(ready).filter((agent) => ready.some((m) => needsWork(m, [agent])));
}

/** 装着、而且网站对每个成员都验证过的 Agent；或者已经装着其中某个技能的旧版（用户以前就选了在那里用，这次一起更新，
 *  免得两个 Agent 里版本不一致）。本地改过的（modified）不算：不替用户覆盖自己的修改。 */
function defaultTargets(ready: CollectionMemberPreview[]): AgentId[] {
  return (ready[0]?.preview?.targets ?? [])
    .filter((x) => x.installed)
    .map((x) => x.agent)
    .filter(
      (agent) =>
        ready.every((m) => m.preview!.targets.find((x) => x.agent === agent)?.verified) ||
        ready.some((m) => m.preview!.targets.find((x) => x.agent === agent)?.state.kind === "update"),
    );
}

/** 装好后说的那句话：网页上选了片型就用那一种的，否则用合集的。 */
export const startOf = (preview: Pick<CollectionPreview, "start" | "genres">, genre?: string | null) =>
  preview.genres?.find((g) => g.id === genre)?.start ?? preview.start;

/** 没写默认不勾的都勾；写了的，本机已经装着（不是新装）时也勾。 */
export const wanted = (m: CollectionMemberPreview) =>
  m.checked !== false || (m.preview?.targets.some((x) => x.state.kind !== "new") ?? false);

/**
 * 这一套已经装好了：每个装着、网站验证过的 Agent 上，成员都是最新的（可选的没装不算缺）。
 * 网页上又点了一次（多半是换了片型）时，就不再弹一排「已是最新」的确认窗。新装了一个 Agent、还没有这一套的，照常确认。
 */
export function alreadyThere(members: CollectionMemberPreview[]): boolean {
  if (members.some((m) => !m.preview && !m.optional)) return false;
  const ready = members.filter((m) => m.preview);
  const agents = defaultTargets(ready);
  const fine = (m: CollectionMemberPreview, agent: AgentId) => {
    const kind = m.preview!.targets.find((x) => x.agent === agent)?.state.kind;
    return kind === "up-to-date" || kind === "linked" || (m.optional && kind === "new");
  };
  return agents.length > 0 && agents.every((a) => ready.every((m) => fine(m, a)));
}

/**
 * 装好后怎么开工：一句开场白，一键复制。套件有几种片型时上面一排片型，点哪种换哪种的那句话 ——
 * 一套装一次，所有片型都能做，这里顺便让人看见。
 */
const AGENT_NAMES: Partial<Record<AgentId, string>> = { "claude-code": "Claude Code", codex: "Codex", "gemini-cli": "Gemini CLI", "grok-build": "Grok Build" };
/** 「粘到 Claude Code 或 Codex 的对话里。」：只说装到了的那几个。 */
export function pasteHint(t: T, agents: AgentId[]): string | null {
  const names = agents.map((a) => AGENT_NAMES[a] ?? a);
  return names.length ? t.pasteHint(orList(t, names)) : null;
}
export const orList = (t: T, names: string[]) => names.join(t.lang === "zh" ? " 或 " : " or ");

/** 试试这样说：有几种片型时先选一种（上面一行），下面是那一句和「复制」；hint 写粘到哪里、还没打开怎么办。 */
export function StartLine({
  start,
  genres,
  initial,
  variant,
  hint,
  t,
  children,
}: {
  start: string | null;
  genres?: CollectionGenre[];
  initial?: string | null;
  /** 片型那一行叫什么：视频「片型」、企业系统「业务」。 */
  variant?: string | null;
  hint?: React.ReactNode;
  t: T;
  children?: React.ReactNode;
}) {
  const list = genres ?? [];
  const [genre, setGenre] = useState(() => list.find((g) => g.id === initial)?.id ?? list[0]?.id ?? null);
  const line = list.find((g) => g.id === genre)?.start ?? start;
  if (!line) return null;
  const label = variant || t.collectionGenreLabel;
  return (
    <div className="start">
      {list.length > 1 && (
        <div className="genre-row">
          <span className="genre-label">{label}</span>
          <div className="segment genres" role="radiogroup" aria-label={label}>
            {list.map((g) => (
              <button key={g.id} type="button" role="radio" aria-checked={g.id === genre} className={g.id === genre ? "on" : undefined} onClick={() => setGenre(g.id)}>
                {g.label}
              </button>
            ))}
          </div>
        </div>
      )}
      <p className="start-head">{t.collectionStart}</p>
      <Copyable text={line} t={t} primary />
      {hint && <p className="start-hint">{hint}</p>}
      {children}
    </div>
  );
}

export function CollectionDialog({
  slug,
  focus,
  genre,
  t,
  onClose,
  onManage,
}: {
  slug: string;
  /** 只勾这几个成员（补齐、更新时）。 */
  focus?: string[];
  /** 网页上选中的片型。 */
  genre?: string | null;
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
        // 默认全勾，网站写了默认不勾的可选成员除外（已经装着的照常勾，不会被当成要停用）；
        // 补齐、更新时只勾那几个；停用着的不勾（尊重停用）；校验失败的不能勾。
        // 必装的总是勾着（已是最新的反正不会重装）；推荐搭配默认不勾。
        setPicked(
          new Set(
            found.members
              .filter((m) => m.preview && (m.required || (focus ? focus.includes(m.slug) : m.disabled_in.length === 0 && wanted(m))))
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
  // 补齐、更新时只管这一套里的，不再推荐搭配。
  const offer = focus ? null : (preview?.offer ?? null);
  const all = offer ? [...members, offer] : members;
  const todo = all.filter((m) => picked.has(m.slug) && needsWork(m, agents));
  // 同一份引擎每个成员各带一份：路径相同只算一次
  const scripts = [...new Set(all.filter((m) => picked.has(m.slug)).flatMap((m) => m.preview?.scripts ?? []))];
  // 必装的没能校验：只装一部分会是一套用不了的，先不装
  const blocked = members.find((m) => m.required && m.error);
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
    const results = done.map((r) => ({ r, m: all.find((m) => m.slug === r.slug)! }));
    const good = (r: CollectionMemberResult) => !r.error && r.installed.length > 0 && r.installed.every((i) => i.ok);
    const okCount = results.filter(({ r }) => good(r)).length;
    const start = startOf(preview, genre);
    const entry = results.some(({ r, m }) => m.entry && good(r)) && start;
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
                <span className="step" aria-hidden>{row.m === offer ? "+" : i + 1}</span>
                <span className="agent-text">
                  <strong>{row.m.role || row.m.title}{row.m.role && row.m.title !== row.m.role && <span className="soft">{row.m.title}</span>}</strong>
                  <small className={line.bad ? "bad" : undefined}>{line.text}</small>
                </span>
              </li>
            );
          })}
        </ul>
        {okCount > 0 &&
          (entry ? (
            <StartLine key={genre ?? ""} start={preview.start} genres={preview.genres} variant={preview.variantLabel} initial={genre} hint={pasteHint(t, agents)} t={t}>
              <p className="note">{t.collectionSelfCheck}</p>
            </StartLine>
          ) : (
            <div className="start">
              <p>{t.collectionStartPlain}</p>
              <p className="note">{t.collectionSelfCheck}</p>
            </div>
          ))}
        <div className="row end">
          {okCount > 0 && <Button kind="quiet" onClick={onManage}>{t.collectionManage}</Button>}
          <Button kind="primary" autoFocus onClick={onClose}>{t.done}</Button>
        </div>
      </Dialog>
    );
  }

  /* ───────── 已经装好了：网页上又点了一次（多半换了片型），不再让人对着一排「已是最新」 ───────── */
  if (preview && !error && !focus && alreadyThere(members)) {
    return (
      <Dialog title={t.collectionReadyTitle(preview.title)} onClose={onClose}>
        <StartLine key={genre ?? ""} start={preview.start} genres={preview.genres} variant={preview.variantLabel} initial={genre} hint={pasteHint(t, defaultTargets(members.filter((m) => m.preview)))} t={t} />
        <div className="row end">
          <Button kind="quiet" onClick={onManage}>{t.collectionManage}</Button>
          <Button kind="primary" autoFocus onClick={onClose}>{t.done}</Button>
        </div>
      </Dialog>
    );
  }

  /* ───────── 确认 ───────── */
  const rows = preview
    ? members.map((m) => ({ slug: m.slug, role: m.role, title: m.title, optional: m.optional, required: m.required, optionalNote: m.optionalNote, m }))
    : (info?.members ?? []).map((m) => ({ slug: m.slug, role: m.role, title: "", optional: m.optional, required: m.required, optionalNote: m.optionalNote, m: null }));
  const together = (preview?.suite ?? info?.suite) && rows.length > 0 && rows.every((r) => r.required);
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
  const settled = Boolean(preview) && (!targets.length || !all.some((m) => needsWork(m, targets.map((x) => x.agent))));
  const unverified = (agent: AgentId) => members.some((m) => m.preview && !m.preview.targets.find((x) => x.agent === agent)?.verified);
  // 要做的全是换新版：按钮说「更新」。
  const updating = todo.length > 0 && todo.every((m) => targetsOf(m, agents).every((x) => x.state.kind !== "new" && x.state.kind !== "renamed"));
  const button = !preview
    ? t.collectionChecking
    : !agents.length
      ? t.collectionPickAgent
      : todo.length
        ? updating
          ? t.collectionUpdateN(todo.length)
          : t.collectionInstall(todo.length)
        : t.collectionAllCurrent;
  const flip = (slug: string) =>
    setPicked((now) => {
      const next = new Set(now);
      if (!next.delete(slug)) next.add(slug);
      return next;
    });

  return (
    <Dialog title={title} onClose={onClose} locked={busy}>
      {(preview?.description ?? info?.description) && <p className="muted lead-in">{preview?.description ?? info?.description}</p>}
      {rows.length > 0 && <p className="list-head">{together ? t.collectionTogether(rows.length, flow) : t.collectionCount(rows.length, flow)}</p>}
      <ul className="list compact members">
        {rows.map((row, i) => {
          const line = status(row.m);
          const can = Boolean(row.m?.preview) && !busy && !row.required;
          // 校验完之前先显示默认的勾（补齐时只勾那几个），校验完不会整排跳一下。必装的一直勾着。
          const checked = row.required || (row.m ? picked.has(row.slug) : focus ? focus.includes(row.slug) : true);
          return (
            <li key={row.slug}>
              <label className="pick" title={row.required ? t.collectionRequired : undefined}>
                <input type="checkbox" disabled={!can} checked={checked} aria-description={row.required ? t.collectionRequired : undefined} onChange={() => flip(row.slug)} />
                <span className="step" aria-hidden>{i + 1}</span>
                <span className="agent-text">
                  <strong>
                    {row.role || row.title || row.slug}
                    {row.role && row.title && row.title !== row.role && <span className="soft">{row.title}</span>}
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
        {offer && (
          <li>
            <label className="pick">
              <input type="checkbox" disabled={!offer.preview || busy} checked={picked.has(offer.slug)} onChange={() => flip(offer.slug)} />
              <span className="step" aria-hidden>+</span>
              <span className="agent-text">
                <strong>
                  {offer.title}
                  <span className="tag">{t.collectionOffer}</span>
                </strong>
                <small className={offer.error ? "bad" : undefined}>
                  {offer.error ? reason(t, offer.error) : picked.has(offer.slug) ? status(offer).text : [offer.note, t.collectionOfferNote].filter(Boolean).join(" · ")}
                </small>
              </span>
            </label>
          </li>
        )}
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
      {!error && blocked && (
        <Notice tone="bad" action={<Button kind="quiet" onClick={() => void prepare()}>{t.retry}</Button>}>
          {t.collectionRequiredFailed(blocked.role || blocked.title)}
        </Notice>
      )}
      <div className="row end">
        {/* 这一套本身没有要做的（在所有装着的 Agent 上都已是最新，或者没有 Agent）：左边是「关闭」，没什么可取消的。
            只看这一套本身，不看勾了哪些：不然勾来勾去，按钮上的字跟着变。 */}
        <Button kind="quiet" disabled={busy} onClick={onClose}>{settled ? t.close : t.cancel}</Button>
        <Button kind="primary" busy={busy || (!preview && !error)} disabled={!preview || !agents.length || !todo.length || Boolean(blocked)} onClick={() => void install()}>
          {busy ? (updating ? t.updating : t.installing) : button}
        </Button>
      </div>
    </Dialog>
  );
}
