import { useId } from "react";
import lineMarkSvg from "@/assets/brand/pontex-mark-line.svg?raw";

/**
 * 第一次见面的一屏：背后一大片淡淡的光，前面是线条画的品牌图形（空心，像桥的图纸）。
 * 线和光同一组颜色（左蓝、中紫、右粉），像是光勾出来的。进场时线描一遍；Key 通过的一瞬间图形填满（桥接通了）。
 * 光只用在「见面」的时候：输入 Key 页，和软件刚打开、内容还没到的那一下（启动画面）。其余页面保持安静。纯装饰，读屏跳过。
 */
export function KeyHero() {
  return (
    <div className="key-hero" aria-hidden>
      <span className="key-light" />
      <LineMark />
    </div>
  );
}

/** 线条版品牌图形的各段（pontex-mark-line.svg）：line 是要描的闭合轮廓（屋顶、两条腿），
 *  tip 是两只手臂（左、右），solid 是原图的檐，只在图形填满时用。 */
const PARTS = [...lineMarkSvg.matchAll(/data-part="(\w+)" d="([^"]+)"/g)].map((m) => ({ kind: m[1], d: m[2] }));
const partsOf = (kind: string) => PARTS.filter((p) => p.kind === kind).map((p) => p.d);
const OUTLINES = partsOf("line");
const ARMS = partsOf("tip");
const SOLID = [...OUTLINES, ...partsOf("solid")];

/**
 * 线条版的品牌图形（由 tools/pontex-line-mark.py 从原图算出来，不是机械描边）：
 * - 屋顶、两条腿各是一条闭合的线，处处一样粗、没有断口；
 * - 两只手臂各是一笔弧线：原图里檐的上沿和腿的上沿在腿外角同一点、同一斜率，所以手臂就是腿上沿往外延伸的那段，
 *   从尖端一路扫到腿内侧的弯钩，一条线连到底；在腿外角和其余的线一样粗，往尖端收细；
 * - 进场：线描一遍，两只手臂随后从腿外角向外伸出；Key 通过：填满，和原图一模一样。
 * 只有描线那一秒用虚线技巧，描完就是一整条实线。
 */
function LineMark() {
  const id = useId().replace(/:/g, "");
  const ink = `url(#${id}g)`;
  return (
    <svg className="key-line" viewBox="-3 -3 189 155">
      <defs>
        <linearGradient id={`${id}g`} gradientUnits="userSpaceOnUse" x1="0" y1="20" x2="183" y2="130">
          <stop offset="0" className="kl-1" />
          <stop offset=".5" className="kl-2" />
          <stop offset="1" className="kl-3" />
        </linearGradient>
      </defs>
      <g className="kl-fill" fill={ink}>
        {SOLID.map((d) => <path key={d} d={d} />)}
      </g>
      <g className="kl-stroke" fill="none" stroke={ink} strokeLinejoin="round">
        {OUTLINES.map((d) => <path key={d} d={d} pathLength={1} />)}
      </g>
      <g fill={ink}>
        {ARMS.map((d, i) => <path key={d} className={i < ARMS.length / 2 ? "kl-arm kl-arm-l" : "kl-arm kl-arm-r"} d={d} />)}
      </g>
    </svg>
  );
}

