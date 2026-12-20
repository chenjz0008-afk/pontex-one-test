import { useEffect, useRef, useState, type ReactNode } from "react";
import { api, type Folders, type KeyReport, type Outcome, type Prefs, type Snapshot } from "./api";
import { list, outcomeText, reason, type T } from "./i18n";
import { CONSOLE_FIXES } from "./Connect";
import { isWindows } from "./Launch";
import { UpdateDialog } from "./Update";
import { Button, Dialog, Notice, useToast } from "./ui";

export function Settings({ snapshot, t, onConnect }: { snapshot: Snapshot; t: T; onConnect: () => void }) {
  const [autostart, setAutostart] = useState<boolean | null>(null);
  const [confirming, setConfirming] = useState(false);
  // 结果用浮层提示：点的按钮多在页面下面，提示放在页顶会看不见，以为没反应。
  const toast = useToast();
  const failed = (cause: unknown) => toast({ bad: true, text: reason(t, String(cause)) });
  useEffect(() => {
    void api.autostart(null).then(setAutostart).catch(() => setAutostart(null));
  }, []);
  const [folders, setFolders] = useState<Folders | null>(null);
  useEffect(() => {
    void api.folders().then(setFolders).catch(() => setFolders(null));
  }, [snapshot.prefs.folders_dir]);
  // 存不进去要说：不然开关看着变了，其实没生效。
  const save = (change: Partial<Prefs>) => void api.setPrefs({ ...snapshot.prefs, ...change }).catch(failed);

  return (
    <section>
      <h1 className="sr-only">{t.settings}</h1>
      <Group title="PonteX">
        {snapshot.connected ? (
          <KeyRow snapshot={snapshot} t={t} />
        ) : (
          <Item label={t.notConnectedTitle}>
            <Button kind="primary" onClick={onConnect}>{t.connect}</Button>
          </Item>
        )}
      </Group>
      <Group title={t.appearanceSection}>
        <Item label={t.appearance}>
          <Appearance value={snapshot.prefs.theme} t={t} onChange={(theme) => save({ theme })} />
        </Item>
        <Item label={t.language} htmlFor="px-language">
          <select id="px-language" value={snapshot.prefs.language ?? ""} onChange={(e) => save({ language: e.target.value || null })}>
            <option value="">{t.languageAuto}</option>
            <option value="zh">简体中文</option>
            <option value="en">English</option>
          </select>
        </Item>
      </Group>
      <Group title={t.foldersSection}>
        <Item label={t.foldersDefault} hint={t.foldersDefaultHint(isWindows ? "OneDrive" : "iCloud")} path={folders?.default_dir}>
          <span className="key-side">
            <Button kind="quiet" onClick={() => void api.open("folders")}>{t.open}</Button>
            <Button
              onClick={() =>
                void api.pickFolder(folders?.default_dir ?? null).then((dir) => dir && save({ folders_dir: dir }))
              }
            >
              {t.change}
            </Button>
          </span>
        </Item>
        <Item label={t.openFolderToo} hint={t.openFolderTooHint(t.finder(isWindows))} htmlFor="px-open-folder">
          <input id="px-open-folder" type="checkbox" role="switch" checked={snapshot.prefs.open_folder} onChange={(e) => save({ open_folder: e.target.checked })} />
        </Item>
        {folders && folders.terminals.length > 1 && (
          <Item label={t.terminal} hint={t.terminalHint} htmlFor="px-terminal">
            <select
              id="px-terminal"
              value={snapshot.prefs.terminal && folders.terminals.includes(snapshot.prefs.terminal) ? snapshot.prefs.terminal : folders.terminals[0]}
              onChange={(e) => save({ terminal: e.target.value === folders.terminals[0] ? null : e.target.value })}
            >
              {folders.terminals.map((id) => <option key={id} value={id}>{t.terminals[id] ?? id}</option>)}
            </select>
          </Item>
        )}
      </Group>
      <Updates snapshot={snapshot} t={t} save={save} />
      <Group title={t.systemSection}>
        <Item label={t.autostart} htmlFor="px-autostart">
          <input
            id="px-autostart"
            type="checkbox"
            role="switch"
            checked={autostart ?? false}
            disabled={autostart === null}
            onChange={(e) =>
              void api
                .autostart(e.target.checked)
                .then(setAutostart)
                .catch(failed)
            }
          />
        </Item>
        <Item label={t.closeToTray} htmlFor="px-tray">
          <input id="px-tray" type="checkbox" role="switch" checked={snapshot.prefs.close_to_tray} onChange={(e) => save({ close_to_tray: e.target.checked })} />
        </Item>
      </Group>
      <Group title={t.helpSection}>
        <Item label={t.docs}><Button onClick={() => void api.open("docs")}>docs.ponte-x.com</Button></Item>
        <Item label={t.diagnose} hint={t.diagnoseHint}>
          <Diagnose t={t} onDone={(path) => toast({ text: t.diagnosed(path) })} onFailed={failed} />
        </Item>
        <Item label={t.openData}><Button onClick={() => void api.open("data")}>{t.openData}</Button></Item>
      </Group>
      {snapshot.connected && (
        <Group title={t.disconnectSection}>
          <Item label={t.disconnect} hint={t.disconnectHint}>
            <Button kind="danger" onClick={() => setConfirming(true)}>{t.disconnect}</Button>
          </Item>
        </Group>
      )}
      {confirming && <Disconnect snapshot={snapshot} t={t} onClose={() => setConfirming(false)} />}
    </section>
  );
}

const THEMES = [
  {
    value: null,
    key: "auto",
    icon: <path d="M2.5 3h11a1 1 0 0 1 1 1v7a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1zM5.5 14.5h5M8 12v2.5" />,
  },
  {
    value: "light",
    key: "light",
    icon: <><circle cx="8" cy="8" r="3" /><path d="M8 1.5v1.6M8 12.9v1.6M1.5 8h1.6M12.9 8h1.6M3.4 3.4l1.1 1.1M11.5 11.5l1.1 1.1M3.4 12.6l1.1-1.1M11.5 4.5l1.1-1.1" /></>,
  },
  {
    value: "dark",
    key: "dark",
    icon: <path d="M13.2 10.2A5.6 5.6 0 0 1 5.8 2.8a5.6 5.6 0 1 0 7.4 7.4z" />,
  },
] as const;

/** 外观三选一，点一下整个窗口渐变过去。 */
function Appearance({ value, t, onChange }: { value: Prefs["theme"]; t: T; onChange: (theme: Prefs["theme"]) => void }) {
  return (
    <div className="appear" role="radiogroup" aria-label={t.appearance}>
      {THEMES.map((theme) => {
        const on = (value ?? null) === theme.value;
        return (
          <button key={theme.key} type="button" role="radio" aria-checked={on} className={on ? "on" : undefined} onClick={() => !on && onChange(theme.value)}>
            <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.3" strokeLinecap="round" strokeLinejoin="round" aria-hidden>
              {theme.icon}
            </svg>
            {t.themes[theme.key]}
          </button>
        );
      })}
    </div>
  );
}

function Group({ title, id, children }: { title: string; id?: string; children: ReactNode }) {
  return (
    <fieldset id={id}>
      <legend>{title}</legend>
      {children}
    </fieldset>
  );
}

function Item({ label, hint, path, htmlFor, children }: { label: string; hint?: string; path?: string; htmlFor?: string; children: ReactNode }) {
  return (
    <div className="item">
      <div>
        {htmlFor ? <label htmlFor={htmlFor}>{label}</label> : <span>{label}</span>}
        {path && <small className="path">{path}</small>}
        {hint && <small>{hint}</small>}
      </div>
      {children}
    </div>
  );
}

/** Key：平时一行；点「更换」就地展开。粘贴后自动检查，有效才能保存；只更新正在用 PonteX 的 Agent。 */
function KeyRow({ snapshot, t }: { snapshot: Snapshot; t: T }) {
  const [editing, setEditing] = useState(false);
  const [key, setKey] = useState("");
  const [check, setCheck] = useState<{ state: "checking" | "ok" | "bad"; why?: string; console?: boolean } | null>(null);
  const [saving, setSaving] = useState(false);
  const toast = useToast();
  const seq = useRef(0);
  const using = snapshot.agents.filter((a) => a.current === "pontex").map((a) => a.label);

  useEffect(() => {
    const value = key.trim();
    if (!value) return setCheck(null);
    const mine = ++seq.current;
    setCheck({ state: "checking" });
    const timer = setTimeout(() => {
      void api
        .checkKey(value)
        .then((report: KeyReport) => {
          if (mine !== seq.current) return;
          setCheck(report.usable ? { state: "ok" } : { state: "bad", why: reason(t, report.reason ?? "INVALID_API_KEY"), console: CONSOLE_FIXES.includes(report.reason ?? "INVALID_API_KEY") });
        })
        .catch((cause) => mine === seq.current && setCheck({ state: "bad", why: reason(t, String(cause)) }));
    }, 450);
    return () => clearTimeout(timer);
  }, [key, t]);

  async function save() {
    if (check?.state !== "ok" || saving) return;
    setSaving(true);
    try {
      const { outcomes } = await api.connect(key.trim(), snapshot.agents.map((a) => ({ agent: a.id, apply: false })));
      const failed = outcomes.filter((o: Outcome) => o.error);
      if (failed.length) {
        toast({ bad: true, text: failed.map((o) => `${snapshot.agents.find((a) => a.id === o.agent)?.label}：${outcomeText(t, o)}`).join("\n") });
        return;
      }
      const changed = outcomes.filter((o) => o.result === "applied").length;
      setEditing(false);
      setKey("");
      toast({ text: t.keySaved(changed), sub: t.restartAll });
    } catch (cause) {
      setCheck({ state: "bad", why: reason(t, String(cause)) });
    } finally {
      setSaving(false);
    }
  }

  if (!editing)
    return (
      <Item label="API Key" path={`${snapshot.key_hint}…`}>
        <span className="key-side">
          <span className="kstat"><span className="dot ok" aria-hidden />{t.keyEnabled}</span>
          <Button onClick={() => setEditing(true)}>{t.keyChange}</Button>
        </span>
      </Item>
    );

  const line =
    check?.state === "checking" ? (
      <><span className="spinner" aria-hidden />{t.checking}</>
    ) : check?.state === "ok" ? (
      <><span className="kok">{t.keyValid}</span>{"　"}{t.keyWillApply(list(t, using))}</>
    ) : check?.state === "bad" ? (
      <>
        <span className="kbad">{check.why}</span>
        {check.console && <>{"　"}<button type="button" className="linkish" onClick={() => void api.open("console")}>{t.consoleAction} ↗</button></>}
      </>
    ) : (
      <>{t.keyPaste}{"　"}<button type="button" className="linkish" onClick={() => void api.open("key")}>{t.keyGet} ↗</button></>
    );
  return (
    <div className="item key-edit">
      <label htmlFor="px-key">{t.keyChangeTitle}</label>
      <input
        id="px-key"
        className={check?.state === "bad" ? "kin bad" : check?.state === "ok" ? "kin good" : "kin"}
        type="password"
        autoFocus
        autoComplete="off"
        spellCheck={false}
        placeholder="px-…"
        value={key}
        aria-invalid={check?.state === "bad"}
        onChange={(e) => setKey(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !e.nativeEvent.isComposing) {
            e.preventDefault();
            void save();
          }
          if (e.key === "Escape") {
            setEditing(false);
            setKey("");
          }
        }}
      />
      <p className="kline" role="status">{line}</p>
      <div className="kbtns">
        <Button kind="quiet" disabled={saving} onClick={() => { setEditing(false); setKey(""); }}>{t.cancel}</Button>
        <Button kind="primary" busy={saving} disabled={check?.state !== "ok"} onClick={() => void save()}>{t.save}</Button>
      </div>
    </div>
  );
}

/** 更新：现在的版本、检查更新 / 重启更新、自动更新开关。 */
function Updates({ snapshot, t, save }: { snapshot: Snapshot; t: T; save: (change: Partial<Prefs>) => void }) {
  const [checking, setChecking] = useState(false);
  const [open, setOpen] = useState(false);
  const toast = useToast();
  const update = snapshot.update;
  const ready = update.state === "ready" ? update : null;
  const hint = ready ? t.updateReady(ready.version) : update.state === "downloading" ? t.updateStatus.downloading : t.updateStatus[update.state] ?? "";
  return (
    <Group title={t.updateSection}>
      {update.required && <Notice tone="warn">{t.updateRequired(update.required)}</Notice>}
      <Item label={t.updateCurrent(snapshot.version)} hint={hint || undefined}>
        {ready ? (
          <span className="key-side">
            <button type="button" className="linkish" onClick={() => setOpen(true)}>{t.updateView}</button>
            <Button kind="primary" onClick={() => setOpen(true)}>{t.updateRestart}</Button>
          </span>
        ) : (
          <Button
            busy={checking || update.state === "checking" || update.state === "downloading"}
            disabled={update.state === "unsupported"}
            onClick={() => {
              setChecking(true);
              void api
                .updateCheck()
                .then((next) => next.state === "ready" && setOpen(true))
                .catch((cause) => toast({ bad: true, text: reason(t, String(cause)) }))
                .finally(() => setChecking(false));
            }}
          >
            {t.updateCheck}
          </Button>
        )}
      </Item>
      <Item label={t.autoUpdate} hint={t.autoUpdateHint} htmlFor="px-auto-update">
        <input id="px-auto-update" type="checkbox" role="switch" checked={snapshot.prefs.auto_update} onChange={(e) => save({ auto_update: e.target.checked })} />
      </Item>
      {open && ready && <UpdateDialog update={ready} t={t} onClose={() => setOpen(false)} />}
    </Group>
  );
}

/** 收集诊断信息：要几秒，按钮上转着，做完用浮层提示放在哪。 */
function Diagnose({ t, onDone, onFailed }: { t: T; onDone: (path: string) => void; onFailed: (cause: unknown) => void }) {
  const [busy, setBusy] = useState(false);
  return (
    <Button
      busy={busy}
      disabled={busy}
      onClick={() => {
        setBusy(true);
        void api.diagnose().then(onDone, onFailed).finally(() => setBusy(false));
      }}
    >
      {t.diagnose}
    </Button>
  );
}

function Disconnect({ snapshot, t, onClose }: { snapshot: Snapshot; t: T; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<Outcome[]>([]);
  // 整个没做成（不是某一个 Agent 的问题）：单独说，不挂在哪个 Agent 名下。
  const [error, setError] = useState<string | null>(null);
  async function go() {
    setBusy(true);
    setError(null);
    try {
      const outcomes = await api.disconnect(null);
      const bad = outcomes.filter((o) => o.error);
      setFailed(bad);
      if (!bad.length) onClose();
    } catch (cause) {
      setFailed([]);
      setError(reason(t, String(cause)));
    } finally {
      setBusy(false);
    }
  }
  return (
    <Dialog title={t.disconnect} onClose={onClose} locked={busy}>
      <p>{t.disconnectConfirm}</p>
      {error && <Notice tone="bad">{error}</Notice>}
      {failed.map((o) => (
        <Notice key={o.agent} tone="bad">{snapshot.agents.find((a) => a.id === o.agent)?.label}：{reason(t, o.error)}</Notice>
      ))}
      <div className="row end">
        <Button kind="quiet" disabled={busy} autoFocus onClick={onClose}>{t.cancel}</Button>
        <Button kind="danger" busy={busy} onClick={() => void go()}>{busy ? t.disconnecting : failed.length || error ? t.retry : t.disconnect}</Button>
      </div>
    </Dialog>
  );
}
