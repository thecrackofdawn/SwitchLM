import { describe, expect, it } from "vitest";
import type { Provider, UsageEntry, UsageSnapshot } from "./types";
import {
  deriveNodeQuota,
  deriveQuotaChips,
  quotaValueText,
  type PlanUsageDisplay,
} from "./quotaUtils";

function provider(id: string, vendor: string, name: string): Provider {
  return { id, vendor, display_name: name };
}
function planSnap(used: number): UsageSnapshot {
  return { billing_model: "plan", unit: "%", tiers: [{ window: "five_hour", used_pct: used }] };
}
function consumptionSnap(remaining: number): UsageSnapshot {
  return { billing_model: "consumption", unit: "CNY", remaining, tiers: [] };
}

describe("deriveQuotaChips 口径", () => {
  const ps = [provider("p1", "zhipu", "智谱 Pro")];

  it("used：chip 带「已用」前缀，tooltip 单方向只写已用", () => {
    const usage: UsageEntry[] = [{ provider_id: "p1", snapshot: planSnap(50) }];
    const chips = deriveQuotaChips(usage, ps, [], "used");
    expect(chips[0].text).toBe("已用 50%");
    expect(chips[0].tooltip).toBe("5 小时窗口：已用 50%");
    expect(chips[0].status).toBe("ok"); // 状态阈值恒按剩余（剩 50%）算，与口径无关
  });

  it("remaining：chip 带「剩」前缀，tooltip 单方向只写剩余", () => {
    const usage: UsageEntry[] = [{ provider_id: "p1", snapshot: planSnap(50) }];
    const chips = deriveQuotaChips(usage, ps, [], "remaining");
    expect(chips[0].text).toBe("剩 50%");
    expect(chips[0].tooltip).toBe("5 小时窗口：剩 50%");
  });

  it("带重置时间时两口径都保留窗口名与重置字段", () => {
    const snap = planSnap(50);
    snap.tiers![0].reset_at = 1_800_000_000;
    const usage: UsageEntry[] = [{ provider_id: "p1", snapshot: snap }];
    const used = deriveQuotaChips(usage, ps, [], "used")[0].tooltip;
    const remaining = deriveQuotaChips(usage, ps, [], "remaining")[0].tooltip;
    expect(used).toContain("重置于");
    expect(used).not.toContain("剩");
    expect(remaining).toContain("重置于");
    expect(remaining).not.toContain("已用");
  });

  it("按量付费不受口径影响", () => {
    const usage: UsageEntry[] = [{ provider_id: "c1", snapshot: consumptionSnap(48.77) }];
    const cps = [provider("c1", "deepseek", "DS")];
    for (const d of ["used", "remaining"] as PlanUsageDisplay[]) {
      const chips = deriveQuotaChips(usage, cps, [], d);
      expect(chips[0].text).toBe("CNY 48.77");
      expect(chips[0].tooltip).toBe("按量付费余额（耗尽停机）");
    }
  });
});

describe("deriveNodeQuota 口径", () => {
  const p = provider("p1", "zhipu", "智谱 Pro");
  const entry: UsageEntry = { provider_id: "p1", snapshot: planSnap(80) };

  it("node 裸数值随口径翻转", () => {
    expect(deriveNodeQuota(entry, p, "used")!.text).toBe("80%");
    expect(deriveNodeQuota(entry, p, "remaining")!.text).toBe("20%");
  });

  it("tooltip 跟随口径单方向", () => {
    expect(deriveNodeQuota(entry, p, "used")!.tooltip).toBe("5 小时窗口：已用 80%");
    expect(deriveNodeQuota(entry, p, "remaining")!.tooltip).toBe("5 小时窗口：剩 20%");
  });
});

describe("quotaValueText", () => {
  it("套餐：used → 已用数，remaining → 剩余数（供浮窗行直接取裸数值）", () => {
    expect(quotaValueText(planSnap(32), "used")).toBe("32%");
    expect(quotaValueText(planSnap(32), "remaining")).toBe("68%");
  });

  it("按量付费：余额金额，无口径之分", () => {
    expect(quotaValueText(consumptionSnap(48.77), "used")).toBe("CNY 48.77");
    expect(quotaValueText(consumptionSnap(48.77), "remaining")).toBe("CNY 48.77");
  });
});
