import { describe, expect, it } from "vitest";
import type { Provider, UsageEntry, UsageSnapshot } from "../lib/types";
import { BALANCE_FULL_CNY, floatRows, shortError, stripBars, stripFill, vendorColor } from "./rows";

function provider(id: string, vendor: string, name: string): Provider {
  return { id, vendor, display_name: name };
}
function planSnap(used: number): UsageSnapshot {
  return { billing_model: "plan", unit: "%", tiers: [{ window: "five_hour", used_pct: used }] };
}
function consumptionSnap(remaining: number): UsageSnapshot {
  return { billing_model: "consumption", unit: "CNY", remaining, tiers: [] };
}

describe("floatRows", () => {
  it("remaining 口径：套餐行取剩余裸数值", () => {
    const rows = floatRows([{ provider_id: "p1", snapshot: planSnap(32) }], [provider("p1", "zhipu", "智谱 Pro")], [], "remaining");
    expect(rows).toHaveLength(1);
    expect(rows[0].label).toBe("智谱 Pro");
    expect(rows[0].value).toBe("68%");
    expect(rows[0].status).toBe("ok");
    expect(rows[0].tooltip).toBe("5 小时窗口：剩 68%");
  });

  it("used 口径：套餐行取已用裸数值", () => {
    const rows = floatRows([{ provider_id: "p1", snapshot: planSnap(32) }], [provider("p1", "zhipu", "智谱 Pro")], [], "used");
    expect(rows[0].value).toBe("32%");
    expect(rows[0].tooltip).toBe("5 小时窗口：已用 32%");
  });

  it("按量付费保留 CNY 金额（无口径之分）", () => {
    const ps = [provider("p2", "deepseek", "DS")];
    const usage = [{ provider_id: "p2", snapshot: consumptionSnap(48.77) }];
    expect(floatRows(usage, ps, [], "used")[0].value).toBe("CNY 48.77");
    expect(floatRows(usage, ps, [], "remaining")[0].value).toBe("CNY 48.77");
  });

  it("失败行按 kind 给短词，千问 not_configured 为未登录，未知 kind 为查询失败", () => {
    const ps = [
      provider("a", "zhipu", "A"),
      provider("b", "qianwen-token", "千问"),
      provider("c", "deepseek", "C"),
      provider("d", "volcengine-agent", "D"),
    ];
    const usage: UsageEntry[] = [
      { provider_id: "a", error: { kind: "auth", detail: "密钥不对" } },
      { provider_id: "b", error: { kind: "not_configured", detail: "" } },
      { provider_id: "c", error: { kind: "not_configured", detail: "" } },
      { provider_id: "d", error: { kind: "something_new", detail: "" } },
    ];
    const rows = floatRows(usage, ps, [], "used");
    expect(rows.map((r) => r.value)).toEqual(["认证失败", "未登录", "未配置", "查询失败"]);
    expect(rows.every((r) => r.status === "neutral")).toBe(true);
  });

  it("快照读不出数 → 无数据", () => {
    const empty: UsageSnapshot = { billing_model: "plan", unit: "%", tiers: [] };
    const rows = floatRows([{ provider_id: "a", snapshot: empty }], [provider("a", "zhipu", "A")], [], "used");
    expect(rows[0].value).toBe("无数据");
  });

  it("顺序沿用 usage_order，未列者殿后", () => {
    const ps = [provider("a", "zhipu", "A"), provider("b", "deepseek", "B"), provider("c", "volcengine-agent", "C")];
    const usage: UsageEntry[] = [
      { provider_id: "a", snapshot: planSnap(10) },
      { provider_id: "b", snapshot: consumptionSnap(20) },
      { provider_id: "c", snapshot: planSnap(20) },
    ];
    expect(floatRows(usage, ps, ["c", "a"], "used").map((r) => r.key)).toEqual(["c", "a", "b"]);
  });

  it("空输入返回空数组", () => {
    expect(floatRows([], [provider("a", "zhipu", "A")], [], "used")).toEqual([]);
  });
});

describe("shortError", () => {
  it("覆盖各类 kind", () => {
    expect(shortError("auth", "zhipu")).toBe("认证失败");
    expect(shortError("not_subscribed", "volcengine-agent")).toBe("未订阅");
    expect(shortError("network", "deepseek")).toBe("网络异常");
    expect(shortError("parse", "deepseek")).toBe("解析失败");
    expect(shortError("unsupported", "custom")).toBe("不支持");
    expect(shortError(undefined, "zhipu")).toBe("查询失败");
  });
});

describe("stripFill / vendorColor / stripBars", () => {
  it("套餐剩余比例 = (100 − 已用) / 100（贴边竖条不随口径翻转）", () => {
    expect(stripFill({ provider_id: "p", snapshot: planSnap(32) })).toBeCloseTo(0.68);
    expect(stripFill({ provider_id: "p", snapshot: planSnap(100) })).toBe(0);
  });

  it("按量付费 = 余额 / 100 元，夹在 0..1", () => {
    expect(stripFill({ provider_id: "p", snapshot: consumptionSnap(48.77) })).toBeCloseTo(0.4877);
    expect(stripFill({ provider_id: "p", snapshot: consumptionSnap(BALANCE_FULL_CNY) })).toBe(1);
    expect(stripFill({ provider_id: "p", snapshot: consumptionSnap(150) })).toBe(1);
    expect(stripFill({ provider_id: "p", snapshot: consumptionSnap(-5) })).toBe(0);
  });

  it("无快照 / 读不出数 → null", () => {
    expect(stripFill(undefined)).toBeNull();
    expect(stripFill({ provider_id: "p", error: { kind: "auth", detail: "" } })).toBeNull();
    expect(stripFill({ provider_id: "p", snapshot: { billing_model: "plan", unit: "%", tiers: [] } })).toBeNull();
  });

  it("火山两种 plan 同色，未知厂商为 null", () => {
    expect(vendorColor("volcengine-agent")).toBe("volcengine");
    expect(vendorColor("volcengine-coding")).toBe("volcengine");
    expect(vendorColor("zhipu")).toBe("zhipu");
    expect(vendorColor("custom")).toBeNull();
  });

  it("占位行仍出现在竖线里，fill 为 null", () => {
    const bars = stripBars([{ provider_id: "a", error: { kind: "auth", detail: "" } }], [provider("a", "zhipu", "A")], [], "used");
    expect(bars).toHaveLength(1);
    expect(bars[0].fill).toBeNull();
  });

  it("竖条 tooltip 跟随口径，fill 恒为剩余比例", () => {
    const entry: UsageEntry = { provider_id: "p1", snapshot: planSnap(32) };
    const ps = [provider("p1", "zhipu", "智谱 Pro")];
    const used = stripBars([entry], ps, [], "used")[0];
    const remaining = stripBars([entry], ps, [], "remaining")[0];
    expect(used.tooltip).toBe("5 小时窗口：已用 32%");
    expect(remaining.tooltip).toBe("5 小时窗口：剩 68%");
    expect(used.fill).toBeCloseTo(0.68);
    expect(remaining.fill).toBeCloseTo(0.68);
  });
});
