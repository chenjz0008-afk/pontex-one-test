// 「上线还差一把 Key」窗口：Agent 要把用户做的程序上线时打开，带用户新建一把 Key，存进那个项目。
// One 只帮这一步，不留清单：同一个系统可能几个人一起做，上线后在哪里跑、Key 停没停，One 都看不到。
import { useCallback, useEffect, useState, type ReactNode } from "react";
import { api, type ApiAsking, type ApiFilled } from "./api";
import { reason, type T } from "./i18n";
import { Button, Dialog } from "./ui";

type Step = "make" | "ask" | "saved";

/** 换一把时名称带上日期：控制台里两把放在一起，分得清哪把是旧的。 */
export function keyNameOf(t: T, asking: ApiAsking, today = new Date()): string {
  const name = t.apiKeyName(asking.name);
  return asking.replacing ? `${name} ${today.getMonth() + 1}-${today.getDate()}` : name;
}

/**
 * 两步都摆在一个窗口里：用户要去浏览器再回来，去之前就看得到全部，回来知道该点哪。
 * Key 由后台直接从剪贴板读，检查过才存，不经过界面，也不回给 Agent。
 */
export function ApiKeyDialog({ t, id, onClose, onLater }: { t: T; id: string; onClose: () => void; onLater?: (asking: ApiAsking) => void }) {
  const [asking, setAsking] = useState<ApiAsking | null>(null);
  const [step, setStep] = useState<Step>("make");
  const [went, setWent] = useState(false);
  const [asked, setAsked] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [filled, setFilled] = useState<ApiFilled | null>(null);
  useEffect(() => {
    let alive = true;
    api.apiAsking(id).then(
      (found) => alive && setAsking(found),
      (cause) => alive && setError(reason(t, String(cause))),
    );
    return () => {
      alive = false;
    };
    // 只在打开时读一次：语言在中途变了也不用重来。
  }, [id]);
  const keyName = asking ? keyNameOf(t, asking) : "";
  const pasting = !!asking && step !== "saved";
  const fill = useCallback(
    async (text: string | null = null) => {
      setBusy(true);
      setError(null);
      try {
        setFilled(await api.apiFill(id, keyName, text));
        setStep("saved");
      } catch (cause) {
        // Key 是管理员发来的：说法不一样，他手上没有控制台那一页。
        const code = String(cause);
        setError(step === "ask" && code === "KEY_NOT_COPIED" ? t.apiAskNone : step === "ask" && code === "KEY_CUT" ? t.apiAskCut : reason(t, code));
      } finally {
        setBusy(false);
      }
    },
    [id, keyName, step, t],
  );
  // 习惯按 ⌘V / Ctrl+V 的：和点「粘贴 Key」一样。
  useEffect(() => {
    if (!pasting || busy) return;
    const paste = (event: ClipboardEvent) => {
      event.preventDefault();
      void fill(event.clipboardData?.getData("text") ?? null);
    };
    document.addEventListener("paste", paste);
    return () => document.removeEventListener("paste", paste);
  }, [pasting, busy, fill]);

  if (!asking) {
    // 读本机的一份小文件，几十毫秒：先不出窗口，免得一闪而过。
    if (!error) return null;
    return (
      <Dialog title={t.apiMcp} onClose={onClose}>
        <p className="lines" role="alert"><Lines text={error} /></p>
        <div className="row end"><Button kind="plain" onClick={onClose}>{t.apiClose}</Button></div>
      </Dialog>
    );
  }
  const { name, replacing } = asking;
  const move = (to: Step) => {
    setError(null);
    setStep(to);
  };
  // 没填就关掉：告诉正在等的 Agent，也告诉用户怎么接着来。
  const leave = () => {
    onClose();
    if (!pasting) return;
    void api.apiLater(id).catch(() => undefined);
    onLater?.(asking);
  };
  const make = async () => {
    // 只有第一次复制名称：再去的时候可能已经复制好 Key 了，盖掉就找不回来（Key 只显示一次）。
    // 复制不了也照样去，名称在窗口里写着，可以自己输。
    if (!went) await navigator.clipboard.writeText(keyName).catch(() => undefined);
    setWent(true);
    setError(null);
    void api.open("console");
  };
  const copyAsk = async () => {
    await navigator.clipboard.writeText(t.apiAskText(keyName)).then(() => setAsked(true), () => undefined);
  };
  const paste = (ready: boolean) => (
    <>
      <Button kind={ready ? "primary" : undefined} busy={busy} onClick={() => void fill()}>{busy ? t.apiChecking : t.apiPaste}</Button>
      {error && <p className="api-bad" role="alert"><Lines text={error} /></p>}
    </>
  );
  const title = step === "ask" ? t.apiAskTitle : step === "saved" ? t.apiSavedTitle(name) : replacing ? t.apiChangeTitle(name) : t.apiLiveTitle(name);
  return (
    <Dialog title={title} onClose={leave} locked={busy}>
      {step === "make" && (
        <>
          <p className="muted">{replacing ? t.apiChangeLead : t.apiLiveLead}</p>
          <ol className="api-steps">
            <Stage n={1} on={!went && !error} title={t.apiMake}>
              <p>{t.apiMakeOpen}</p>
              <p>{t.apiMakeName} <span className="api-name">{keyName}</span></p>
              <p>{t.apiMakeCopy}</p>
              <Button kind={went || error ? undefined : "primary"} disabled={busy} onClick={() => void make()}>{went ? t.apiMakeAgain : t.apiMakeGo} ↗</Button>
            </Stage>
            <Stage n={2} on={went || !!error} title={t.apiPasteTitle}>
              <p>{t.apiPasteLead}</p>
              {paste(went || !!error)}
            </Stage>
          </ol>
        </>
      )}
      {step === "ask" && (
        <ol className="api-steps">
          <Stage n={1} on={!asked && !error} title={t.apiAskWho}>
            <p className="api-quote">{t.apiAskText(keyName)}</p>
            <Button kind={asked || error ? undefined : "primary"} disabled={busy} onClick={() => void copyAsk()}>{asked ? t.copied : t.apiAskCopy}</Button>
          </Stage>
          <Stage n={2} on={asked || !!error} title={t.apiGotTitle}>
            <p>{t.apiGotLead(replacing)}</p>
            {paste(asked || !!error)}
          </Stage>
        </ol>
      )}
      {step === "saved" && filled && (
        <>
          <Saved text={t.apiSaved(filled.sure)} />
          {filled.note && <p className="lines"><Lines text={filled.note === "IP_NOT_ALLOWED" ? t.apiSavedIp : reason(t, filled.note)} /></p>}
          <p>{filled.heard ? t.apiSavedHeard : t.apiSavedTell(replacing)}</p>
        </>
      )}
      <div className="row end">
        {step === "make" && (
          <>
            <button type="button" className="link api-aside" disabled={busy} onClick={() => move("ask")}>{t.apiNoCreate}</button>
            <Button kind="quiet" disabled={busy} onClick={leave}>{t.apiLater}</Button>
          </>
        )}
        {step === "ask" && (
          <>
            <Button kind="quiet" disabled={busy} onClick={() => move("make")}>{t.apiBack}</Button>
            <Button kind="plain" disabled={busy} onClick={leave}>{t.apiAskClose}</Button>
          </>
        )}
        {step === "saved" && <Button kind="primary" onClick={onClose}>{t.done}</Button>}
      </div>
    </Dialog>
  );
}

/** 窗口里的一步。`on` 是现在该做的。 */
function Stage({ n, on, title, children }: { n: number; on: boolean; title: string; children: ReactNode }) {
  return (
    <li className={on ? "on" : undefined} aria-current={on ? "step" : undefined}>
      <span className="num" aria-hidden>{n}</span>
      <div><strong>{title}</strong>{children}</div>
    </li>
  );
}

/** 按意思分行写死：一行一件事，不靠自动折行（会把词拆开）。 */
function Lines({ text }: { text: string }) {
  return <>{text.split("\n").map((line) => <span key={line}>{line}</span>)}</>;
}

/** 做成了的那一句，前面带勾。 */
function Saved({ text }: { text: string }) {
  return (
    <p className="api-saved" role="status">
      <span className="tick" aria-hidden><svg width="12" height="12" viewBox="0 0 12 12"><path d="M2.5 6.2l2.3 2.3 4.7-5" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" /></svg></span>
      {text}
    </p>
  );
}
