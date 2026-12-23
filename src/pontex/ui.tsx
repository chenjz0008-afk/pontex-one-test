import { createContext, useCallback, useContext, useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import markSvg from "@/assets/brand/pontex-mark.svg?raw";
import wordmarkSvg from "@/assets/brand/pontex-wordmark.svg?raw";
import oneSvg from "@/assets/brand/pontex-one.svg?raw";
import claude from "@/icons/extracted/claude.svg";
import codex from "@/icons/extracted/openai.svg";
import gemini from "@/icons/extracted/gemini.svg";
import grok from "@/icons/extracted/grok.svg";
import workbuddy from "@/assets/brand/workbuddy-icon.svg";
import type { AgentId } from "./api";
import { reason, type T } from "./i18n";

/** Codex、Grok 是单色图形（暗色下反白）；WorkBuddy 是自带底色的应用图标，两种主题都不动。 */
const ICONS: Record<AgentId, { src: string; kind?: "mono" | "app" }> = {
  "claude-code": { src: claude },
  codex: { src: codex, kind: "mono" },
  "gemini-cli": { src: gemini },
  "grok-build": { src: grok, kind: "mono" },
  workbuddy: { src: workbuddy, kind: "app" },
};

export function AgentIcon({ id }: { id: AgentId }) {
  const icon = ICONS[id];
  return (
    <span className={icon.kind ? `agent-icon ${icon.kind}` : "agent-icon"} aria-hidden>
      <img src={icon.src} alt="" />
    </span>
  );
}

/** 小号的 Agent 图标（开关、菜单里用）。 */
export function AgentGlyph({ id }: { id: AgentId }) {
  const icon = ICONS[id];
  return <img src={icon.src} alt="" className={icon.kind} draggable={false} />;
}

/** brand 里的真图形：颜色换成变量，暗色下跟着换；字标的黑色跟着正文色。 */
function inline(svg: string, className: string, fills: Record<string, string>) {
  let out = svg.replace(/<svg width="\d+(\.\d+)?" height="\d+(\.\d+)?"/, `<svg class="${className}" aria-hidden="true" focusable="false"`);
  for (const [from, to] of Object.entries(fills)) out = out.split(`fill="${from}"`).join(`fill="${to}"`);
  return out;
}
/** 品牌图形：上半（屋顶）一种紫、下半（两条腿和横着的两道檐）一种紫，跟着主题变。
 * 檐和腿是叠在一起的两块：颜色必须完全相同，否则叠的地方会露出一个色块。 */
export const MARK = inline(markSvg, "mark", { "#5D2AA6": "var(--mk1)", "#3C1867": "var(--mk2)", "#391765": "var(--mk2)" });
const WORDMARK = inline(wordmarkSvg, "wm", { black: "currentColor" });
const ONE = inline(oneSvg, "one", { "#7459D9": "var(--one)" });
/** 内置 MCP 的图标位：白色图形放在紫色方块上（和标题栏的「紫色图形 + 白底」反过来，一眼分得开）。 */
export const MARK_TILE = inline(markSvg, "mark", { "#5D2AA6": "#fff", "#3C1867": "rgba(255,255,255,.78)", "#391765": "rgba(255,255,255,.78)" });

export function Brand(_: { t: T }) {
  return (
    <span className="brand" data-tauri-drag-region aria-label="PonteX One" role="img">
      <span data-tauri-drag-region dangerouslySetInnerHTML={{ __html: MARK }} style={{ display: "contents" }} />
      <span className="words" data-tauri-drag-region>
        <span dangerouslySetInnerHTML={{ __html: WORDMARK }} style={{ display: "contents" }} />
        <span dangerouslySetInnerHTML={{ __html: ONE }} style={{ display: "contents" }} />
      </span>
    </span>
  );
}

// ---------- 提示 ----------

export interface ToastAction {
  label: string;
  run: () => void | Promise<unknown>;
  /** 次要的那个（稍后、移除）：灰字。 */
  quiet?: boolean;
}

export interface ToastMessage {
  text: string;
  /** 第二行小字。 */
  sub?: string;
  bad?: boolean;
  undo?: () => void | Promise<unknown>;
  actions?: ToastAction[];
  /** 只是告知、要读完的两行话：换成「i」图标，点掉才收。 */
  info?: boolean;
}

const ToastContext = createContext<(message: ToastMessage) => void>(() => undefined);
export const useToast = () => useContext(ToastContext);

/** 同时最多几条：新的在上，再多就把最旧的挤掉。 */
const STACK = 3;

/** 右上角、顶栏下面，正对着窗口的关闭按钮。出错的留到点掉；成功的几秒后自己收起，鼠标停在上面不计时。 */
export function ToastProvider({ t, children }: { t: T; children: ReactNode }) {
  const [items, setItems] = useState<(ToastMessage & { id: number; leaving?: boolean })[]>([]);
  const seq = useRef(0);
  const close = useCallback((id: number) => {
    setItems((now) => now.map((item) => (item.id === id ? { ...item, leaving: true } : item)));
    setTimeout(() => setItems((now) => now.filter((item) => item.id !== id)), 160);
  }, []);
  const show = useCallback((message: ToastMessage) => {
    const id = ++seq.current;
    setItems((now) => [{ ...message, id }, ...now].slice(0, STACK));
  }, []);
  return (
    <ToastContext.Provider value={show}>
      {children}
      <div className="toasts">
        {items.map((item) => (
          <Toast key={item.id} item={item} t={t} onClose={() => close(item.id)} onFailed={(cause) => show({ bad: true, text: reason(t, String(cause)) })} />
        ))}
      </div>
    </ToastContext.Provider>
  );
}

function Toast({ item, t, onClose, onFailed }: { item: ToastMessage & { leaving?: boolean }; t: T; onClose: () => void; onFailed: (cause: unknown) => void }) {
  const actions = [...(item.actions ?? []), ...(item.undo ? [{ label: t.undo, run: item.undo }] : [])];
  // 带按钮的多留一会儿，够人看清再点。
  const life = item.bad || item.info ? 0 : actions.length ? 9000 : 4000;
  const left = useRef(life);
  const since = useRef(0);
  const timer = useRef<ReturnType<typeof setTimeout>>();
  // 鼠标停着、键盘停着，两样都可能同时有：只在真的在计时时扣掉已经过去的时间，不重复扣。
  const ticking = useRef(false);
  const run = useCallback(() => {
    if (!life || ticking.current) return;
    ticking.current = true;
    since.current = Date.now();
    timer.current = setTimeout(onClose, left.current);
  }, [life, onClose]);
  const pause = () => {
    if (!ticking.current) return;
    ticking.current = false;
    clearTimeout(timer.current);
    left.current = Math.max(1500, left.current - (Date.now() - since.current));
  };
  useEffect(() => {
    run();
    return () => {
      clearTimeout(timer.current);
      ticking.current = false;
    };
    // 只在出现时开始计时：onClose 每次渲染都是新的，不能因为它重新计时。
  }, []);
  return (
    <div
      className={item.leaving ? "tst out" : "tst"}
      role={item.bad ? "alert" : "status"}
      onMouseEnter={pause}
      onMouseLeave={run}
      // 用键盘移到「撤销」上也不计时，免得刚到就收起。
      onFocus={pause}
      onBlur={(event) => !event.currentTarget.contains(event.relatedTarget) && run()}
    >
      <span className={item.bad ? "ic bad" : item.info ? "ic info" : "ic ok"} aria-hidden>
        {item.info ? (
          <svg width="12" height="12" viewBox="0 0 12 12"><circle cx="6" cy="3.1" r=".95" fill="currentColor" /><path d="M6 5.4v3.8" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" /></svg>
        ) : item.bad ? (
          <svg width="12" height="12" viewBox="0 0 12 12"><path d="M6 3v3.6" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" /><circle cx="6" cy="9" r=".95" fill="currentColor" /></svg>
        ) : (
          <svg width="12" height="12" viewBox="0 0 12 12"><path d="M2.5 6.2l2.3 2.3 4.7-5" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" /></svg>
        )}
      </span>
      <span className="tx">
        <strong>{item.text}</strong>
        {item.sub && <small>{item.sub}</small>}
        {actions.length > 0 && (
          <span className="acts">
            {actions.map((action) => (
              <button
                key={action.label}
                type="button"
                className={action.quiet ? "quiet" : undefined}
                onClick={() => {
                  onClose();
                  // 撤销、重试这类没做成：要说，不然以为已经撤回了。
                  void Promise.resolve()
                    .then(action.run)
                    .catch(onFailed);
                }}
              >
                {action.label}
              </button>
            ))}
          </span>
        )}
      </span>
      <button type="button" className="x" aria-label={t.dismiss} onClick={onClose}>
        <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden><path d="M1 1l8 8M9 1L1 9" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" /></svg>
      </button>
    </div>
  );
}

/**
 * 一句话说不完的「为什么」：小圆圈 i。鼠标停上去、键盘移上去就显示，点一下钉住；Esc 或点别处收起。
 * 只放说明，不放操作。`text` 里的换行分段。
 */
export function InfoTip({ label, text }: { label: string; text: string }) {
  const [pinned, setPinned] = useState(false);
  const [hover, setHover] = useState(false);
  const [keyboard, setKeyboard] = useState(false);
  const box = useRef<HTMLSpanElement>(null);
  const id = useId();
  const shown = pinned || hover || keyboard;
  useEffect(() => {
    if (!pinned) return;
    const away = (event: PointerEvent) => !box.current?.contains(event.target as Node) && setPinned(false);
    document.addEventListener("pointerdown", away);
    return () => document.removeEventListener("pointerdown", away);
  }, [pinned]);
  return (
    <span className="info-tip" ref={box} onMouseEnter={() => setHover(true)} onMouseLeave={() => setHover(false)}>
      <button
        type="button"
        aria-label={label}
        aria-expanded={shown}
        aria-describedby={shown ? id : undefined}
        onClick={() => setPinned(!pinned)}
        // 只有键盘移上来才算：鼠标点一下也会得到焦点，不然再点一下收不起来。
        onFocus={(event) => event.currentTarget.matches(":focus-visible") && setKeyboard(true)}
        onBlur={() => setKeyboard(false)}
        onKeyDown={(event) => {
          if (event.key !== "Escape" || !shown) return;
          event.stopPropagation();
          setPinned(false);
          setHover(false);
          setKeyboard(false);
        }}
      >
        <svg width="14" height="14" viewBox="0 0 14 14" aria-hidden>
          <circle cx="7" cy="7" r="6.1" fill="none" stroke="currentColor" strokeWidth="1.2" />
          <circle cx="7" cy="4.35" r=".85" fill="currentColor" />
          <path d="M7 6.4v3.9" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" />
        </svg>
      </button>
      {shown && (
        <span className="info-pop" role="tooltip" id={id}>
          {text.split("\n").map((part) => <span key={part}>{part}</span>)}
        </span>
      )}
    </span>
  );
}

export function Button(props: {
  kind?: "primary" | "tonal" | "plain" | "quiet" | "danger";
  disabled?: boolean;
  busy?: boolean;
  autoFocus?: boolean;
  type?: "button" | "submit";
  onClick?: () => void;
  children: ReactNode;
}) {
  // 忙碌时宽度不变：按钮里仍放着原来的字（看不见、只占位），转圈压在正中；忙碌时的说法（「正在接入…」）给读屏软件。
  // 不然「接入」变成「正在接入…」，按钮变宽，旁边的按钮被挤动。
  const idle = useRef<ReactNode>(props.children);
  if (!props.busy) idle.current = props.children;
  return (
    <button
      type={props.type ?? "button"}
      className={`btn ${props.kind ?? "plain"}`}
      disabled={props.disabled || props.busy}
      aria-busy={props.busy || undefined}
      autoFocus={props.autoFocus}
      onClick={props.onClick}
    >
      {props.busy ? (
        <>
          <span className="btn-label" aria-hidden>{idle.current}</span>
          <span className="spinner" aria-hidden />
          <span className="sr-only">{props.children}</span>
        </>
      ) : (
        props.children
      )}
    </button>
  );
}

export function Notice({ tone = "info", children, action }: { tone?: "info" | "warn" | "bad"; children: ReactNode; action?: ReactNode }) {
  return (
    <div className={`notice ${tone}`} role={tone === "bad" ? "alert" : "status"}>
      <span>{children}</span>
      {action}
    </div>
  );
}

/** 一行可以复制的内容。 */
/** primary：这一块里最主要的事就是复制它（「试试这样说」）。 */
export function Copyable({ text, t, onCopy, primary }: { text: string; t: T; onCopy?: () => void; primary?: boolean }) {
  const [done, setDone] = useState(false);
  const code = useRef<HTMLElement>(null);
  useEffect(() => {
    if (!done) return;
    const timer = setTimeout(() => setDone(false), 2000);
    return () => clearTimeout(timer);
  }, [done]);
  async function copy() {
    onCopy?.();
    try {
      await navigator.clipboard.writeText(text);
    } catch {
      // 剪贴板接口不可用：选中那一行，走系统的复制。
      const selection = window.getSelection();
      selection?.selectAllChildren(code.current!);
      if (!document.execCommand("copy")) return;
      selection?.removeAllRanges();
    }
    setDone(true);
  }
  return (
    <div className="copyable">
      <code ref={code}>{text}</code>
      <Button kind={primary ? "primary" : undefined} onClick={() => void copy()}>{done ? t.copied : t.copy}</Button>
    </div>
  );
}

/** 用原生 dialog：焦点留在框内，Esc 关闭。 */
export function Dialog({ title, onClose, locked, children }: { title: string; onClose: () => void; locked?: boolean; children: ReactNode }) {
  const ref = useRef<HTMLDialogElement>(null);
  // 先打开、再放内容：关着的对话框里 autoFocus 不起作用（元素看不见），showModal 又会把焦点给第一个按钮
  // （多半是「取消」，看起来像在推荐取消）。这样焦点落在指定了 autoFocus 的地方；没指定就停在对话框本身。
  // 在绘制前完成，不会闪。
  const [open, setOpen] = useState(false);
  useLayoutEffect(() => {
    const dialog = ref.current;
    if (dialog && !dialog.open) {
      dialog.showModal();
      dialog.focus();
    }
    setOpen(true);
  }, []);
  return (
    <dialog
      ref={ref}
      tabIndex={-1}
      aria-label={title}
      onCancel={(event) => {
        event.preventDefault();
        if (!locked) onClose();
      }}
    >
      <h2>{title}</h2>
      {open && children}
    </dialog>
  );
}

/** 一个按钮把整段话复制走（给管理员的说明不用摊开在界面上）。 */
export function CopyButton({ text, label, done }: { text: string; label: string; done: string }) {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 2000);
    return () => clearTimeout(timer);
  }, [copied]);
  return (
    <Button kind="plain" onClick={() => void navigator.clipboard.writeText(text).then(() => setCopied(true), () => undefined)}>
      {copied ? done : label}
    </Button>
  );
}
