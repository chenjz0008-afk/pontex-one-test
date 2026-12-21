// One 放进 Codex 页面的那段脚本（src-tauri/src/pontex/codex_zh/inject.js）：用一个照 Statsig SDK 写法做的假客户端验它。
// 真 SDK 的顺序：构造函数里先设 this.overrideAdapter，再把自己登记到 window.__STATSIG__.firstInstance；
// 取 layer 时调 overrideAdapter.getLayerOverride(layer, user, options)，用返回的 __value（没有就用原值）。
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const SCRIPT = readFileSync(resolve(__dirname, "../../src-tauri/src/pontex/codex_zh/inject.js"), "utf8");
const LAYER = "72216192";

type Win = Record<string, any>;
type Adapter = { getLayerOverride?: (layer: any, user: any, options: any) => any; [k: string]: unknown };

function page(href = "app://-/index.html?restoreLastRoute=1"): Win {
  const url = new URL(href);
  return { location: { protocol: url.protocol, host: url.host } };
}

function run(win: Win) {
  new Function("window", "location", SCRIPT)(win, win.location);
}

class FakeStatsig {
  overrideAdapter: Adapter | null;
  constructor(win: Win, adapter: Adapter | null = null) {
    this.overrideAdapter = adapter;
    win.__STATSIG__ = win.__STATSIG__ || { instances: {} };
    win.__STATSIG__.instances.key = this;
    if (!win.__STATSIG__.firstInstance) win.__STATSIG__.firstInstance = this;
  }
  getLayer(name: string, value: Record<string, unknown> = { enable_i18n: false, locale_source: "IDE" }) {
    const layer = { name, __value: value };
    const override = this.overrideAdapter?.getLayerOverride?.(layer, { userID: "u" }, {});
    const merged = override?.__value ?? layer.__value;
    return { ...layer, ...override, get: (key: string, fallback: unknown) => (key in merged ? merged[key] : fallback) };
  }
}

describe("Codex 中文界面脚本", () => {
  it("SDK 晚于脚本建好：只把这一个开关当作开，别的原样", () => {
    const win = page();
    run(win);
    const client = new FakeStatsig(win);
    const layer = client.getLayer(LAYER);
    expect(layer.get("enable_i18n", false)).toBe(true);
    expect(layer.get("locale_source", "")).toBe("IDE");
    expect(client.getLayer("other").get("enable_i18n", false)).toBe(false);
    expect(win.__pontexZh).toMatchObject({ root: true, client: true, overrides: 1 });
  });

  it("SDK 已经建好（One 重开后接上的老页面）：照样装上", () => {
    const win = page();
    const client = new FakeStatsig(win);
    run(win);
    expect(client.getLayer(LAYER).get("enable_i18n", false)).toBe(true);
  });

  it("已有的 adapter 照样生效：它的值保留，别的方法照转", () => {
    const win = page();
    run(win);
    const inner: Adapter = {
      getLayerOverride: (layer) => (layer.name === LAYER ? { __value: { ...layer.__value, extra: 7 } } : { __value: { mine: 1 } }),
      getGateOverride: () => true,
    };
    const client = new FakeStatsig(win, inner);
    const layer = client.getLayer(LAYER);
    expect(layer.get("enable_i18n", false)).toBe(true);
    expect(layer.get("extra", 0)).toBe(7);
    expect(client.getLayer("other").get("mine", 0)).toBe(1);
    expect((client.overrideAdapter as any).getGateOverride()).toBe(true);
  });

  it("全局对象被换掉、客户端被重建：新的也装上，同一个客户端不重复包", () => {
    const win = page();
    run(win);
    new FakeStatsig(win);
    win.__STATSIG__ = { instances: {} };
    const second = new FakeStatsig(win);
    expect(second.getLayer(LAYER).get("enable_i18n", false)).toBe(true);
    const adapter = second.overrideAdapter;
    win.__STATSIG__.firstInstance = second;
    expect(second.overrideAdapter).toBe(adapter);
  });

  it("跑两次（重载时会再放一次）不重复包", () => {
    const win = page();
    run(win);
    run(win);
    const client = new FakeStatsig(win);
    client.getLayer(LAYER);
    expect(win.__pontexZh.overrides).toBe(1);
  });

  it("不是 Codex 自己的页面一律不碰", () => {
    for (const href of ["https://chatgpt.com/", "app://other/index.html", "file:///x.html"]) {
      const win = page(href);
      run(win);
      const client = new FakeStatsig(win);
      expect(client.getLayer(LAYER).get("enable_i18n", false)).toBe(false);
      expect(win.__pontexZh).toBeUndefined();
    }
  });
});
