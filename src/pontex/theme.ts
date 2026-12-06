// 外观：跟随系统 / 浅色 / 深色。结果写到 <html data-theme>，样式只看它。
// 选择同时记在本机（localStorage），下次打开在第一帧就是对的颜色，不会先闪一下系统色。

export type Theme = "auto" | "light" | "dark";

const KEY = "px-theme";
const system = window.matchMedia("(prefers-color-scheme: dark)");
let chosen: Theme = remembered();

function remembered(): Theme {
  try {
    const saved = localStorage.getItem(KEY);
    return saved === "light" || saved === "dark" ? saved : "auto";
  } catch {
    return "auto";
  }
}

function paint(smooth: boolean) {
  const root = document.documentElement;
  const next = chosen === "dark" || (chosen === "auto" && system.matches) ? "dark" : "light";
  if (root.dataset.theme === next) return;
  // 换的那一下所有颜色一起渐变，不闪；平时不加，免得拖慢别的动画。
  if (smooth) {
    root.classList.add("theming");
    window.setTimeout(() => root.classList.remove("theming"), 260);
  }
  root.dataset.theme = next;
}

/** 按设置里的选择上色。`null` 是跟随系统。 */
export function applyTheme(pref: "light" | "dark" | null) {
  const next: Theme = pref ?? "auto";
  if (next === chosen) return;
  chosen = next;
  try {
    localStorage.setItem(KEY, next);
  } catch {
    // 存不下也没关系：设置里还有一份，下次打开只是第一帧跟随系统。
  }
  paint(true);
}

system.addEventListener("change", () => paint(true));
paint(false);
