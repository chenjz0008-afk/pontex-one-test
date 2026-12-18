import { useId, useState, type FormEvent } from "react";
import { api, type AgentId, type KeyReport, type Outcome, type Snapshot } from "./api";
import { list, outcomeText, reason, statusText, timeText, type T } from "./i18n";
import { active, Bar, cancellable, phaseText, useInstaller } from "./Install";
import { AgentIcon, Button, Notice } from "./ui";
import lineMarkSvg from "@/assets/brand/pontex-mark-line.svg?raw";

type Step =
  | { at: "key" }
  | { at: "plan"; report: KeyReport }
  | { at: "result"; outcomes: Outcome[] };

/** 两步：先验证 Key，再列出会改什么，用户点头才写。 */
/** Key 本身的问题：下一步都要去控制台（复制新 Key、充值、调额度）。 */
export const CONSOLE_FIXES = ["INVALID_API_KEY", "API_KEY_REVOKED", "API_KEY_EXPIRED", "INSUFFICIENT_BALANCE", "PERIOD_LIMIT_EXCEEDED", "MEMBER_QUOTA_EXCEEDED", "WALLET_FROZEN"];

export function Connect({ snapshot, t, onDone }: { snapshot: Snapshot; t: T; onDone: () => void }) {
  const [step, setStep] = useState<Step>({ at: "key" });
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState(false);
  /** Key 刚验证通过：背景的光亮一下再进下一步。 */
  const [passed, setPassed] = useState(false);
  const [error, setError] = useState("");
  // 这几种 Key 问题，下一步都是去控制台：提示旁边直接给按钮。
  const [toConsole, setToConsole] = useState(false);
  const { progress, missing, install, dialog } = useInstaller(snapshot, t);
  // 默认全部接入；原来的配置会留底，随时切得回去。读不懂的不动。
  const [picked, setPicked] = useState<Set<AgentId>>(
    () =>
      new Set(
        snapshot.agents
          .filter((a) => a.route.kind !== "unreadable")
          .map((a) => a.id),
      ),
  );

  async function check(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    setError("");
    try {
      const report = await api.checkKey(key);
      if (report.usable) {
        // 通过的一瞬间背景的光亮一下（约半秒）再进下一步，「接通了」看得见；减少动态效果时直接进。
        if (!stillness()) {
          setPassed(true);
          await new Promise((done) => setTimeout(done, PASS_BEAT));
          setPassed(false);
        }
        setStep({ at: "plan", report });
      } else {
        setError(reason(t, report.reason));
        setToConsole(CONSOLE_FIXES.includes(report.reason ?? ""));
      }
    } catch (cause) {
      setError(reason(t, String(cause)));
    } finally {
      setBusy(false);
    }
  }

  async function apply() {
    setBusy(true);
    setError("");
    try {
      const choices = snapshot.agents.map((a) => ({ agent: a.id, apply: picked.has(a.id) }));
      const { outcomes } = await api.connect(key, choices);
      setKey("");
      setStep({ at: "result", outcomes });
    } catch (cause) {
      setError(reason(t, String(cause)));
    } finally {
      setBusy(false);
    }
  }

  if (step.at === "key")
    return (
      <section className={passed ? "narrow hero key-screen passed" : "narrow hero key-screen"}>
        <KeyHero />
        <h1>{t.connectTitle}</h1>
        <p className="lead">{t.connectLead}</p>
        <form onSubmit={(event) => void check(event)}>
          <label htmlFor="px-key" className="sr-only">{t.keyLabel}</label>
          <div className="key-row">
            <input
              id="px-key"
              type="password"
              value={key}
              placeholder="px-"
              autoComplete="off"
              autoCorrect="off"
              spellCheck={false}
              autoFocus
              aria-invalid={Boolean(error)}
              aria-describedby="px-key-note"
              onChange={(event) => {
                setKey(event.target.value);
                setError("");
                setToConsole(false);
              }}
            />
            <Button kind="primary" type="submit" busy={busy} disabled={!key.trim()}>
              {busy ? t.verifying : t.next}
            </Button>
          </div>
        </form>
        {error && (
          <Notice tone="bad" action={toConsole ? <Button kind="plain" onClick={() => void api.open("console")}>{t.consoleAction} ↗</Button> : undefined}>
            {error}
          </Notice>
        )}
        <button type="button" className="link" onClick={() => void api.open("key")}>
          {t.keyHelp} →
        </button>
        <p id="px-key-note" className="note"><LockGlyph />{t.keyStored}</p>
        <ul className="supported" aria-label={t.planTitle}>
          {snapshot.agents.map((agent) => (
            <li key={agent.id}><AgentIcon id={agent.id} />{agent.label}</li>
          ))}
        </ul>
      </section>
    );

  if (step.at === "plan")
    return (
      <section>
        <h1>{t.planTitle}</h1>
        <p className="lead">{t.planLead}</p>
        <p className="lead-sub">{t.planBuiltin}</p>
        <ModelsNotice report={step.report} snapshot={snapshot} t={t} />
        {step.report.rotated_until && (
          <Notice tone="warn">{t.rotatedNotice(timeText(t, step.report.rotated_until))}</Notice>
        )}
        <ul className="list">
          {snapshot.agents.map((agent) => {
            const broken = agent.route.kind === "unreadable";
            return (
              <li key={agent.id}>
                <label className="pick">
                  <input
                    type="checkbox"
                    checked={picked.has(agent.id) && !broken}
                    disabled={broken || busy}
                    onChange={() =>
                      setPicked((now) => {
                        const next = new Set(now);
                        if (!next.delete(agent.id)) next.add(agent.id);
                        return next;
                      })
                    }
                  />
                  <AgentIcon id={agent.id} />
                  <span className="agent-text">
                    <strong>
                      {agent.label}
                      {step.report.missing.includes(agent.id) && <span className="tag wait">{t.waitModel}</span>}
                    </strong>
                    <small>{nowText(t, agent, picked.has(agent.id))}</small>
                  </span>
                </label>
              </li>
            );
          })}
        </ul>
        {error && <Notice tone="bad">{error}</Notice>}
        <div className="row end">
          <Button kind="quiet" disabled={busy} onClick={() => setStep({ at: "key" })}>{t.changeKey}</Button>
          <Button kind="primary" busy={busy} disabled={picked.size === 0} onClick={() => void apply()}>
            {busy ? t.applying : t.apply}
          </Button>
        </div>
        <p className="note">{t.planVerifyNote}</p>
      </section>
    );

  const locked = step.outcomes.find((o) => o.locked_sessions)?.locked_sessions;
  return (
    <section>
      <div className="title-row">
        <h1>{t.resultTitle}</h1>
        {missing.length > 1 && <Button kind="plain" onClick={() => install(missing)}>{t.installAll(missing.length)}</Button>}
      </div>
      <ul className="list">
        {step.outcomes.map((outcome) => {
          const agent = snapshot.agents.find((a) => a.id === outcome.agent)!;
          const now = progress[agent.id];
          const busy = active(now);
          const failed = now?.phase === "failed" && agent.installable;
          // 在这一页装好的、模型开通了的：显示它现在的状态（多半是「可以切到 PonteX 了」）。
          const late = ["waiting", "no-model"].includes(outcome.result) && ["ready", "written", "verified", "failed"].includes(agent.status.code);
          const ready = agent.status.code === "ready";
          const text =
            now && (busy || failed) ? phaseText(t, now)
            : late ? statusText(t, agent)
            : outcomeText(t, outcome);
          const bad = Boolean(outcome.error) || (failed && now?.error !== "INSTALL_CANCELLED") || (late && agent.status.code === "failed");
          return (
            <li key={outcome.agent}>
              <AgentIcon id={outcome.agent} />
              <span className="agent-text">
                <strong>{agent.label}</strong>
                <small className={bad ? "bad" : undefined}>{text}</small>
                {now && busy && now.phase !== "queued" && <Bar progress={now} />}
              </span>
              <span className="agent-actions">
                {now && busy && cancellable(now) && <Button kind="quiet" onClick={() => void api.installCancel(agent.id)}>{t.cancel}</Button>}
                {!busy && agent.installable && <Button kind="plain" onClick={() => install([agent])}>{failed ? t.retry : t.install}</Button>}
                {!busy && ready && <Button kind="primary" onClick={() => void api.switch(agent.id, "pontex")}>{t.switchToPontex}</Button>}
                {agent.id === "workbuddy" && agent.install.state === "missing" && (
                  <Button kind="quiet" onClick={() => void api.open("install", agent.id)}>{t.officialSite}</Button>
                )}
              </span>
            </li>
          );
        })}
      </ul>
      {dialog}
      {locked ? <Notice>{t.lockedSessions(locked)}</Notice> : null}
      <p className="note">{t.newSession}</p>
      <div className="row end">
        <Button kind="primary" autoFocus onClick={onDone}>{t.done}</Button>
      </div>
    </section>
  );
}

/** 这把 Key 的额度、模型：没额度照常配置；哪几个 Agent 还没开通模型，照常接入、照常装，开通后提醒切换。 */
function ModelsNotice({ report, snapshot, t }: { report: KeyReport; snapshot: Snapshot; t: T }) {
  const names = snapshot.agents.filter((a) => report.missing.includes(a.id)).map((a) => a.label);
  if (!report.listed && report.reason !== "NO_MODELS") return <Notice tone="warn">{t.quotaNotice}</Notice>;
  if (!names.length) return null;
  const all = report.reason === "NO_MODELS" || names.length === snapshot.agents.length;
  return (
    <Notice action={<Button kind="quiet" onClick={() => void api.open("console")}>{t.openModels} ↗</Button>}>
      {all ? t.modelsNone : t.modelsMissing(list(t, names))}
    </Notice>
  );
}

function nowText(t: T, agent: Snapshot["agents"][number], picked: boolean): string {
  if (agent.route.kind === "unreadable") return t.planNowBroken;
  if (agent.install.state === "missing") return t.planNowMissing;
  if (agent.id === "workbuddy") return t.planNowWb;
  switch (agent.route.kind) {
    case "pontex":
      return t.planNow + t.planNowPontex;
    case "other":
      return t.planNow + (picked ? t.planNowOther : t.planNowOtherKept)(agent.route.name ?? "");
    case "official-key":
      return `${t.planNow}${t.planNowNative} · ${agent.route.via ?? ""}`;
    default:
      return t.planNow + t.planNowNative;
  }
}

/** 通过后停留多久再进下一步（和 ui.css 里 key-light-pass 的时长一致）。 */
const PASS_BEAT = 480;
const stillness = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

/**
 * 第一次见面的一屏：背后一大片淡淡的光，前面是线条画的品牌图形（空心，像桥的图纸）。
 * 线和光同一组颜色（左蓝、中紫、右粉），像是光勾出来的。进场时线描一遍；Key 通过的一瞬间图形填满（桥接通了）。
 * 光只用在这里，其余页面保持安静。纯装饰，读屏跳过。
 */
function KeyHero() {
  return (
    <div className="key-hero" aria-hidden>
      <span className="key-light" />
      <LineMark />
    </div>
  );
}

/** 线条版品牌图形的各段（pontex-mark-line.svg）：line 是要描的闭合轮廓（屋顶、两条腿），
 *  tip 是两只手臂（左、右），solid 是原图的檐，只在图形填满时用。 */
const PARTS = [...lineMarkSvg.matchAll(/data-part="(\w+)" d="([^"]+)"/g)].map((m) => ({ kind: m[1], d: m[2] }));
const partsOf = (kind: string) => PARTS.filter((p) => p.kind === kind).map((p) => p.d);
const OUTLINES = partsOf("line");
const ARMS = partsOf("tip");
const SOLID = [...OUTLINES, ...partsOf("solid")];

/**
 * 线条版的品牌图形（由 tools/pontex-line-mark.py 从原图算出来，不是机械描边）：
 * - 屋顶、两条腿各是一条闭合的线，处处一样粗、没有断口；
 * - 两只手臂各是一笔弧线：原图里檐的上沿和腿的上沿在腿外角同一点、同一斜率，所以手臂就是腿上沿往外延伸的那段，
 *   从尖端一路扫到腿内侧的弯钩，一条线连到底；在腿外角和其余的线一样粗，往尖端收细；
 * - 进场：线描一遍，两只手臂随后从腿外角向外伸出；Key 通过：填满，和原图一模一样。
 * 只有描线那一秒用虚线技巧，描完就是一整条实线。
 */
function LineMark() {
  const id = useId().replace(/:/g, "");
  const ink = `url(#${id}g)`;
  return (
    <svg className="key-line" viewBox="-3 -3 189 155">
      <defs>
        <linearGradient id={`${id}g`} gradientUnits="userSpaceOnUse" x1="0" y1="20" x2="183" y2="130">
          <stop offset="0" className="kl-1" />
          <stop offset=".5" className="kl-2" />
          <stop offset="1" className="kl-3" />
        </linearGradient>
      </defs>
      <g className="kl-fill" fill={ink}>
        {SOLID.map((d) => <path key={d} d={d} />)}
      </g>
      <g className="kl-stroke" fill="none" stroke={ink} strokeLinejoin="round">
        {OUTLINES.map((d) => <path key={d} d={d} pathLength={1} />)}
      </g>
      <g fill={ink}>
        {ARMS.map((d, i) => <path key={d} className={i < ARMS.length / 2 ? "kl-arm kl-arm-l" : "kl-arm kl-arm-r"} d={d} />)}
      </g>
    </svg>
  );
}

/** 「Key 只发往…」前面的小锁：一眼看出这句是讲安全的。 */
function LockGlyph() {
  return (
    <svg viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.1" strokeLinecap="round" aria-hidden>
      <rect x="2.25" y="5.25" width="7.5" height="5.25" rx="1.25" />
      <path d="M4 5.25V3.75a2 2 0 0 1 4 0v1.5" />
    </svg>
  );
}
