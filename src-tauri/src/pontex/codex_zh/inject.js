// PonteX One：让 Codex 桌面版用上它自带的中文界面。
// Codex 只有在实验开关 layer 72216192 的 enable_i18n 为 true 时才加载语言包；这个开关要从 OpenAI 的实验服务取，
// 国内连不上就一直是 false。这里给 Statsig 客户端挂上它官方的 overrideAdapter，只把这一个参数当作 true，
// 别的一概原样。语言本身仍由 Codex 自己的设置 localeOverride 决定（用户没选过时 One 填 zh-CN，选过的不动）。
// 只在 Codex 自己的页面（app://-）里生效；内置浏览器打开的网页一律不碰。不读、不发任何数据。
(() => {
  if (location.protocol !== "app:" || location.host !== "-" || window.__pontexZh) return;
  const LAYER = "72216192";
  const KEY = "enable_i18n";
  const state = { root: false, client: false, overrides: 0 };
  try {
    Object.defineProperty(window, "__pontexZh", { value: state, configurable: false, enumerable: false });
  } catch {
    return;
  }

  // 已有的 adapter（正式版没有）照样生效：没覆盖到的方法都转给它。
  const wrap = (inner) => {
    const adapter = inner && typeof inner === "object" ? Object.create(inner) : {};
    adapter.getLayerOverride = (layer, user, options) => {
      const base = typeof inner?.getLayerOverride === "function" ? inner.getLayerOverride(layer, user, options) : null;
      if (!layer || layer.name !== LAYER) return base ?? null;
      state.overrides += 1;
      const value = base?.__value ?? layer.__value ?? {};
      return { ...(base ?? {}), __value: { ...value, [KEY]: true } };
    };
    return adapter;
  };

  const arm = (client) => {
    if (!client || typeof client !== "object" || client.__pontexZh) return;
    try {
      client.overrideAdapter = wrap(client.overrideAdapter);
      Object.defineProperty(client, "__pontexZh", { value: true });
      state.client = true;
    } catch {}
  };

  // SDK 建好客户端后才把它登记到全局的 firstInstance：在这一刻装上，早于界面第一次读开关，不用刷新。
  const seen = new WeakSet();
  const watch = (root) => {
    if (!root || typeof root !== "object" || seen.has(root)) return;
    seen.add(root);
    state.root = true;
    let first = root.firstInstance;
    arm(first);
    Object.values(root.instances ?? {}).forEach(arm);
    try {
      Object.defineProperty(root, "firstInstance", {
        configurable: true,
        enumerable: true,
        get: () => first,
        set: (next) => {
          first = next;
          arm(next);
        },
      });
    } catch {}
  };

  const own = Object.getOwnPropertyDescriptor(window, "__STATSIG__");
  if (own && !own.configurable) return watch(window.__STATSIG__);
  let root = window.__STATSIG__;
  watch(root);
  Object.defineProperty(window, "__STATSIG__", {
    configurable: true,
    enumerable: true,
    get: () => root,
    set: (next) => {
      root = next;
      watch(next);
    },
  });
})();
