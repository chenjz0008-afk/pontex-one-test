import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, onInstall, onCodexZh, onLinkUnknown, onSkill, onState, onUpdate, type AgentId, type Pending, type Snapshot, type StatusCode, type View } from "./api";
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
import { ApiKeyDialog } from "./ApiKey";
import { KeyHero } from "./Mark";
import { Fatal } from "./Fatal";
import { Brand, Button, ToastProvider, useToast } from "./ui";
import { CaptionButtons, isWindows } from "./Frame";

type Page = "home" | "toolbox" | "settings" | "connect";

const isMac = navigator.userAgent.includes("Mac");
const shell = isMac ? "app mac" : isWindows ? "app win" : "app";

export function App() {
  const [view, setView] = useState<View | null>(null);
  // 第一份状态到了：来得快（启动画面还没出来）就直接显示；启动画面已经出来了，至少让它停够 SPLASH_MIN，
  // 不会一闪而过。等的这一下又来了新的，到时显示最新的那份；之后的照常立即显示。
  const started = useRef(performance.now());
  const arrival = useRef<"waiting" | "holding" | "open">("waiting");
  const latest = useRef<View | null>(null);
  const receive = useCallback((found: View) => {
    latest.current = found;
    if (arrival.current === "open") return setView(found);
    if (arrival.current === "holding") return;
    const elapsed = performance.now() - started.current;
    // 窗口还藏着（开机自启、安静更新后重开）：没人在看启动画面，直接放内容。
    // 藏着的窗口里计时器可能被系统停住，不然打开窗口时会白看一下启动画面。
    const hold = document.visibilityState === "hidden" || elapsed < SPLASH_AFTER ? 0 : SPLASH_AFTER + SPLASH_MIN - elapsed;
    if (hold <= 0) {
      arrival.current = "open";
      return setView(found);
    }
    arrival.current = "holding";
    setTimeout(() => {
      arrival.current = "open";
      setView(latest.current);
    }, hold);
  }, []);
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
      onState((found) => alive && receive(found)),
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
    void api.snapshot().then((found) => alive && receive(found));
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
  // 状态到之前（启动画面）用上次记下的语言，和外观一样第一帧就对。
  const language = snapshot ? snapshot.prefs.language : rememberedLanguage();
  const t = useMemo(() => pickLanguage(language), [language]);
  useEffect(() => {
    if (snapshot) rememberLanguage(snapshot.prefs.language);
  }, [snapshot]);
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
      {/* 内容第一次到：从启动画面淡入（class 只加一次，动画只放一次）。 */}
      <main className={view ? "arrived" : undefined}>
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
      <CodexZhNotice t={t} />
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
      {request?.kind === "api-key" && snapshot && (
        <ApiKeyRequest key={`api-key:${request.project}`} id={request.project} t={t} onClose={close} />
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

/** 「上线还差一把 Key」窗口。没填就关掉时说一声怎么接着来。 */
function ApiKeyRequest({ t, ...rest }: { t: T; id: string; onClose: () => void }) {
  const toast = useToast();
  return <ApiKeyDialog t={t} {...rest} onLater={({ name, replacing }) => toast({ info: true, text: t.apiLaterToast(name, replacing), sub: t.apiLaterSub(replacing) })} />;
}

/** 更新后第一次打开：提示一句「已更新到 …」。 */
function UpdatedToast({ snapshot, t }: { snapshot: Snapshot; t: T }) {
  const toast = useToast();
  const { version, prefs } = snapshot;
  // 每个版本只处理一次：记下版本号会让 prefs 变，这段不能因此重来（也不能因此撤掉下面等窗口打开的监听）。
  const handled = useRef<string | null>(null);
  const text = useRef(t.updated);
  text.current = t.updated;
  useEffect(() => {
    if (!version || prefs.last_version === version || handled.current === version) return;
    handled.current = version;
    const before = prefs.last_version;
    void api.setPrefs({ ...prefs, last_version: version });
    if (!before) return;
    // 后台安静更新后是藏着重开的：现在弹，没人看见几秒就收了。等用户打开窗口时再说一声。
    const say = () => toast({ text: text.current(version) });
    if (document.visibilityState !== "hidden" && document.hasFocus()) return say();
    const once = () => {
      if (document.visibilityState === "hidden") return;
      document.removeEventListener("visibilitychange", once);
      window.removeEventListener("focus", once);
      say();
    };
    document.addEventListener("visibilitychange", once);
    window.addEventListener("focus", once);
  }, [version, prefs, toast]);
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
      // 上一次还在检查（第一次打开、还不知道）：查出来是「可以切了」不算刚发生的，看那一行就够了，不弹。
      const ready = agent.status.code === "ready" && was?.code !== "ready" && was?.code !== "checking";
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

/** 打开 Codex 后自检发现这一版用不了中文界面：说一次（同一版只说一次，由后台记着）。 */
function CodexZhNotice({ t }: { t: T }) {
  const toast = useToast();
  useEffect(() => {
    const off = onCodexZh(() => toast({ info: true, text: t.codexZhUnsupported, sub: t.codexZhUnsupportedSub }));
    return () => void off.then((stop) => stop());
  }, [t, toast]);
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

const LANGUAGE_KEY = "px-language";
/** 空 = 跟随系统。读不到就跟随系统。 */
function rememberedLanguage(): string | null {
  try {
    return localStorage.getItem(LANGUAGE_KEY) || null;
  } catch {
    return null;
  }
}
function rememberLanguage(language: string | null) {
  try {
    localStorage.setItem(LANGUAGE_KEY, language ?? "");
  } catch {
    // 记不下：下次启动画面跟随系统，不影响别的
  }
}

/** 启动画面多久之后才出现：比这快就什么都不显示，不闪一下。 */
const SPLASH_AFTER = 150;
/** 启动画面出来了就至少停这么久（再短就是一闪）。 */
const SPLASH_MIN = 500;
/** 等了这么久还没好：出一行「正在准备…」，背后的光开始缓缓呼吸，表示还在做事。 */
const SPLASH_WAITING = 1500;

/**
 * 软件刚打开、界面状态还没到的那一下：输入 Key 页那幅线条画（描一遍，背后的光），和「见面」时一样。
 * 只在真的要等时出现；内容一到就淡入替换。之后各页先显示上次的结果、后台核对，不再挡着整屏等。
 */
function Splash({ t }: { t: T }) {
  const [stage, setStage] = useState<"none" | "shown" | "waiting">("none");
  useEffect(() => {
    const shown = setTimeout(() => setStage("shown"), SPLASH_AFTER);
    const waiting = setTimeout(() => setStage("waiting"), SPLASH_WAITING);
    return () => {
      clearTimeout(shown);
      clearTimeout(waiting);
    };
  }, []);
  if (stage === "none") return null;
  return (
    <section className={`splash${stage === "waiting" ? " waiting" : ""}`} role="status">
      <KeyHero />
      <p className="splash-note" aria-hidden={stage !== "waiting"}>{t.starting}</p>
    </section>
  );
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
  if (!view) return <Splash t={t} />;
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
