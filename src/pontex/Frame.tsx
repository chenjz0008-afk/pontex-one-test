import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { api, onFocused, onMaximized, onSnap } from "./api";
import type { T } from "./i18n";

export const isWindows = navigator.userAgent.includes("Windows");

/** 图标用系统字体里的窗口按钮字形：Windows 11 是 Segoe Fluent Icons，Windows 10 是 Segoe MDL2 Assets（同一组码位）。 */
const GLYPH = { minimize: "\uE921", maximize: "\uE922", restore: "\uE923", close: "\uE8BB" };

/**
 * Windows：顶栏就是标题栏，右端是最小化 / 最大化 / 关闭，尺寸、字形、配色照 Windows 11。
 * 最大化按钮上盖着一块原生分屏区（frame.rs）：鼠标停上去 Windows 11 弹出分屏菜单，点击由系统处理；
 * 鼠标被它接走，网页看不到悬停，悬停和按下由它转告。键盘照常：Tab 到按钮按回车。
 */
export function CaptionButtons({ t }: { t: T }) {
  const [maximized, setMaximized] = useState(false);
  const [focused, setFocused] = useState(true);
  const [snap, setSnap] = useState<"" | "hover" | "down">("");
  const zone = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    let live = true;
    api.window("state").then((value) => live && setMaximized(value), () => {});
    const offs = [
      onMaximized(setMaximized),
      onFocused(setFocused),
      onSnap((what) => setSnap(what === "down" ? "down" : what === "leave" ? "" : "hover")),
    ];
    return () => {
      live = false;
      for (const off of offs) void off.then((stop) => stop());
    };
  }, []);

  // 分屏区跟着最大化按钮：窗口一变大小就重新量。
  useLayoutEffect(() => {
    const button = zone.current;
    if (!button) return;
    let frame = 0;
    const sync = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(() => {
        const box = button.getBoundingClientRect();
        api.snapZone(box.left, box.top, box.width, box.height).catch(() => {});
      });
    };
    sync();
    const watch = new ResizeObserver(sync);
    watch.observe(button);
    window.addEventListener("resize", sync);
    return () => {
      cancelAnimationFrame(frame);
      watch.disconnect();
      window.removeEventListener("resize", sync);
      api.snapZone(0, 0, 0, 0).catch(() => {});
    };
  }, []);

  const act = (action: "minimize" | "maximize" | "close") => () => {
    api.window(action).then((value) => setMaximized(value), () => {});
  };
  const sizeLabel = maximized ? t.winRestore : t.winMaximize;

  return (
    <div className={focused ? "caps" : "caps off"}>
      <button type="button" aria-label={t.winMinimize} title={t.winMinimize} onClick={act("minimize")}>
        <span aria-hidden>{GLYPH.minimize}</span>
      </button>
      {/* 鼠标点击由分屏区交给系统；只有键盘（或分屏区没建起来时的鼠标）会走到 onClick。 */}
      <button ref={zone} type="button" className={snap || undefined} aria-label={sizeLabel} onClick={act("maximize")}>
        <span aria-hidden>{maximized ? GLYPH.restore : GLYPH.maximize}</span>
      </button>
      <button type="button" className="close" aria-label={t.winClose} title={t.winClose} onClick={act("close")}>
        <span aria-hidden>{GLYPH.close}</span>
      </button>
    </div>
  );
}
