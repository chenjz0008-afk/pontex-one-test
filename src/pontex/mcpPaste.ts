// 认粘贴进来的 MCP：命令、网址、README 里的 JSON、Codex TOML、`claude/codex/gemini mcp add …`、Cursor / VS Code 安装链接。
// 只认，不联网、不运行。

export type Server = Record<string, unknown>;
export interface Draft {
  name: string;
  server: Server;
}
export type Format = "command" | "url" | "json" | "toml" | "cli" | "link";
export type Recognized = { format: Format; items: Draft[]; incomplete?: boolean };

/** 常用：只放 Agent 自己做不到、又是官方出的。 */
export const PRESETS: { id: string; server: Server; secret?: { key: string; label: string; link: string } }[] = [
  {
    id: "github",
    server: { type: "http", url: "https://api.githubcopilot.com/mcp/", headers: { Authorization: "Bearer <GitHub Token>" } },
    secret: { key: "Authorization", label: "GitHub Token", link: "github-token" },
  },
  { id: "playwright", server: { type: "stdio", command: "npx", args: ["@playwright/mcp@latest"] } },
];

/** 会读本机环境变量、或在本机执行命令来生成请求头的字段（和 cc-switch 安装链接拦下的那些一致）。 */
const RISKY = ["bearer_token_env_var", "env_http_headers", "http_headers_helper", "headersHelper", "headers_helper", "env_vars", "authProviderType", "auth_provider_type"];

/** 占位：<YOUR_KEY>、${input:token}、YOUR_API_KEY、xxx…… */
const HOLE = /<[^<>]+>|\$\{input:[^}]+\}|\bYOUR[_-][A-Z0-9_-]*|\byour[-_][a-z0-9_-]+|\bx{3,}\b|\bREPLACE[_A-Z]*/i;

const isObj = (v: unknown): v is Record<string, unknown> => !!v && typeof v === "object" && !Array.isArray(v);

/** 按空格切，引号里的不切。 */
export function words(text: string): string[] {
  const out: string[] = [];
  const re = /"([^"]*)"|'([^']*)'|(\S+)/g;
  for (let m = re.exec(text); m; m = re.exec(text)) out.push(m[1] ?? m[2] ?? m[3]);
  return out;
}

/** 看起来像包名 / 镜像 / 脚本的参数：不是选项、没有空格。 */
const PACKAGE = /^(@[\w.-]+\/)?[\w./:-]+(@[\w.^~-]+)?$/;

/** 名字从包名里取：npx / uvx 后面第一个像包名的参数；docker 取最后的镜像名；都没有就用命令本身。 */
function nameOfCommand(command: string, args: string[]): string {
  const plain = args.filter((w) => !w.startsWith("-") && PACKAGE.test(w));
  const base = (command.split(/[\\/]/).pop() ?? command).replace(/\.(exe|cmd)$/i, "");
  const picked = (base === "docker" ? plain[plain.length - 1] : plain.find((w) => !["run", "dlx", "exec", "x"].includes(w))) ?? base;
  return (picked.split("/").pop() === picked || picked.startsWith("@") ? picked : picked.split("/").pop()!)
    .replace(/^@[^/]+\//, "")
    .replace(/@[^@]*$/, "")
    .replace(/:[^:]*$/, "")
    .replace(/\.(m?js|py)$/, "")
    .replace(/^mcp-server-|-mcp-server$|-mcp$|^server-|^mcp-/g, "")
    .toLowerCase();
}

function nameOfUrl(url: string): string {
  try {
    const host = new URL(url).hostname.split(".").filter((p) => !["mcp", "api", "www"].includes(p));
    return (host.length > 1 ? host[host.length - 2] : host[0] ?? "").toLowerCase();
  } catch {
    return "";
  }
}

function normalize(spec: Record<string, unknown>): Server {
  const s: Server = { ...spec };
  for (const k of ["serverUrl", "httpUrl"]) if (typeof s[k] === "string" && !s.url) { s.url = s[k]; delete s[k]; }
  if (Array.isArray(s.command)) { const [c, ...a] = s.command as string[]; s.command = c; s.args = [...a, ...((s.args as string[]) ?? [])]; }
  if (isObj(s.environment) && !s.env) { s.env = s.environment; delete s.environment; }
  if (typeof s.url === "string") s.type = s.type === "sse" ? "sse" : "http";
  else s.type = "stdio";
  delete s.enabled;
  return s;
}
const looksLikeSpec = (v: unknown) => isObj(v) && (typeof v.command === "string" || Array.isArray(v.command) || typeof v.url === "string" || typeof v.serverUrl === "string" || typeof v.httpUrl === "string");
const entries = (o: Record<string, unknown>): Draft[] => Object.entries(o).filter(([, v]) => looksLikeSpec(v)).map(([name, v]) => ({ name, server: normalize(v as Record<string, unknown>) }));

function fromObject(o: Record<string, unknown>): Draft[] {
  if (isObj(o.mcpServers)) return entries(o.mcpServers);
  if (isObj(o.servers)) return entries(o.servers); // VS Code
  if (isObj(o.mcp_servers)) return entries(o.mcp_servers); // Codex 的 JSON 写法
  if (isObj(o.mcp)) return entries(o.mcp); // OpenCode
  if (looksLikeSpec(o)) return [{ name: typeof o.name === "string" ? o.name : "", server: normalize(o) }];
  const named = entries(o);
  return named.length === Object.keys(o).length ? named : [];
}

function fromToml(text: string): Draft[] {
  const out: Record<string, Record<string, unknown>> = {};
  let at: [string, string | null] | null = null;
  const value = (raw: string): unknown => {
    const v = raw.trim();
    if (v.startsWith("{")) return Object.fromEntries([...v.slice(1, -1).matchAll(/"?([\w.-]+)"?\s*=\s*"([^"]*)"/g)].map((m) => [m[1], m[2]]));
    try { return JSON.parse(v); } catch { return v.replace(/^'|'$/g, ""); }
  };
  for (const line of text.split("\n")) {
    const head = /^\s*\[mcp_servers\.("?)([^\]."]+)\1(?:\.(\w+))?\]\s*$/.exec(line);
    if (head) { at = [head[2], head[3] ?? null]; out[at[0]] ??= {}; continue; }
    const kv = /^\s*([\w-]+)\s*=\s*(.+)$/.exec(line);
    if (!kv || !at) continue;
    const row = out[at[0]];
    if (at[1]) row[at[1]] = { ...(row[at[1]] as object), [kv[1]]: value(kv[2]) };
    else row[kv[1] === "http_headers" ? "headers" : kv[1]] = value(kv[2]);
  }
  return entries(out);
}

/** `claude mcp add` / `codex mcp add` / `gemini mcp add` / `grok mcp add` */
function fromCli(args: string[]): Draft[] {
  let name = "", type: string | null = null;
  const env: Record<string, string> = {}, headers: Record<string, string> = {}, extra: Record<string, unknown> = {}, rest: string[] = [];
  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    if (a === "--") { rest.push(...args.slice(i + 1)); break; }
    const take = () => args[++i] ?? "";
    if (a === "-t" || a === "--transport") type = take();
    else if (a === "-e" || a === "--env") { const [k, ...v] = take().split("="); env[k] = v.join("="); }
    else if (a === "-H" || a === "--header") { const [k, ...v] = take().split(":"); headers[k.trim()] = v.join(":").trim(); }
    else if (a === "--url") rest.unshift(take());
    else if (a === "--bearer-token-env-var") extra.bearer_token_env_var = take();
    else if (a === "-s" || a === "--scope") take();
    else if (a.startsWith("-") && rest.length === 0) continue;
    else if (!name) name = a;
    else rest.push(a);
  }
  if (!rest.length) return [];
  const [target, ...more] = rest;
  const server: Server = /^https?:\/\//.test(target)
    ? { type: type === "sse" ? "sse" : "http", url: target, ...(Object.keys(headers).length ? { headers } : {}) }
    : { type: "stdio", command: target, args: more, ...(Object.keys(env).length ? { env } : {}) };
  return [{ name, server: { ...server, ...extra } }];
}

function parseJson(s: string): unknown {
  try { return JSON.parse(s); } catch { /* README 里常见的片段："name": {…}, */ }
  try { return JSON.parse(`{${s.replace(/,\s*$/, "")}}`); } catch { return undefined; }
}

export function recognize(text: string): Recognized | null {
  const s = text.trim();
  if (!s) return null;
  try {
    if (/^cursor:\/\//i.test(s)) {
      const u = new URL(s);
      const config = JSON.parse(atob(u.searchParams.get("config") ?? ""));
      return { format: "link", items: [{ name: u.searchParams.get("name") ?? "", server: normalize(config) }] };
    }
    if (/^vscode(-insiders)?:\/?\/?mcp\/install\?/i.test(s)) {
      const { name, ...spec } = JSON.parse(decodeURIComponent(s.slice(s.indexOf("?") + 1)));
      return { format: "link", items: [{ name: name ?? "", server: normalize(spec) }] };
    }
    if (/^(npx\s+)?(@anthropic-ai\/claude-code\s+|claude|codex|gemini|grok)\s+mcp\s+add\b/.test(s)) {
      const w = words(s);
      return { format: "cli", items: fromCli(w.slice(w.indexOf("add") + 1)) };
    }
    if (/^\s*\[mcp_servers\./m.test(s)) return { format: "toml", items: fromToml(s) };
    if (/^[{"]/.test(s)) {
      const o = parseJson(s);
      return isObj(o) ? { format: "json", items: fromObject(o) } : { format: "json", items: [], incomplete: true };
    }
    if (/^https?:\/\/\S+$/i.test(s)) return { format: "url", items: [{ name: nameOfUrl(s), server: { type: "http", url: s } }] };
    if (!s.includes("\n") && /^[\w@./\\:~-]+(\s|$)/.test(s)) {
      const [command, ...args] = words(s);
      return { format: "command", items: [{ name: nameOfCommand(command, args), server: { type: "stdio", command, args } }] };
    }
  } catch {
    /* 落到「没认出来」 */
  }
  return { format: "command", items: [] };
}

/** 一条里出现名字：没起名的按命令 / 网址起。 */
export function named(d: Draft): Draft {
  if (d.name) return d;
  const s = d.server as { url?: string; command?: string; args?: string[] };
  return { ...d, name: s.url ? nameOfUrl(s.url) : nameOfCommand(s.command ?? "mcp", s.args ?? []) };
}

export function target(server: Server): string {
  const s = server as { url?: string; command?: string; args?: unknown[] };
  if (s.url) return s.url;
  return [s.command, ...(Array.isArray(s.args) ? s.args : [])].filter(Boolean).join(" ");
}

export const isLocal = (server: Server) => typeof server.url !== "string";

/** 要填的：值是空的或者是占位。 */
export function holes(server: Server): { where: "env" | "headers"; key: string; value: string }[] {
  const out: { where: "env" | "headers"; key: string; value: string }[] = [];
  for (const where of ["env", "headers"] as const) {
    const pairs = server[where];
    if (!isObj(pairs)) continue;
    for (const [key, v] of Object.entries(pairs)) {
      const value = String(v ?? "");
      if (!value.trim() || HOLE.test(value)) out.push({ where, key, value });
    }
  }
  return out;
}

/** 把填的值放进占位的位置：「Bearer <TOKEN>」只换尖括号那段。 */
export const fillHole = (value: string, input: string) => (HOLE.test(value) ? value.replace(HOLE, input) : input);

/** 需要的本机程序。 */
export function runtimeOf(server: Server): "node" | "uv" | "docker" | null {
  const c = String(server.command ?? "").split(/[\\/]/).pop()?.replace(/\.(exe|cmd)$/i, "") ?? "";
  if (["npx", "node", "npm", "pnpm", "bunx"].includes(c)) return "node";
  if (["uvx", "uv", "python", "python3", "pip"].includes(c)) return "uv";
  if (c === "docker") return "docker";
  return null;
}

/** 有风险的字段：读本机环境变量、在本机执行命令。 */
export function risks(server: Server): string[] {
  const found = RISKY.filter((k) => k in server);
  for (const where of ["env", "headers"]) {
    const pairs = server[where];
    if (isObj(pairs) && Object.values(pairs).some((v) => /\$\{(?!input:)[^}]+\}|\$env:/i.test(String(v)))) found.push(`${where} 里的 \${…}`);
  }
  return found;
}
