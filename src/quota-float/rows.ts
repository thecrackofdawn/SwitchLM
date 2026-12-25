// 套餐浮窗的行模型（spec §4）与贴边竖线的取值（§7）。纯函数，无 Vue 依赖。
// 数值口径跟随 settings.plan_usage_display（已用/剩余）；贴边竖条的填充恒为剩余比例
// （一根条同时编码两侧），只有 tooltip 跟随口径。
import type { Provider, UsageEntry } from "../lib/types";
import {
  deriveQuotaChips,
  quotaRemaining,
  quotaValueText,
  type ChipStatus,
  type PlanUsageDisplay,
} from "../lib/quotaUtils";

/** 按量付费竖线满格金额（元）；超出封顶 100%。§7。 */
export const BALANCE_FULL_CNY = 100.0;

export type VendorColor = "zhipu" | "volcengine" | "deepseek" | "qianwen" | "opencode";

const VENDOR_COLOR: Record<string, VendorColor> = {
  zhipu: "zhipu",
  "volcengine-agent": "volcengine",
  "volcengine-coding": "volcengine",
  deepseek: "deepseek",
  "qianwen-token": "qianwen",
  opencodego: "opencode",
};

/** 厂商 → 竖线色键（火山两种 plan 同色）；未知厂商 null。§7。 */
export function vendorColor(vendor?: string | null): VendorColor | null {
  return (vendor && VENDOR_COLOR[vendor]) || null;
}

/** 失败短词（§4 表）；完整原因在悬停提示里。 */
const SHORT_ERROR: Record<string, string> = {
  auth: "认证失败",
  not_configured: "未配置",
  not_subscribed: "未订阅",
  network: "网络异常",
  parse: "解析失败",
  unsupported: "不支持",
  other: "查询失败",
};

export function shortError(kind: string | null | undefined, vendor: string | null | undefined): string {
  if (kind === "not_configured" && vendor === "qianwen-token") return "未登录";
  return (kind && SHORT_ERROR[kind]) || SHORT_ERROR.other;
}

export interface FloatRow {
  key: string;
  label: string;
  /** 数值列：裸数值（"68%" / "CNY 48.77"）或占位短词（"认证失败" / "无数据" / "不支持"）。 */
  value: string;
  status: ChipStatus;
  tooltip: string;
}

function baseRows(usage: UsageEntry[], providers: Provider[], order: string[], display: PlanUsageDisplay) {
  const entryById = new Map(usage.map((e) => [e.provider_id, e]));
  return deriveQuotaChips(usage, providers, order, display).map((chip) => ({
    chip,
    entry: entryById.get(chip.key),
    provider: providers.find((p) => p.id === chip.key),
  }));
}

/** 浮窗完整态的行（§4）：集合、排序、状态、提示全部复用 deriveQuotaChips。 */
export function floatRows(
  usage: UsageEntry[],
  providers: Provider[],
  order: string[],
  display: PlanUsageDisplay,
): FloatRow[] {
  return baseRows(usage, providers, order, display).map(({ chip, entry, provider }) => {
    let value: string;
    if (chip.status !== "neutral") {
      // 能算出数的行：直接从共享口径取裸数值（不再从芯片文案剥前缀）。
      value = (entry?.snapshot && quotaValueText(entry.snapshot, display)) || chip.text;
    } else if (chip.text === "无数据" || chip.text === "不支持") {
      value = chip.text;
    } else if (entry?.error) {
      value = shortError(entry.error.kind, provider?.vendor);
    } else {
      value = chip.text;
    }
    return { key: chip.key, label: chip.label, value, status: chip.status, tooltip: chip.tooltip ?? "" };
  });
}

/** 剩余比例 0..1（§7）：套餐 = 主窗口剩余 % ÷ 100；按量付费 = 余额 ÷ 100 元。算不出 null。 */
export function stripFill(entry: UsageEntry | undefined): number | null {
  const q = quotaRemaining(entry?.snapshot);
  if (!q) return null;
  const denom = q.billing === "consumption" ? BALANCE_FULL_CNY : 100;
  return Math.min(1, Math.max(0, q.remaining / denom));
}

export interface StripBar {
  key: string;
  fill: number | null;
  vendor: VendorColor | null;
  tooltip: string;
}

/** 贴边竖线的条（§7）：一账号一根，顺序同完整态；占位行 fill=null（页面画灰色空框）。
 *  fill 恒为剩余比例（不随口径翻转）；tooltip 随 display 单方向。 */
export function stripBars(
  usage: UsageEntry[],
  providers: Provider[],
  order: string[],
  display: PlanUsageDisplay,
): StripBar[] {
  return baseRows(usage, providers, order, display).map(({ chip, entry, provider }) => ({
    key: chip.key,
    fill: stripFill(entry),
    vendor: vendorColor(provider?.vendor),
    tooltip: chip.tooltip ?? "",
  }));
}
