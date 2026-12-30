// 和 Rust 的全部接口。界面不保存业务状态：命令改，`px://state` 来了就重画。
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type AgentId =
  | "claude-code"
  | "codex"
  | "gemini-cli"
  | "grok-build"
  | "workbuddy";
export type Target = "pontex" | "native" | "previous";

export type Install =
  | { state: "checking" }
  | { state: "missing" }
  | { state: "broken"; path: string }
  | { state: "installed"; version: string | null };

export type StatusCode =
  | "checking"
  | "not-installed"
  | "waiting"
  | "broken"
  | "unreadable"
  | "failed"
  | "no-model"
  | "ready"
  | "overridden"
  | "drifted"
  | "other-key"
  | "other"
  | "verified"
  | "written"
  | "verify-failed"
  | "native"
  | "added"
  | "not-added";

export interface Status {
  code: StatusCode;
  detail: string | null;
  action: "install" | "verify" | "apply" | "open-app" | "show-detail" | null;
}

export interface Route {
  kind: string;
  name?: string;
  via?: string;
  model?: string | null;
  key_hint?: string | null;
  models?: number;
  file?: string;
}

export interface Override {
  name: string;
  source: string;
  blocking: boolean;
}

export interface Verify {
  at: number;
  ok: boolean;
  reason: string | null;
  request_id: string | null;
  model: string;
}

export interface Agent {
  id: AgentId;
  label: string;
  install: Install;
  route: Route;
  current: Target | null;
  switchable: boolean;
  previous: string | null;
  status: Status;
  model: string | null;
  options: string[];
  overrides: Override[];
  verify: Verify | null;
  connected: boolean;
  installable: boolean;
  mirror: string | null;
  managed: string | null;
  update: string | null;
  /** Codex 桌面版：装着的版本。 */
  app: string | null;
  /** Codex 桌面版：这台电脑能装、还没装。 */
  app_installable: boolean;
  /** 常用程度（最近从 One 打开的次数，越近越算数）。Agent 页按它排序。 */
  usage?: number;
}

export type Phase =
  | "queued"
  | "resolving"
  | "downloading"
  | "verifying"
  | "authorizing"
  | "unpacking"
  | "testing"
  | "activating"
  | "done"
  | "failed";

export interface Progress {
  agent: AgentId;
  phase: Phase;
  version: string | null;
  received: number;
  total: number | null;
  source: string | null;
  runtime: boolean;
  /** 这一轮没下完，几秒后自动重试。 */
  wait: number | null;
  /** 装的是 Codex 桌面版。 */
  desktop: boolean;
  /** 用的是上次已经下好的安装包，没有重新下载。 */
  kept: boolean;
  error: string | null;
}

export type PathPlan =
  | { kind: "ready" }
  | { kind: "profile"; file: string }
  | { kind: "user-path" };

export interface InstallPlan {
  agent: AgentId;
  version: string;
  unpacked: number;
  dir: string;
  path: PathPlan;
  needs_node: boolean;
}

export interface AppPlan {
  version: string;
  size: number;
  dir: string | null;
  admin: boolean;
}

export interface Planned {
  agent: AgentId;
  plan: InstallPlan | null;
  error: string | null;
  app: AppPlan | null;
  app_error: string | null;
}

export interface Prefs {
  language: string | null;
  close_to_tray: boolean;
  coexist_notice_seen: boolean;
  /** 新建的文件夹默认放在哪；空 = 个人文件夹里的 PonteX。 */
  folders_dir: string | null;
  /** 在文件夹里打开 Agent 时，先打开这个文件夹。 */
  open_folder: boolean;
  /** 用哪个终端；空 = 系统自带。 */
  terminal: string | null;
  /** 在文件夹里打开过一次 Agent（之后不再显示说明）。 */
  launched_once: boolean;
  toolbox_notice_seen: boolean;
  /** 自动下载 PonteX One 的新版本。 */
  auto_update: boolean;
  update_prompted: [string, number] | null;
  /** 上次打开时的版本：变了就提示「已更新到 …」。 */
  last_version: string | null;
  /** 外观：light、dark；空 = 跟随系统。 */
  theme: "light" | "dark" | null;
  /** 刚装好 Codex 桌面版：在那一行下面提醒一次以后从哪里打开。 */
  codex_app_hint: boolean;
  /** 从 One 打开 Codex 桌面版时用中文界面（One 是中文界面时才起作用）。 */
  codex_zh: boolean;
}

/** 打开 Codex 桌面版的结果：用中文打开了 / 它已经开着、还是英文 / 照原样打开（没开中文界面）。 */
export type CodexOpened = "chinese" | "already-open" | "plain";

/** PonteX One 自己的更新。 */
export type SelfUpdate = (
  | { state: "idle" | "checking" | "installing" | "unsupported"; version?: string }
  | { state: "latest"; at: number }
  | { state: "downloading"; version: string; received: number; total: number | null }
  | { state: "ready"; version: string; current: string; notes: string | null; notes_en: string | null }
  | { state: "failed"; reason: string }
) & { required: string | null };

/** 用过的文件夹，最近的在前。 */
export interface Folder {
  path: string;
  name: string;
  parent: string;
  agent: AgentId;
}

export interface Recent {
  path: string;
  agent: AgentId;
  at: number;
}

export interface Folders {
  recents: Folder[];
  default_dir: string;
  terminals: string[];
}

export interface ToolSkill {
  dir: string;
  name: string;
  description: string;
  on: AgentId[];
  /** 从 PonteX Skills 装的才有。 */
  id: string | null;
  version: string | null;
  collections: { id: string; slug: string; title: string }[];
  /** 最近一次装好或更新的时间（Unix 秒）。 */
  added: number | null;
  /** 下面几项来自网站的技能目录，只有 PonteX 的技能有（旧版后台没有）。
   *  给人看的中文名；`name` 是它在 Agent 里的名字。 */
  title?: string | null;
  /** 给人看的一句介绍；`description` 是写给 Agent 的。 */
  summary?: string | null;
  /** 试试这样说：网站上的第一句示例。 */
  example?: string | null;
  category?: string | null;
  /** 网站上的最新版本。 */
  latest?: string | null;
  /** 您自己单独装的（不是随套件装进来的）。 */
  chosen?: boolean;
}

export interface ToolMcp {
  id: string;
  name: string;
  server: Record<string, unknown>;
  on: AgentId[];
}

/** 技能合集的成员（网站合集清单里的一项）。 */
export interface CollectionMember {
  slug: string;
  id: string;
  dir: string;
  role: string;
  note: string;
  entry: boolean;
  optional: boolean;
  /** 必装：套件的导演和它离不开的技能，不能取消。 */
  required: boolean;
  optionalNote: string | null;
  /** 确认窗里默认勾不勾：可选成员里用得少的写 false（比如剪辑套件里的编剧、美术、摄影）。 */
  checked: boolean;
  version: string;
}

/** 套件的片型：每种一句开场白。 */
export interface CollectionGenre {
  id: string;
  label: string;
  start: string;
}

/** 合集清单：名字、顺序、开场白。 */
export interface CollectionInfo {
  id: string;
  slug: string;
  title: string;
  description: string;
  flow: boolean;
  start: string | null;
  /** 套件：一位导演带着几个岗位技能（旧缓存里没有，按 false）。 */
  suite?: boolean;
  genres?: CollectionGenre[];
  /** 片型那一行叫什么（视频「片型」、企业系统「业务」）。旧版没有。 */
  variantLabel?: string;
  members: CollectionMember[];
}

export interface CollectionMemberPreview extends CollectionMember {
  title: string;
  preview: SkillPreview | null;
  /** 在这些 Agent 里停用着。 */
  disabled_in: AgentId[];
  error: string | null;
}

export interface CollectionPreview extends Omit<CollectionInfo, "members"> {
  members: CollectionMemberPreview[];
  /** 推荐搭配：不是成员，默认不勾。 */
  offer: CollectionMemberPreview | null;
}

export interface CollectionMemberResult {
  slug: string;
  installed: SkillInstalled[];
  error: string | null;
}

/** AI 工具箱里的套件行。 */
export interface ToolGroup {
  id: string;
  slug: string;
  title: string;
  flow: boolean;
  /** 下面几项来自本机缓存的套件清单；旧版后台没有。 */
  description?: string;
  category?: string;
  category_title?: string;
  /** 片型那一行叫什么（视频「片型」、企业系统「业务」）；空着用「类型」。 */
  variant_label?: string;
  aliases?: string[];
  /** 要用到 PonteX 媒体生成。 */
  media?: boolean;
  /** 推荐一起装的技能。dir 为 null 是没装。 */
  related?: { slug: string; title: string; note: string; dir: string | null }[];
  members: {
    id: string;
    slug: string;
    title: string;
    role: string;
    /** 这个技能在这一套里做什么。 */
    note?: string;
    optional: boolean;
    /** 套件里导演离不开的岗位：跟着整套一起开关。旧版清单没有这一项。 */
    required?: boolean;
    /** 技能文件夹名；null 是没装。 */
    dir: string | null;
    on: AgentId[];
    /** 也在这些合集里。 */
    also: string[];
  }[];
  missing: string[];
  outdated: string[];
  /** 装好后的第一句话；套件按片型各一句，装一次全都能做。旧版后台没有。 */
  start?: string | null;
  genres?: CollectionGenre[];
}

/** 填 Key 的窗口：给哪个系统的。 */
export interface ApiAsking {
  name: string;
  /** 已经有一把，这次是换新的。 */
  replacing: boolean;
}

/** 存好以后窗口里要说的。 */
export interface ApiFilled {
  /** 确认过能用。 */
  sure: boolean;
  /** Agent 正在等，会接着做。 */
  heard: boolean;
  /** Key 是对的，但有别的事要知道：原因码。 */
  note: string | null;
}

/** 网页来的安装请求，或 Agent 请用户填 Key。`focus`：只勾这几个成员（补齐、更新时）。 */
export type Pending =
  | { kind: "skill"; slug: string }
  /** 一个项目要上线，请用户准备一把 Key。 */
  | { kind: "api-key"; project: string }
  /** genre：网页上选中的片型，换装好后的那句开场白 */
  | { kind: "collection"; slug: string; focus?: string[]; genre?: string | null };

/** 移除一套之前：哪些会移除，哪些留着。都是技能文件夹名。 */
export interface Removal {
  remove: string[];
  /** 还在别的套件里用。 */
  shared: string[];
  /** 您单独装的。 */
  chosen: string[];
}

export interface Toolbox {
  skills: ToolSkill[];
  groups: ToolGroup[];
  /** 网站上的分类，按网站的顺序（旧版后台没有）。 */
  categories?: { id: string; title: string }[];
  skill_agents: AgentId[];
  mcps: ToolMcp[];
  mcp_agents: AgentId[];
  imported: number;
  /** 软件刚打开时先显示的上次那份：只有技能，不带 MCP（MCP 配置里常有令牌，不记）。真的列表一到就换掉。 */
  partial?: boolean;
}

/** 「默认型号」下拉框里的一个型号（和 Agent 调 pontex_list_models 看到的同一份）。 */
export interface MediaModel {
  id: string;
  name: string;
  /** 推荐的才有：一句说明、适合什么。 */
  label?: string;
  when?: string;
  /** 视频：能做的时长。 */
  durations?: string;
  /** 中台上线型号单价后才有，原样显示。 */
  price?: string;
  /** 这把 Key 看不到排第一的推荐，它是顶上来的：只看这句说明。 */
  note?: string;
  stands_in?: string;
}

export interface MediaType {
  default: string | null;
  source: "pinned" | "recommended" | "task" | "only" | "chosen" | null;
  recommended: MediaModel[];
  more: MediaModel[];
}

export interface MediaChoices {
  types: Record<string, MediaType>;
  abilities: Record<string, boolean>;
  /** 用户固定过的（可能已经不能用了）。 */
  pinned: Record<string, string>;
}

export type McpHealth = "ok" | "login" | "failed";
/** 连不上的原因（后台 `pontex::mcp::Why`）。 */
export type McpWhy = "node" | "uv" | "docker" | "missing" | "auth" | "network" | "server" | "command";

export interface Snapshot {
  version: string;
  engine: string;
  connected: boolean;
  key_hint: string | null;
  agents: Agent[];
  prefs: Prefs;
  cc_switch_present: boolean;
  data_dir: string;
  update: SelfUpdate;
}

export type View =
  | { kind: "ready"; snapshot: Snapshot }
  | { kind: "failed"; error: { code: string; detail: string } };

export interface KeyReport {
  usable: boolean;
  listed: boolean;
  reason: string | null;
  request_id: string | null;
  rotated_until: string | null;
  hint: string;
  /** 这把 Key 现在没有能用模型的 Agent。 */
  missing: AgentId[];
  /** 有 Gemini 模型，但没有 Gemini CLI 能用的渠道（要在控制台给 Key 勾上「Google Gemini」）。 */
  gemini_channel: boolean;
}

export interface Outcome {
  agent: AgentId;
  result: "applied" | "restored" | "staged" | "waiting" | "no-model" | "failed" | "stage";
  error: string | null;
  locked_sessions: number | null;
}

export type Place =
  | { kind: "new" | "renamed" | "up-to-date" | "linked" }
  | { kind: "update" | "modified"; from: string };

export interface SkillTarget {
  agent: AgentId;
  label: string;
  installed: boolean;
  verified: boolean;
  state: Place;
  dir: string;
}

export interface SkillPreview {
  slug: string;
  title: string;
  description: string;
  version: string;
  file_count: number;
  bytes: number;
  scripts: string[];
  targets: SkillTarget[];
  /** 属于哪些合集（合集的 id）。 */
  collections: string[];
}

export interface SkillInfo {
  title: string;
  description: string;
  version: string;
}

export interface SkillOwned {
  slug: string;
  title: string;
  places: { agent: AgentId; label: string; version: string; dir: string; modified: boolean }[];
}

export interface SkillInstalled {
  agent: AgentId;
  ok: boolean;
  dir: string | null;
  backup: string | null;
  error: string | null;
}

export const api = {
  snapshot: () => invoke<View>("px_snapshot"),
  refresh: (force = false) => invoke<void>("px_refresh", { force }),
  checkKey: (key: string) => invoke<KeyReport>("px_check_key", { key }),
  connect: (key: string, choices: { agent: AgentId; apply: boolean }[]) =>
    invoke<{ report: KeyReport; outcomes: Outcome[] }>("px_connect", {
      key,
      choices,
    }),
  switch: (agent: AgentId, target: Target) =>
    invoke<Outcome>("px_switch", { agent, target }),
  setModel: (agent: AgentId, model: string) =>
    invoke<Outcome>("px_set_model", { agent, model }),
  verify: (agent: AgentId) => invoke<Verify | null>("px_verify", { agent }),
  disconnect: (agent: AgentId | null) =>
    invoke<Outcome[]>("px_disconnect", { agent }),
  setPrefs: (prefs: Prefs) => invoke<void>("px_set_prefs", { prefs }),
  autostart: (enable: boolean | null) =>
    invoke<boolean>("px_autostart", { enable }),
  open: (target: string, agent?: AgentId, query?: string) =>
    invoke<void>("px_open", { target, agent: agent ?? null, query: query ?? null }),
  /** 打开 Codex 桌面版（勾了中文界面就带中文）。 */
  openCodex: () => invoke<CodexOpened>("px_open_codex"),
  /** Codex 开着、是英文：请它退出后带中文重新打开（仅 macOS）。 */
  codexReopen: () => invoke<CodexOpened>("px_codex_reopen"),
  diagnose: () => invoke<string>("px_diagnose"),
  retry: () => invoke<void>("px_retry"),
  /** 取下一个排着的安装请求。 */
  pendingNext: () => invoke<Pending | null>("px_pending_next"),
  /** 正开着这一套的窗口时，把排着的同一套的请求取走（网页上换了片型又点了一次）。 */
  pendingTake: (slug: string) => invoke<Pending | null>("px_pending_take", { slug }),
  collectionInfo: (slug: string) => invoke<CollectionInfo>("px_collection_info", { slug }),
  collectionPrepare: (slug: string) => invoke<CollectionPreview>("px_collection_prepare", { slug }),
  collectionCommit: (slug: string, agents: AgentId[], members: string[]) =>
    invoke<CollectionMemberResult[]>("px_collection_commit", { slug, agents, members }),
  /** 后台把本机缓存的合集清单换新；有变化返回 true。 */
  collectionRefresh: (slugs: string[]) => invoke<boolean>("px_collection_refresh", { slugs }),
  catalogRefresh: () => invoke<boolean>("px_catalog_refresh"),
  collectionRemoval: (id: string) => invoke<Removal>("px_collection_removal", { id }),
  collectionRemove: (id: string) => invoke<Removal>("px_collection_remove", { id }),
  skillDelete: (dir: string) => invoke<void>("px_skill_delete", { dir }),
  collectionToggle: (id: string, agent: AgentId, enabled: boolean) =>
    invoke<void>("px_collection_toggle", { id, agent, enabled }),
  skillInfo: (slug: string) => invoke<SkillInfo>("px_skill_info", { slug }),
  skills: () => invoke<SkillOwned[]>("px_skills"),
  skillPrepare: (slug: string) =>
    invoke<SkillPreview>("px_skill_prepare", { slug }),
  skillCommit: (slug: string, agents: AgentId[]) =>
    invoke<SkillInstalled[]>("px_skill_commit", { slug, agents }),
  installPlan: (agents: AgentId[]) =>
    invoke<Planned[]>("px_install_plan", { agents }),
  /** `desktop`：Codex 装桌面版（否则装命令行）。 */
  install: (agents: AgentId[], desktop = false) => invoke<void>("px_install", { agents, desktop }),
  /** 用户自己去装：装好了就接入。 */
  expect: (agent: AgentId) => invoke<void>("px_expect", { agent }),
  installCancel: (agent: AgentId) => invoke<void>("px_install_cancel", { agent }),
  installState: () => invoke<Progress[]>("px_install_state"),
  uninstall: (agent: AgentId) => invoke<void>("px_uninstall", { agent }),
  skillRemove: (slug: string, agent: AgentId) =>
    invoke<void>("px_skill_remove", { slug, agent }),
  // 在文件夹里打开
  folders: () => invoke<Folders>("px_folders"),
  launch: (agent: AgentId, path: string) => invoke<void>("px_launch", { agent, path }),
  newFolder: (name: string, parent: string | null) =>
    invoke<string>("px_new_folder", { name, parent }),
  pickFolder: (start: string | null) => invoke<string | null>("px_pick_folder", { start }),
  forgetFolder: (path: string) =>
    invoke<[number, Recent] | null>("px_forget_folder", { path }),
  restoreFolder: (index: number, recent: Recent) =>
    invoke<void>("px_restore_folder", { index, recent }),
  // PonteX One 自己的更新
  updateCheck: () => invoke<SelfUpdate>("px_update_check"),
  updateInstall: () => invoke<void>("px_update_install"),
  // AI 工具箱
  toolbox: () => invoke<Toolbox>("px_toolbox"),
  /** 上次读到的工具箱（打开就显示，后台再换新）；从没读过时是 null。 */
  toolboxCached: () => invoke<Toolbox | null>("px_toolbox_cached"),
  skillToggle: (dir: string, agent: AgentId, enabled: boolean) =>
    invoke<void>("px_skill_toggle", { dir, agent, enabled }),
  mcpToggle: (id: string, agent: AgentId, enabled: boolean) =>
    invoke<void>("px_mcp_toggle", { id, agent, enabled }),
  mcpSave: (id: string | null, name: string, server: Record<string, unknown>, on: AgentId[]) =>
    invoke<string>("px_mcp_save", { id, name, server, on }),
  mcpDelete: (id: string) => invoke<void>("px_mcp_delete", { id }),
  /** 内置媒体 MCP 这把 Key 能做哪几类；没连 Key 或这会儿查不到时是 null。 */
  mediaAbilities: () => invoke<{ key: string; can: Record<string, boolean> } | null>("px_media_abilities"),
  mediaChoices: () => invoke<MediaChoices | null>("px_media_choices"),
  mediaPin: (kind: string, model: string | null) => invoke<void>("px_media_pin", { kind, model }),
  apiAsking: (id: string) => invoke<ApiAsking>("px_api_asking", { id }),
  /** 从复制的内容里认出 Key，检查过再存进项目。`text` 不给就读剪贴板。 */
  apiFill: (id: string, name: string, text: string | null) => invoke<ApiFilled>("px_api_fill", { id, name, text }),
  /** 没填就关掉了：正在等的 Agent 马上知道。 */
  apiLater: (id: string) => invoke<void>("px_api_later", { id }),
  mcpCheck: (ids: string[]) => invoke<[string, McpHealth, McpWhy | null][]>("px_mcp_check", { ids }),
  /** 这台电脑上有没有 Node.js、uv、Docker。 */
  mcpRuntimes: () => invoke<Record<"node" | "uv" | "docker", boolean>>("px_mcp_runtimes"),
  /** 点「粘贴」时才读剪贴板。 */
  clipboardText: () => invoke<string>("px_clipboard_text"),
  /** 顶栏里的窗口按钮（Windows）。返回之后是否最大化。 */
  window: (action: "state" | "minimize" | "maximize" | "close") => invoke<boolean>("px_window", { action }),
  /** 最大化按钮的位置（CSS 像素）：盖上原生分屏区。宽高为 0 时收起。 */
  snapZone: (x: number, y: number, width: number, height: number) => invoke<void>("px_snap_zone", { x, y, width, height }),
};

export const onState = (handler: (view: View) => void) =>
  listen<View>("px://state", (event) => handler(event.payload));
export const onInstall = (handler: (p: Progress) => void) =>
  listen<Progress>("px://install", (event) => handler(event.payload));
export const onUpdate = (handler: (version: string) => void) =>
  listen<string>("px://update", (event) => handler(event.payload));
export const onSkill = (handler: () => void) =>
  listen("px://skill", () => handler());
/** 这一版 Codex 用不了中文界面（打开后自检发现的）。 */
export const onCodexZh = (handler: () => void) =>
  listen("px://codex-zh", () => handler());
export const onLinkUnknown = (handler: () => void) =>
  listen("px://link-unknown", () => handler());
export const onMaximized = (handler: (maximized: boolean) => void) =>
  listen<boolean>("px://maximized", (event) => handler(event.payload));
export const onFocused = (handler: (focused: boolean) => void) =>
  listen<boolean>("px://focused", (event) => handler(event.payload));
/** 最大化按钮上的鼠标：原生分屏区接走了鼠标，网页看不到悬停，由它转告。 */
export const onSnap = (handler: (what: "enter" | "leave" | "down" | "up") => void) =>
  listen<"enter" | "leave" | "down" | "up">("px://snap", (event) => handler(event.payload));
