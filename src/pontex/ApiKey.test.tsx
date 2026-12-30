// 「上线还差一把 Key」：把主流程真的点一遍，每种粘贴错的都说得清。
import { cleanup, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { ApiAsking } from "./api";
import { pickLanguage, reason } from "./i18n";

const back = vi.hoisted(() => ({ asking: null as unknown, calls: [] as string[], fill: [] as unknown[] }));
vi.mock("./api", async (original) => {
  const real = await original<typeof import("./api")>();
  return {
    ...real,
    api: {
      ...real.api,
      apiAsking: async () => {
        if (!back.asking) throw "PROJECT_GONE";
        return back.asking;
      },
      apiFill: async (_: string, name: string, text: string | null) => {
        back.calls.push(`fill:${name}:${text}`);
        const next = back.fill.shift() ?? { sure: true, heard: true, note: null };
        if (typeof next === "string") throw next;
        return next;
      },
      apiLater: async () => void back.calls.push("later"),
      open: async (what: string) => void back.calls.push(`open:${what}`),
    },
  };
});
const { ApiKeyDialog, keyNameOf } = await import("./ApiKey");

const t = pickLanguage("zh");
beforeAll(() => {
  HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) { this.open = true; };
  HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) { this.open = false; };
});
beforeEach(() => { back.calls = []; back.fill = []; });
afterEach(cleanup);

const copied = () => navigator.clipboard.readText();
const show = async (asking: ApiAsking | null = { name: "ERP", replacing: false }) => {
  const user = userEvent.setup();
  const [onClose, onLater] = [vi.fn(), vi.fn()];
  back.asking = asking;
  render(<ApiKeyDialog t={t} id="a1" onClose={onClose} onLater={onLater} />);
  await screen.findByText(!asking ? reason(t, "PROJECT_GONE").split("\n")[1] : asking.replacing ? t.apiChangeTitle("ERP") : t.apiLiveTitle("ERP"));
  return { user, onClose, onLater, press: (name: string | RegExp) => user.click(screen.getByRole("button", { name, hidden: true })) };
};

describe("上线还差一把 Key", () => {
  it("新建、粘贴、完成；说 Agent 会接着做只在它真的在等的时候", async () => {
    const { user, onClose, onLater, press } = await show();
    // Agent 叫出来的窗口：正在打字的人按到回车，什么也不会发生。
    await user.keyboard("{Enter}");
    expect(back.calls).toEqual([]);
    await press(/复制名称，去新建/);
    expect(await copied()).toBe("ERP 上线用");
    expect(back.calls).toEqual(["open:console"]);
    // 已经复制好 Key 又点了一次：不能把 Key 盖掉。
    await navigator.clipboard.writeText("px-copied");
    await press(/再去一次/);
    expect(await copied()).toBe("px-copied");
    await press("粘贴 Key");
    await screen.findByText("Key 可用，已保存");
    await screen.findByText(t.apiSavedHeard);
    expect(back.calls.at(-1)).toBe("fill:ERP 上线用:null");
    await press("完成");
    expect([onClose.mock.calls.length, onLater.mock.calls.length, back.calls.includes("later")]).toEqual([1, 0, false]);
  });

  it("粘错了说清楚，能接着再粘；没人在等就请用户回去说一声；键盘粘贴一样能用", async () => {
    const { user, press } = await show();
    back.fill = ["KEY_STILL_NAME", "KEY_OFFLINE", { sure: false, heard: false, note: "IP_NOT_ALLOWED" }];
    await press("粘贴 Key");
    await screen.findByText("现在复制的是名称，还没复制 Key。");
    await press("粘贴 Key");
    await screen.findByText("没连上 PonteX，Key 还没有保存。");
    expect(screen.queryByText("现在复制的是名称，还没复制 Key。")).toBeNull();
    await navigator.clipboard.writeText("Key 是 px-abc");
    await user.paste();
    await screen.findByText("Key 已保存");
    await screen.findByText(t.apiSavedIp);
    await screen.findByText(t.apiSavedTell(false));
    expect(back.calls.at(-1)).toBe("fill:ERP 上线用:Key 是 px-abc");
  });

  it("Key 设了额度：照样存，但说清用完会停、怎么取消", async () => {
    const { press } = await show();
    back.fill = [{ sure: true, heard: true, note: "KEY_CAPPED:month:200" }];
    await press("粘贴 Key");
    await screen.findByText("Key 可用，已保存");
    await screen.findByText("这把 Key 每月最多用 ◆200，用完程序会停。");
    await screen.findByText("不想让它停，请在控制台取消这个额度，或请管理员取消。");
  });

  it("没有权限：一段话发给管理员，请他不要设额度；不提供用自己的 Key", async () => {
    const { press, onLater } = await show();
    await press(t.apiNoCreate);
    await press("复制这段话");
    expect(await copied()).toContain("名称填「ERP 上线用」\n额度请留空");
    back.fill = ["KEY_NOT_COPIED"];
    await press("粘贴 Key");
    await screen.findByText("收到后先复制，再回来粘贴。");
    expect(screen.queryByText(/我的 Key/)).toBeNull();
    await press("先关掉");
    expect(back.calls.at(-1)).toBe("later");
    expect(onLater).toHaveBeenCalledOnce();
  });

  it("以后再说：马上告诉 Agent，也告诉用户怎么接着来", async () => {
    const { onClose, onLater, press } = await show();
    await press("以后再说");
    expect(back.calls).toEqual(["later"]);
    expect([onClose.mock.calls.length, onLater.mock.calls[0]]).toEqual([1, [{ name: "ERP", replacing: false }]]);
  });

  it("换一把：先说别急着停用原来的；名称带日期，和旧的分得开", async () => {
    const { press } = await show({ name: "ERP", replacing: true });
    await screen.findByText(t.apiChangeLead);
    expect(keyNameOf(t, { name: "ERP", replacing: true }, new Date(2026, 11, 30))).toBe("ERP 上线用 12-30");
    back.fill = [{ sure: true, heard: false, note: null }];
    await press("粘贴 Key");
    await screen.findByText(t.apiSavedTell(true));
  });

  it("项目已经不在了：说一声，关掉时不惊动 Agent", async () => {
    const { press, onClose } = await show(null);
    await press("关闭");
    expect([onClose.mock.calls.length, back.calls.length]).toEqual([1, 0]);
  });
});

describe("说的话", () => {
  it("每种粘贴错的都说人话，中英文都有", () => {
    const codes = ["PROJECT_GONE", "PROJECT_FOLDER_GONE", "ENV_TRACKED", "KEY_STILL_NAME", "KEY_NOT_COPIED", "KEY_IS_ONES", "KEY_CUT", "KEY_IS_ADMIN", "KEY_MANY", "KEY_OFFLINE", "KEY_CAPPED:day:5"];
    for (const lang of ["zh", "en"]) for (const code of codes) expect(reason(pickLanguage(lang), code)).not.toContain("_");
    expect(reason(t, "KEY_LACKS_MODEL:openai/gpt-6-luna")).toContain("用不了 openai/gpt-6-luna");
  });

  it("不出现客户看不懂的词，也不写死是哪个 Agent", () => {
    const said = Object.entries(t).filter(([k]) => k.startsWith("api")).map(([, v]) => (typeof v === "function" ? (v as (...a: unknown[]) => string)("ERP", true) : typeof v === "string" ? v : ""));
    for (const line of said) expect(line).not.toMatch(/环境变量|生产环境|部署|\.env|token|渠道|Codex|Claude|一键|轻松|——/i);
  });
});
