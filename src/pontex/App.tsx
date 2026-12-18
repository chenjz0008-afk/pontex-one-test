import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, onInstall, onLinkUnknown, onSkill, onState, onUpdate, type AgentId, type Pending, type Snapshot, type StatusCode, type View } from "./api";
import { pickLanguage, reason, type T } from "./i18n";
import { COMMAND } from "./Install";
import { applyTheme } from "./theme";
import { Connect } from "./Connect";
import { Home } from "./Home";
import { Settings } from "./Settings";
import { Toolbox, type Reveal } from "./Toolbox";
import { UpdateDialog } from "./Update";
import { SkillDialog } from "./Skill";
import { CollectionDialog } from "./Collection";
import { Fatal } from "./Fatal";
import { Brand, Button, ToastProvider, useToast } from "./ui";
import { CaptionButtons, isWindows } from "./Frame";

type Page = "home" | "toolbox" | "settings" | "connect";

const isMac = navigator.userAgent.includes("Mac");
const shell = isMac ? "app mac" : isWindows ? "app win" : "app";

export function App() {
  const [view, setView] = useState<View | null>(null);
  const [page, setPage] = useState<Page>("home");
  // 网页来的安装请求一次只开一个窗口；关掉后自动取下一个（排队在后台）。
  const [request, setRequest] = useState<Pending | null>(null);
  const showing = useRef(false);
  showing.current = request !== null;
  const current = useRef<Pending | null>(null);
  current.current = request;
  const next = useCallback(() => {
    if (!showing.current) void api.pendingNext().then((found) => found && !showing.current && setRequest(found));
  }, []);
  const [toolboxTab, setToolboxTab] = useState<"skills" | "mcp">("skills");
  // 装好后「在 AI 工具箱里查看」：工具箱拿到最新列表后滚到它、闪一下。
  const [reveal, setReveal] = useState<Reveal | null>(null);
  const clearReveal = useCallback(() => setReveal(null), []);
  const [showUpdate, setShowUpdate] = useState(false);

  useEffect(() => {
    let alive = true;
    const subscriptions = [
      onState((found) => alive && setView(found)),
      onSkill(() => {
        if (!alive) return;
        // 正开着同一套的窗口：只换片型（一套装一次全都能做），不再排一个窗口。
        const open = current.current;
        if (open?.kind === "collection")
          void api.pendingTake(open.slug).then((found) => found?.kind === "collection" && setRequest((now) => (now?.kind === "collection" && now.slug === found.slug ? { ...now, genre: found.genre ?? now.genre } : now)));
        next();
      }),
      // 新版本下好了：后台已经把主窗口叫出来，这里弹「有新版本」窗口。
      onUpdate(() => alive && setShowUpdate(true)),
    ];
    void api.snapshot().then((found) => alive && setView(found));
    next();
    const focus = () => void api.refresh().catch(() => undefined);
    window.addEventListener("focus", focus);
    return () => {
      alive = false;
      window.removeEventListener("focus", focus);
      subscriptions.forEach((s) => void s.then((off) => off()));
    };
  }, [next]);
  // 不认识的链接 →「检查更新」：去设置页，顺手查一次，有新版直接弹出更新窗口。
  const checkUpdate = useCallback(() => {
    setPage("settings");
    void api.updateCheck().then((found) => found.state === "ready" && setShowUpdate(true)).catch(() => undefined);
  }, []);
  // 关掉一个窗口：排着的下一个接着出来。
  const close = useCallback(() => {
    showing.current = false;
    setRequest(null);
    next();
  }, [next]);

  const snapshot = view?.kind === "ready" ? view.snapshot : null;
  const t = useMemo(() => pickLanguage(snapshot?.prefs.language), [snapshot?.prefs.language]);
  useEffect(() => {
    document.documentElement.lang = t.lang === "zh" ? "zh-CN" : "en";
  }, [t]);
  const theme = snapshot?.prefs.theme;
  useEffect(() => {
    if (theme !== undefined) applyTheme(theme);
  }, [theme]);
  // 接入一成功广播就到了，但结果页还要给用户看：点了「完成」或去了设置才算走完。
  const connected = snapshot?.connected;
  const [onboarding, setOnboarding] = useState(false);
  useEffect(() => {
    if (connected === false) setOnboarding(true);
  }, [connected]);
  const go = useCallback(
    (next: Page) => {
      if (connected) setOnboarding(false);
      setPage(next);
    },
    [connected],
  );
  // 还没连上 PonteX：只有连接页和设置。一连上就显示 Agent / AI 工具箱：接入结果页照常看，
  // 但不挡着别的页面（以前要点一下「设置」它们才出来）。
  const tabs = Boolean(snapshot?.connected) && page !== "connect";
  const here = (p: Page) => !onboarding && page === p;

  return (
    <ToastProvider t={t}>
    <div className={shell}>
      <header data-tauri-drag-region>
        <Brand t={t} />
        {tabs && (
          <nav className="tabs" aria-label="PonteX One">
            <button type="button" className={here("home") ? "on" : undefined} aria-current={here("home") ? "page" : undefined} onClick={() => go("home")}>{t.tabAgents}</button>
            <button type="button" className={here("toolbox") ? "on" : undefined} aria-current={here("toolbox") ? "page" : undefined} onClick={() => go("toolbox")}>{t.tabToolbox}</button>
          </nav>
        )}
        <div className="header-end">
          {snapshot && page !== "connect" && (
            <button type="button" className={`btn quiet${page === "settings" ? " on" : ""}${snapshot.update.state === "ready" ? " has-dot" : ""}`} aria-current={page === "settings" ? "page" : undefined} onClick={() => go(page === "settings" && !tabs ? "home" : "settings")}>
              {t.settings}
            </button>
          )}
          {page === "connect" && <Button kind="quiet" onClick={() => go("home")}>{t.back}</Button>}
        </div>
        {isWindows && <CaptionButtons t={t} />}
      </header>
      <main>
        <Body
          view={view}
          snapshot={snapshot}
          t={t}
          page={page}
          setPage={go}
          onboarding={onboarding}
          toolboxTab={toolboxTab}
          onToolboxTab={setToolboxTab}
          onCollection={(slug, focus) => setRequest({ kind: "collection", slug, focus })}
          onSkill={(slug) => setRequest({ kind: "skill", slug })}
          reveal={reveal}
          onRevealed={clearReveal}
        />
      </main>
      {snapshot && <UpdatedToast snapshot={snapshot} t={t} />}
      {snapshot && <Announcements snapshot={snapshot} t={t} />}
      <UnknownLinks t={t} onCheck={checkUpdate} />
      {showUpdate && snapshot?.update.state === "ready" && (
        <UpdateDialog update={snapshot.update} t={t} onClose={() => setShowUpdate(false)} />
      )}
      {request?.kind === "skill" && snapshot && (
        <SkillDialog
          key={`skill:${request.slug}`}
          slug={request.slug}
          t={t}
          onClose={close}
          onManage={() => {
            close();
            setReveal({ kind: "skill", slug: request.slug });
            setToolboxTab("skills");
            go("toolbox");
          }}
          onCollection={(slug) => setRequest({ kind: "collection", slug })}
        />
      )}
      {request?.kind === "collection" && snapshot && (
        <CollectionDialog
          key={`collection:${request.slug}:${request.focus?.join() ?? ""}`}
          slug={request.slug}
          focus={request.focus}
          genre={request.genre}
          t={t}
          onClose={close}
          onManage={() => {
            close();
            setReveal({ kind: "collection", slug: request.slug });
            setToolboxTab("skills");
            go("toolbox");
          }}
        />
      )}
    </div>
    </ToastProvider>
  );
}

/** 更新后第一次打开：提示一句「已更新到 …」。 */
function UpdatedToast({ snapshot, t }: { snapshot: Snapshot; t: T }) {
  const toast = useToast();
  const { version, prefs } = snapshot;
  useEffect(() => {
    if (!version || prefs.last_version === version) return;
    if (prefs.last_version) toast({ text: t.updated(version) });
    void api.setPrefs({ ...prefs, last_version: version });
  }, [version, prefs, t, toast]);
  return null;
}

/**
 * 装好了、可以切到 PonteX 了：在右上角说一次，带「切到 PonteX」。准备好了只提示，不替用户切。
 * 只说这次打开之后发生的事；打开时就已经是这样的，看那一行的状态就够了。
 */
function Announcements({ snapshot, t }: { snapshot: Snapshot; t: T }) {
  const toast = useToast();
  const before = useRef<Map<AgentId, { code: StatusCode; installed: boolean }> | null>(null);
  // 刚装好、还没说的：装的是不是桌面版、装上的版本。
  const fresh = useRef(new Map<AgentId, { desktop: boolean; version: string | null }>());
  useEffect(() => {
    const off = onInstall((p) => p.phase === "done" && fresh.current.set(p.agent, { desktop: p.desktop, version: p.version }));
    return () => void off.then((stop) => stop());
  }, []);
  useEffect(() => {
    const previous = before.current;
    before.current = new Map(snapshot.agents.map((a) => [a.id, { code: a.status.code, installed: a.install.state === "installed" }]));
    if (!previous) return;
    for (const agent of snapshot.agents) {
      const was = previous.get(agent.id);
      const done = fresh.current.get(agent.id);
      const installed = Boolean(done) && agent.install.state === "installed";
      const ready = agent.status.code === "ready" && was?.code !== "ready";
      if (!installed && !ready) continue;
      fresh.current.delete(agent.id);
      const name = done?.desktop ? t.appInstalled : agent.label;
      const switchNow = {
        label: t.switchToPontex,
        run: () =>
          api.switch(agent.id, "pontex").then(
            (outcome) =>
              outcome.error
                ? toast({ bad: true, text: reason(t, outcome.error) })
                : toast({ text: t.switchedTo(agent.label, "pontex"), sub: t.restartOne(agent.label) }),
            (cause) => toast({ bad: true, text: reason(t, String(cause)) }),
          ),
      };
      if (ready) {
        toast({ text: installed ? t.readyInstalled(name) : t.readyTitle(agent.label), sub: t.restartOne(agent.label), actions: [switchNow] });
      } else if (was?.installed && done?.version && !done.desktop) {
        toast({ text: t.agentUpdated(agent.label, done.version) });
      } else {
        const command = COMMAND[agent.id];
        toast({ text: done?.desktop ? t.appInstalled : t.installedTitle(agent.label), sub: !done?.desktop && command ? t.installedSub(command) : undefined });
      }
    }
  }, [snapshot, t, toast]);
  return null;
}

/** 网页比这个版本新、发来了不认识的链接：说一声该更新了。链接内容不显示。 */
function UnknownLinks({ t, onCheck }: { t: T; onCheck: () => void }) {
  const toast = useToast();
  useEffect(() => {
    const off = onLinkUnknown(() => toast({ bad: true, text: t.linkUnknown, actions: [{ label: t.checkUpdate, run: onCheck }] }));
    return () => void off.then((stop) => stop());
  }, [t, toast, onCheck]);
  return null;
}

function Body(props: {
  view: View | null;
  snapshot: Snapshot | null;
  t: T;
  page: Page;
  setPage: (page: Page) => void;
  onboarding: boolean;
  toolboxTab: "skills" | "mcp";
  onToolboxTab: (tab: "skills" | "mcp") => void;
  onCollection: (slug: string, focus: string[]) => void;
  onSkill: (slug: string) => void;
  reveal: Reveal | null;
  onRevealed: () => void;
}) {
  const { view, snapshot, t, page, setPage, onboarding } = props;
  if (!view) return <p className="center muted">{t.checking}</p>;
  if (view.kind === "failed") return <Fatal error={view.error} t={t} />;
  if (!snapshot) return null;
  if (page === "settings") return <Settings snapshot={snapshot} t={t} onConnect={() => setPage("connect")} />;
  if (page === "connect" || onboarding || !snapshot.connected)
    return <Connect snapshot={snapshot} t={t} onDone={() => setPage("home")} />;
  if (page === "toolbox")
    return (
      <Toolbox
        snapshot={snapshot}
        t={t}
        tab={props.toolboxTab}
        onTab={props.onToolboxTab}
        onCollection={props.onCollection}
        onSkill={props.onSkill}
        reveal={props.reveal}
        onRevealed={props.onRevealed}
      />
    );
  return <Home snapshot={snapshot} t={t} />;
}
