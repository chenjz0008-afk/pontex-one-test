import { useEffect, useRef, useState } from "react";
import { api, type Agent, type AgentId, type Outcome, type Progress, type Snapshot, type Target } from "./api";
import { actionText, reason, statusText, timeText, tone, type T } from "./i18n";
import { active, Bar, cancellable, MirrorCommand, phaseText, useInstaller } from "./Install";
import { isWindows, OpenButton, opensIn, useOpenCodex } from "./Launch";
import { AgentIcon, Button, CopyButton, Dialog, InfoTip, Notice, useToast } from "./ui";
import { arrange, loadOrder, rank, saveOrder } from "./agentOrder";

export function Home({ snapshot, t }: { snapshot: Snapshot; t: T }) {
  const [open, setOpen] = useState<AgentId | null>(null);
  const [busy, setBusy] = useState<AgentId | null>(null);
  const [message, setMessage] = useState<{ bad: boolean; text: string } | null>(null);
  const [asking, setAsking] = useState<{ agent: Agent; what: "remove" | "restore" } | null>(null);
  const { progress, missing, install, dialog } = useInstaller(snapshot, t);
  const toast = useToast();
  const installed = snapshot.agents.filter((a) => a.install.state === "installed");
  // 常用的在前（见 agentOrder.ts）：页面出现时排一次，看着的时候不动。
  // 在第一帧之前就排好（不会先闪一下旧顺序）；检测还没出结果时沿用上次的顺序，出了结果再排。
  const checked = !snapshot.agents.some((a) => a.install.state === "checking");
  const sortNow = (agents: Agent[]) => {
    const next = rank(agents, loadOrder());
    saveOrder(next);
    return next;
  };
  const [order, setOrder] = useState<AgentId[]>(() => (checked ? sortNow(snapshot.agents) : loadOrder()));
  const ranked = useRef(checked);
  const latest = useRef(snapshot.agents);
  latest.current = snapshot.agents;
  useEffect(() => {
    if (checked && !ranked.current) {
      ranked.current = true;
      setOrder(sortNow(latest.current));
    }
  }, [checked]);
  useEffect(() => {
    // 从托盘把窗口叫出来、从最小化恢复：算「重新出现」（只是切到别的程序再切回来不算，窗口一直看得见）。
    const shown = () => {
      if (document.visibilityState === "visible" && ranked.current) setOrder(sortNow(latest.current));
    };
    document.addEventListener("visibilitychange", shown);
    return () => document.removeEventListener("visibilitychange", shown);
  }, []);
  const agents = arrange(snapshot.agents, order);
  const using = installed.filter((a) => a.current === "pontex");
  // 说明类的提示看过就走，出错的留着。
  useEffect(() => {
    if (!message || message.bad) return;
    const timer = setTimeout(() => setMessage(null), 8000);
    return () => clearTimeout(timer);
  }, [message]);

  async function act(agent: AgentId, work: () => Promise<Outcome | Outcome[] | unknown>): Promise<boolean> {
    setBusy(agent);
    setMessage(null);
    try {
      const result = await work();
      const outcome = (Array.isArray(result) ? result[0] : result) as Partial<Outcome> | null;
      if (outcome?.error) {
        setMessage({ bad: true, text: reason(t, outcome.error) });
        return false;
      }
      if (outcome?.locked_sessions) setMessage({ bad: false, text: t.lockedSessions(outcome.locked_sessions) });
      return true;
    } catch (cause) {
      setMessage({ bad: true, text: reason(t, String(cause)) });
      return false;
    } finally {
      setBusy(null);
    }
  }

  /** 改 PonteX 主模型：和切换一样说清楚什么时候生效（正在用 PonteX：新开的会话；用原生：切到 PonteX 后）。 */
  async function changeModel(agent: Agent, model: string) {
    const ok = await act(agent.id, () => api.setModel(agent.id, model));
    if (ok) toast({ text: t.modelChanged(agent.label, model), sub: t.modelChangedSub(agent.label, agent.current === "pontex") });
  }

  /** 切 PonteX / 原生：说清楚要彻底关闭再打开才生效，能撤销。 */
  async function pick(agent: Agent, target: Target) {
    const before = agent.current;
    const ok = await act(agent.id, () => api.switch(agent.id, target));
    if (!ok) return;
    toast({
      text: t.switchedTo(agent.label, target),
      sub: t.restartOne(agent.label),
      undo: before && before !== target ? () => act(agent.id, () => api.switch(agent.id, before)) : undefined,
    });
  }

  return (
    <section>
      <h1 className="sr-only">{t.homeTitle}</h1>
      <div className="page-head">
        {/* 第一次打开、还在检查：先不报「0 个已安装」（不准），占位条等结果。 */}
        {snapshot.agents.some((a) => a.install.state === "checking") ? (
          <span className="summary skeleton-text">
            <span className="skeleton" aria-hidden />
            <span className="sr-only">{t.checking}</span>
          </span>
        ) : (
          <span className="summary">{t.summary(installed.length, using.length)}</span>
        )}
        <span className="agent-actions">
          {missing.length > 1 && <Button kind="plain" onClick={() => install(missing)}>{t.installAll(missing.length)}</Button>}
        </span>
      </div>
      {snapshot.cc_switch_present && !snapshot.prefs.coexist_notice_seen && (
        <Notice
          action={
            <Button
              kind="quiet"
              onClick={() => void api.setPrefs({ ...snapshot.prefs, coexist_notice_seen: true })}
            >
              {t.gotIt}
            </Button>
          }
        >
          {t.coexist}
        </Notice>
      )}
      {message && (
        <Notice
          tone={message.bad ? "bad" : "info"}
          action={<Button kind="quiet" onClick={() => setMessage(null)}>{t.dismiss}</Button>}
        >
          {message.text}
        </Notice>
      )}
      <ul className="list">
        {agents.map((agent) => (
          <Row
            key={agent.id}
            agent={agent}
            t={t}
            busy={busy === agent.id}
            locked={busy !== null}
            open={open === agent.id}
            toggle={() => setOpen(open === agent.id ? null : agent.id)}
            act={(work) => void act(agent.id, work)}
            setModel={(model) => void changeModel(agent, model)}
            pick={(target) => void pick(agent, target)}
            firstTime={!snapshot.prefs.launched_once}
            progress={progress[agent.id]}
            connected={snapshot.connected}
            keyHint={snapshot.key_hint}
            onInstall={() => install([agent])}
            ask={(what) => setAsking({ agent, what })}
            hint={agent.id === "codex" && Boolean(agent.app) && snapshot.prefs.codex_app_hint}
            codexZh={agent.id === "codex" && t.lang === "zh" ? snapshot.prefs.codex_zh : null}
            setCodexZh={(on) => void api.setPrefs({ ...snapshot.prefs, codex_zh: on }).catch((cause) => toast({ bad: true, text: reason(t, String(cause)) }))}
            onHint={(desktop) => {
              void api.setPrefs({ ...snapshot.prefs, codex_app_hint: false });
              if (desktop)
                api.open("codex-shortcut").then(
                  () => toast({ text: t.desktopIconDone }),
                  (cause) => toast({ bad: true, text: reason(t, String(cause)) }),
                );
            }}
          />
        ))}
      </ul>
      <p className="note">{t.restartNote}</p>
      {dialog}
      {asking && (
        <Dialog
          title={asking.what === "remove" ? t.uninstallTitle(asking.agent.label) : t.restoreTitle(asking.agent.label)}
          onClose={() => setAsking(null)}
        >
          <p>{asking.what === "remove" ? t.uninstallConfirm(asking.agent.label) : t.restoreConfirm(asking.agent.label)}</p>
          <div className="row end">
            <Button kind="quiet" autoFocus onClick={() => setAsking(null)}>{t.cancel}</Button>
            <Button
              kind="danger"
              onClick={() => {
                const { agent, what } = asking;
                void act(agent.id, () => (what === "remove" ? api.uninstall(agent.id) : api.disconnect(agent.id)));
                setAsking(null);
              }}
            >
              {asking.what === "remove" ? t.uninstall : t.restoreOne}
            </Button>
          </div>
        </Dialog>
      )}
    </section>
  );
}

function Row(props: {
  agent: Agent;
  t: T;
  busy: boolean;
  locked: boolean;
  open: boolean;
  toggle: () => void;
  act: (work: () => Promise<unknown>) => void;
  setModel: (model: string) => void;
  progress?: Progress;
  connected: boolean;
  /** 已连接的 Key 的开头几位，提示里说「这把 Key」时用。 */
  keyHint: string | null;
  onInstall: () => void;
  ask: (what: "remove" | "restore") => void;
  pick: (target: Target) => void;
  firstTime: boolean;
  /** Codex 桌面版刚装好：下面提醒一次以后从哪里打开。 */
  hint: boolean;
  /** 收起提醒；`true` 是顺便在桌面放个图标。 */
  onHint: (desktop: boolean) => void;
  /** Codex 桌面版的「中文界面」勾没勾；不显示这一项时为 null（不是 Codex、One 是英文界面）。 */
  codexZh: boolean | null;
  setCodexZh: (on: boolean) => void;
}) {
  const { agent, t, act, progress } = props;
  const busy = active(progress);
  const failed = progress?.phase === "failed" && (agent.installable || Boolean(agent.update));
  const cancelled = failed && progress?.error === "INSTALL_CANCELLED";
  const installed = agent.install.state === "installed";
  const run = () => {
    switch (agent.status.action) {
      case "install":
        if (agent.installable) return props.onInstall();
        return agent.mirror ? props.toggle() : void api.open("install", agent.id);
      case "verify":
        return act(() => api.verify(agent.id));
      case "apply":
        // 和点分段里的「PonteX」一样：切完说一声要重开才生效，能撤销。
        return props.pick("pontex");
      case "open-app":
        return act(() => api.open("workbuddy"));
      case "show-detail":
        return props.toggle();
      default:
        return undefined;
    }
  };
  // 最右边永远是一个：装了的是「打开」，能装的是「安装」。别的动作（验证、接入、查看）放在它左边。
  const installButton = !busy && agent.installable && (agent.status.action === "install" || failed);
  const opens = opensIn(agent);
  const action = agent.status.action === "open-app" && opens ? null : agent.status.action;
  const label = installButton ? "" : action === "install" && agent.installable ? "" : action ? actionText(t, agent) : "";
  return (
    <li className={props.open ? "open" : undefined}>
      <div className="agent-row">
        <button
          type="button"
          className="agent-main"
          aria-expanded={props.open}
          aria-controls={`detail-${agent.id}`}
          onClick={props.toggle}
        >
          <AgentIcon id={agent.id} />
          <span className="agent-text">
            <strong>{agent.label}</strong>
            {/* 只有第一次打开（还没有上次的结果）才会在检查：占位条代替一行字，行高不变。 */}
            {agent.status.code === "checking" && !progress ? (
              <small className="skeleton-text">
                <span className="skeleton" aria-hidden />
                <span className="sr-only">{t.checking}</span>
              </small>
            ) : (
              <small>
                <span className={`dot ${failed && !cancelled ? "bad" : tone(agent)}`} aria-hidden />
                {progress && (busy || failed) ? phaseText(t, progress) : statusText(t, agent)}
                {/* 怎么开通：收起时像链接一样提示能点开；展开后说明就在下面，不再重复。 */}
                {!progress && installed && agent.status.detail === "GEMINI_CHANNEL" && !props.open && (
                  <> · <span className="inline-link">{t.howToEnable}</span></>
                )}
              </small>
            )}
            {progress && busy && progress.phase !== "queued" && <Bar progress={progress} />}
          </span>
        </button>
        <div className="agent-actions">
          {busy && cancellable(progress!) && <Button kind="quiet" onClick={() => void api.installCancel(agent.id)}>{t.cancel}</Button>}
          {!busy && agent.update && (
            <Button kind="plain" onClick={() => void api.install([agent.id])}>{t.upgrade(agent.update)}</Button>
          )}
          {!busy && label && (
            <Button kind={agent.status.code === "ready" ? "primary" : "quiet"} busy={props.busy} disabled={props.locked} onClick={run}>{label}</Button>
          )}
          {installed && agent.switchable && (
            <Segment agent={agent} t={t} connected={props.connected} disabled={props.locked} onPick={props.pick} />
          )}
          {installButton && (
            <Button kind="plain" busy={props.busy} disabled={props.locked} onClick={run}>{failed && !cancelled ? t.retry : t.install}</Button>
          )}
          {!busy && opens && <OpenButton agent={agent} t={t} firstTime={props.firstTime} disabled={props.locked} />}
        </div>
      </div>
      {props.hint && (
        <div className="row-hint">
          <p>{t.codexHint(isWindows)}</p>
          {isWindows && <Button onClick={() => props.onHint(true)}>{t.desktopIcon}</Button>}
          <Button kind="quiet" onClick={() => props.onHint(false)}>{t.gotIt}</Button>
        </div>
      )}
      {props.open && <Detail agent={agent} t={t} locked={props.locked || busy} act={act} setModel={props.setModel} ask={props.ask} codexZh={props.codexZh} setCodexZh={props.setCodexZh} keyHint={props.keyHint} />}
    </li>
  );
}

function Segment({ agent, t, connected, disabled, onPick }: { agent: Agent; t: T; connected: boolean; disabled: boolean; onPick: (target: Target) => void }) {
  const waiting = agent.status.code === "no-model";
  const why = agent.status.detail === "GEMINI_CHANNEL" ? t.geminiOffHint : t.noModelHint;
  const options: { target: Target; label: string; off?: boolean; hint?: string }[] = [
    { target: "pontex", label: "PonteX", off: !connected || waiting, hint: waiting ? why : undefined },
    { target: "native", label: t.native },
  ];
  // 域名放在悬停里：按钮上写太长，也没人记得住。
  if (agent.previous) options.push({ target: "previous", label: t.other, hint: agent.previous });
  return (
    <div className="segment" role="radiogroup" aria-label={agent.label}>
      {options.map((option) => {
        const on = agent.current === option.target;
        return (
          <button
            key={option.target}
            type="button"
            role="radio"
            aria-checked={on}
            className={on ? "on" : undefined}
            disabled={disabled || option.off}
            title={option.hint}
            onClick={() => !on && onPick(option.target)}
          >
            {option.label}
          </button>
        );
      })}
    </div>
  );
}

function Detail({ agent, t, locked, act, setModel, ask, codexZh, setCodexZh, keyHint }: { agent: Agent; t: T; locked: boolean; act: (work: () => Promise<unknown>) => void; setModel: (model: string) => void; ask: (what: "remove" | "restore") => void; codexZh: boolean | null; setCodexZh: (on: boolean) => void; keyHint: string | null }) {
  const openCodex = useOpenCodex(t);
  const toast = useToast();
  const [checking, setChecking] = useState(false);
  /** 在控制台加好渠道后：马上查一次，告诉用户结果（不用等后台每十分钟一次的检查）。 */
  async function recheck() {
    setChecking(true);
    try {
      await api.refresh(true);
      const view = await api.snapshot();
      const now = view.kind === "ready" ? view.snapshot.agents.find((a) => a.id === agent.id) : undefined;
      if (now?.status.detail === "GEMINI_CHANNEL") toast({ info: true, text: t.geminiOffStill });
      else if (now?.status.code === "ready") toast({ text: t.geminiOffDone });
    } catch (cause) {
      toast({ bad: true, text: reason(t, String(cause)) });
    } finally {
      setChecking(false);
    }
  }
  const channel = agent.status.detail === "GEMINI_CHANNEL";
  const [opening, setOpening] = useState(false);
  const open = () =>
    act(async () => {
      setOpening(true);
      try {
        return await openCodex();
      } finally {
        setOpening(false);
      }
    });
  const unusable = agent.install.state === "missing" || agent.install.state === "broken";
  const version = agent.install.state === "installed" ? agent.install.version : null;
  return (
    <div className="detail" id={`detail-${agent.id}`}>
      <dl>
        {version && version !== agent.app && (<><dt>{t.version}</dt><dd>{version}{agent.managed && ` · ${t.managed}`}</dd></>)}
        {agent.app && (
          <>
            <dt>{t.appOption}</dt>
            {/* 桌面版这一组：版本 → 中文适配 → 打开。先设定、再动手，打开是这一组的落点。 */}
            <dd className="app-group">
              {agent.app}
              {codexZh !== null && (
                <>
                  {/* 立即生效的设置一律用开关（和设置页一致）；i 不在 label 里，点它不会拨动开关。 */}
                  <span className="option-line">
                    <label className="inline-check">
                      <input type="checkbox" role="switch" checked={codexZh} aria-describedby="codex-zh-hint" onChange={(event) => setCodexZh(event.target.checked)} />
                      {t.codexZh}
                    </label>
                    <InfoTip label={t.codexZhWhy} text={t.codexZhAbout} />
                  </span>
                  <small className="field-hint" id="codex-zh-hint">{t.codexZhHint}</small>
                </>
              )}
              <span className="app-open">
                <Button kind="tonal" busy={opening} disabled={locked && !opening} onClick={open}>{t.openApp}</Button>
              </span>
            </dd>
          </>
        )}
        {agent.route.file && (<><dt>{t.location}</dt><dd className="path">{agent.route.file}</dd></>)}
        {agent.options.length > 0 && agent.connected && agent.id !== "workbuddy" && (
          <>
            <dt><label htmlFor={`model-${agent.id}`}>{t.model}</label></dt>
            <dd>
              <select
                id={`model-${agent.id}`}
                value={agent.model ?? ""}
                disabled={locked}
                onChange={(event) => setModel(event.target.value)}
              >
                {(!agent.model || !agent.options.includes(agent.model)) && (
                  <option value={agent.model ?? ""}>{agent.model ?? "—"}</option>
                )}
                {agent.options.map((id) => <option key={id}>{id}</option>)}
              </select>
              {/* 正在用原生时，这里改的只在切到 PonteX 后才用上：说清楚，免得以为改了没反应 */}
              {agent.current !== "pontex" && <small className="field-hint">{t.modelOnNative}</small>}
            </dd>
          </>
        )}
        {agent.verify && agent.current === "pontex" && (
          <>
            <dt>{t.lastVerify}</dt>
            <dd>
              {timeText(t, agent.verify.at)} · {agent.verify.ok ? t.verifyOk : reason(t, agent.verify.reason)}
              {!agent.verify.ok && agent.verify.request_id && <small className="path">{t.requestId} {agent.verify.request_id}</small>}
            </dd>
          </>
        )}
        {agent.overrides.length > 0 && (
          <>
            <dt>{t.envNotes}</dt>
            <dd>
              {agent.overrides.map((o) => (
                <p key={o.name + o.source}>
                  <code>{o.name}</code> <span className="path">{o.source}</span>
                  <small>{o.blocking ? t.envBlocking : t.envHarmless}</small>
                </p>
              ))}
            </dd>
          </>
        )}
      </dl>
      {agent.install.state === "broken" && <p>{t.brokenHint(agent.install.path)}</p>}
      {unusable && agent.mirror && (
        <>
          {agent.install.state === "missing" && <p className="muted">{t.mirrorCommand}</p>}
          <MirrorCommand agent={agent} t={t} />
        </>
      )}
      {/* 和 AI 工具箱里「媒体还没开通」同一套：一段话 + 复制给管理员 + 打开控制台；多一个「重新检测」。 */}
      {channel && (
        <>
          <p className="note">{t.geminiOffHow(keyHint ?? "", agent.install.state !== "installed")}</p>
          <div className="row" style={{ marginBottom: 12 }}>
            <CopyButton text={t.geminiOffAdmin(keyHint ?? "")} label={t.mediaCopyForAdmin} done={t.copied} />
            <Button kind="quiet" onClick={() => void api.open("console")}>{t.mediaOpenConsole} ↗</Button>
            <Button kind="quiet" busy={checking} onClick={() => void recheck()}>{t.recheck}</Button>
          </div>
        </>
      )}
      {/* 只对还在用个人 Google 账号登录的人说；走 PonteX、用自己 Key 的不打扰。 */}
      {agent.id === "gemini-cli" && agent.route.kind === "official" && !channel && <p className="note">{t.officialOffline}</p>}
      <div className="row">
        {agent.route.kind === "pontex" && (
          <Button kind="plain" disabled={locked} onClick={() => act(() => api.verify(agent.id))}>{t.verifyNow}</Button>
        )}
        {agent.connected && (agent.current === "pontex") && (
          <Button kind="plain" disabled={locked} onClick={() => ask("restore")}>{t.restoreOne}</Button>
        )}
        {agent.app_installable && !unusable && (
          <Button kind="plain" disabled={locked} onClick={() => act(() => api.install([agent.id], true))}>{t.installApp}</Button>
        )}
        {agent.managed && <Button kind="danger" disabled={locked} onClick={() => ask("remove")}>{t.uninstall}</Button>}
      </div>
    </div>
  );
}
