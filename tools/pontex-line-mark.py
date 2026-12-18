"""生成品牌图形的线条版 src/assets/brand/pontex-mark-line.svg（输入 Key 那一屏用）。

- 屋顶、两条腿：各描一条闭合的线（线宽 3，即 88 宽时约 1.4px）。
- 两只手臂：原图里檐的上沿和腿的上沿在腿外角同一点、同一斜率（量过，三位小数都一样），
  所以手臂就取檐上沿从腿外角到尖端的那一段：一条弧线从尖端扫过来，接上腿的上沿，一笔连到底。
  手臂在腿外角和其余的线一样粗，往尖端渐渐收细，保留原图尖角的锋利。
- 为什么不直接描原图：下半是叠着画的两块（腿、檐），叠的地方会多出线；用遮罩藏线又会把线削细、断开；
  檐伸出去的尖角比两倍线宽还窄，描成空心会两根线挤成一团。（实心尖角、空心手臂也都试过，最后选的是这一笔弧线。）

    python3 -m venv /tmp/v && /tmp/v/bin/pip install skia-pathops fonttools
    /tmp/v/bin/python tools/pontex-line-mark.py src/assets/brand/pontex-mark.svg src/assets/brand/pontex-mark-line.svg
"""
import math, re, sys
import pathops
from fontTools.svgLib.path import parse_path
from fontTools.pens.svgPathPen import SVGPathPen
src, out = sys.argv[1], sys.argv[2]
roof_d, legs_d, eaves_d = re.findall(r' d="([^"]+)"', open(src).read())
def P(d):
    p = pathops.Path(); parse_path(d, p.getPen()); return p
def f(v): return ("%.2f" % v).rstrip("0").rstrip(".")
def D(p):
    pen = SVGPathPen(None, ntos=f); p.draw(pen); return pen.getCommands()
def contours(p):
    r = []
    for c in p.contours:
        q = pathops.Path(); c.draw(q.getPen()); r.append(q)
    return r
XL, XR = 18.3537, 162.741          # 腿的外侧边（手臂从这里接出去）
EAVE_L = [(0.3535, 88.358), (16.4157, 83.5638), (34.4516, 80.0063), (53.7939, 77.982)]    # 原图左檐上沿
EAVE_R = [(129.926, 78.1226), (148.772, 80.1689), (166.355, 83.6724), (182.054, 88.358)]  # 原图右檐上沿

def bez(p, t):
    m = 1 - t; return tuple(m**3*p[0][i] + 3*m*m*t*p[1][i] + 3*m*t*t*p[2][i] + t**3*p[3][i] for i in (0, 1))
def tan(p, t):
    m = 1 - t; return tuple(3*(m*m*(p[1][i]-p[0][i]) + 2*m*t*(p[2][i]-p[1][i]) + t*t*(p[3][i]-p[2][i])) for i in (0, 1))
def split(p, t):   # de Casteljau
    L = lambda a, b: tuple(a[i] + (b[i]-a[i])*t for i in (0, 1))
    a, b, c = L(p[0], p[1]), L(p[1], p[2]), L(p[2], p[3]); ab, bc = L(a, b), L(b, c); m = L(ab, bc)
    return [p[0], a, ab, m], [m, bc, c, p[3]]
def at_x(p, x):
    lo, hi = 0.0, 1.0
    for _ in range(60):
        mid = (lo + hi) / 2
        if (bez(p, mid)[0] < x) == (p[0][0] < p[3][0]): lo = mid
        else: hi = mid
    return lo
def arm(c, w0=1.5, w1=0.32, n=48):
    """沿曲线 c（腿外角 → 尖端）画一笔：起点半宽 w0（和线一样粗），收到尖端半宽 w1，尖端略带圆头。"""
    Lp, Rp = [], []
    for k in range(n + 1):
        t = k / n; x, y = bez(c, t); dx, dy = tan(c, t); l = math.hypot(dx, dy); nx, ny = -dy/l, dx/l
        w = w0 - (w0 - w1) * t ** 1.35
        Lp.append((x + nx*w, y + ny*w)); Rp.append((x - nx*w, y - ny*w))
    ex, ey = tan(c, 1); l = math.hypot(ex, ey); tx, ty = bez(c, 1)
    pts = Lp + [(tx + ex/l*w1*.9, ty + ey/l*w1*.9)] + Rp[::-1]
    return "M" + "L".join("%s %s" % (f(x), f(y)) for x, y in pts) + "Z"

armL = split(EAVE_L, at_x(EAVE_L, XL))[0][::-1]    # 左：腿外角 → 尖端
armR = split(EAVE_R, at_x(EAVE_R, XR))[1]          # 右：腿外角 → 尖端
for c, corner in ((armL, (18.3537, 83.6931)), (armR, (162.741, 83.4031))):
    assert math.hypot(c[0][0] - corner[0], c[0][1] - corner[1]) < .02, "手臂没有接在腿外角上"

roof = pathops.op(P(roof_d), pathops.Path(), pathops.PathOp.UNION)
legs = pathops.op(P(legs_d), pathops.Path(), pathops.PathOp.UNION)
lines = [D(c) for c in contours(roof)] + [D(c) for c in contours(legs)]
arms = [arm(armL), arm(armR)]
svg = ['<svg width="183" height="149" viewBox="0 0 183 149" fill="none" xmlns="http://www.w3.org/2000/svg">',
       '<!-- PonteX 图形的线条版，由 tools/pontex-line-mark.py 从 pontex-mark.svg 生成，别手改。line：闭合轮廓（描 3 宽的线）；tip：两只手臂（左、右），接着腿上沿的一笔弧线、往尖端收细；solid：原图的檐，只在图形填满时用。 -->']
for d in lines: svg.append(f'<path data-part="line" d="{d}"/>')
for d in arms: svg.append(f'<path data-part="tip" d="{d}"/>')
svg.append(f'<path data-part="solid" d="{eaves_d}"/>')
svg.append('</svg>')
open(out, "w").write("\n".join(svg) + "\n")
print(len(lines), "outlines,", len(arms), "arms", file=sys.stderr)
