import { describe, expect, it } from "vitest";
import { pickLanguage } from "./i18n";
import { opensIn } from "./Launch";
import { fillHole, holes, named, PRESETS, recognize, risks, runtimeOf } from "./mcpPaste";
import type { Agent } from "./api";

const t = pickLanguage("zh");

const b64 = (o: unknown) => btoa(JSON.stringify(o));

describe("添加 MCP：粘贴什么都认", () => {
  it("命令：按空格切，引号里的不切，名字从包名里取", () => {
    const r = recognize('npx -y @upstash/context7-mcp@latest --dir "My Docs"')!;
    expect(r.format).toBe("command");
    expect(r.items[0].server).toEqual({ type: "stdio", command: "npx", args: ["-y", "@upstash/context7-mcp@latest", "--dir", "My Docs"] });
    expect(named(r.items[0]).name).toBe("context7");
    expect(named(recognize("uvx mcp-server-fetch")!.items[0]).name).toBe("fetch");
    expect(named(recognize("docker run -i --rm ghcr.io/github/github-mcp-server")!.items[0]).name).toBe("github");
    expect(named(recognize("node /Users/me/servers/weather.js")!.items[0]).name).toBe("weather");
    expect(named(recognize("pnpm dlx @acme/mcp-server-notes")!.items[0]).name).toBe("notes");
  });

  it("网址：远程，名字取域名", () => {
    const r = recognize("https://mcp.notion.com/mcp")!;
    expect(r.items).toEqual([{ name: "notion", server: { type: "http", url: "https://mcp.notion.com/mcp" } }]);
  });

  it("README 里的 JSON：mcpServers、VS Code 的 servers、没带外层大括号的片段", () => {
    const many = recognize(JSON.stringify({ mcpServers: { a: { command: "npx", args: ["a"] }, b: { url: "https://b.example/mcp" } } }))!;
    expect(many.items.map((d) => d.name)).toEqual(["a", "b"]);
    expect(many.items[1].server.type).toBe("http");
    expect(recognize('{"servers":{"x":{"type":"http","url":"https://x.example/mcp"}}}')!.items[0].name).toBe("x");
    const fragment = recognize('"github": {"url": "https://api.githubcopilot.com/mcp/", "headers": {"Authorization": "Bearer ${input:token}"}},')!;
    expect(fragment.items[0].name).toBe("github");
    expect(recognize('{"mcpServers": {')).toMatchObject({ incomplete: true, items: [] });
  });

  it("Codex 的 TOML", () => {
    const r = recognize('[mcp_servers.amap]\ncommand = "npx"\nargs = ["-y", "@amap/amap-maps-mcp-server"]\n[mcp_servers.amap.env]\nAMAP_MAPS_API_KEY = "<你的 Key>"')!;
    expect(r.format).toBe("toml");
    expect(r.items[0]).toMatchObject({ name: "amap", server: { command: "npx", env: { AMAP_MAPS_API_KEY: "<你的 Key>" } } });
  });

  it("claude / codex / gemini mcp add 命令", () => {
    expect(recognize("claude mcp add --transport http sentry https://mcp.sentry.dev/mcp")!.items).toEqual([{ name: "sentry", server: { type: "http", url: "https://mcp.sentry.dev/mcp" } }]);
    expect(recognize("claude mcp add playwright -- npx @playwright/mcp@latest")!.items[0].server).toEqual({ type: "stdio", command: "npx", args: ["@playwright/mcp@latest"] });
    expect(recognize("codex mcp add ctx --env API=xxx -- npx -y @upstash/context7-mcp")!.items[0].server).toMatchObject({ env: { API: "xxx" } });
    expect(recognize("gemini mcp add -t http notion https://mcp.notion.com/mcp")!.items[0].name).toBe("notion");
  });

  it("Cursor、VS Code 的安装链接", () => {
    const cursor = recognize(`cursor://anysphere.cursor-deeplink/mcp/install?name=pg&config=${b64({ command: "npx", args: ["-y", "pg-mcp"] })}`)!;
    expect(cursor.items).toEqual([{ name: "pg", server: { type: "stdio", command: "npx", args: ["-y", "pg-mcp"] } }]);
    const vscode = recognize(`vscode:mcp/install?${encodeURIComponent(JSON.stringify({ name: "pw", command: "npx", args: ["@playwright/mcp@latest"] }))}`)!;
    expect(vscode.items[0].name).toBe("pw");
  });

  it("认不出来、空的", () => {
    expect(recognize("帮我装一个能查天气的")!.items).toEqual([]);
    expect(recognize("   ")).toBeNull();
  });

  it("占位的 Key 提出来让人填，Bearer 前缀留着", () => {
    const server = { type: "http", url: "https://x", headers: { Authorization: "Bearer <GitHub Token>", "X-Org": "pontex" } };
    expect(holes(server).map((h) => h.key)).toEqual(["Authorization"]);
    expect(fillHole("Bearer <GitHub Token>", "ghp_1")).toBe("Bearer ghp_1");
    expect(fillHole("", "abc")).toBe("abc");
    expect(holes({ command: "npx", env: { A: "YOUR_API_KEY", B: "", C: "real" } }).map((h) => h.key)).toEqual(["A", "B"]);
  });

  it("会读本机环境变量、在本机执行命令的字段要提醒", () => {
    expect(risks({ url: "https://x", headersHelper: "sh token.sh" })).toEqual(["headersHelper"]);
    expect(risks({ url: "https://x", headers: { A: "${HOME}" } })).toHaveLength(1);
    expect(risks({ url: "https://x", headers: { A: "${input:token}" } })).toEqual([]);
  });

  it("要哪种运行环境", () => {
    expect(runtimeOf({ command: "npx" })).toBe("node");
    expect(runtimeOf({ command: "C:\\nodejs\\npx.cmd" })).toBe("node");
    expect(runtimeOf({ command: "uvx" })).toBe("uv");
    expect(runtimeOf({ url: "https://x" })).toBeNull();
  });

  it("常用里的每一条都认得出来、都有中文名和说明", () => {
    for (const p of PRESETS) {
      expect(t.presetName[p.id]).toBeTruthy();
      expect(t.presetWhat[p.id]).toBeTruthy();
    }
  });
});

describe("「打开」做什么", () => {
  const agent = (o: Partial<Agent>) => ({ id: "claude-code", install: { state: "installed", version: "2.1.40" }, app: null, ...o }) as Agent;
  it("命令行 Agent 在终端里打开；没装的没有按钮", () => {
    expect(opensIn(agent({}))).toBe("terminal");
    expect(opensIn(agent({ install: { state: "missing" } }))).toBeNull();
  });
  it("WorkBuddy 和只装了桌面版的 Codex 直接打开应用", () => {
    expect(opensIn(agent({ id: "workbuddy" }))).toBe("app");
    expect(opensIn(agent({ id: "codex", app: "26.1120", install: { state: "installed", version: "26.1120" } }))).toBe("app");
    expect(opensIn(agent({ id: "codex", app: "26.1120", install: { state: "installed", version: "0.171.0" } }))).toBe("terminal");
  });
});
