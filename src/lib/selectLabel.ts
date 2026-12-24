import { h, type VNodeChild } from "vue";
import { NEllipsis } from "naive-ui";
import type { Provider } from "./types";

/**
 * Wraps a select option's label in naive-ui's NEllipsis: long labels truncate
 * with an ellipsis and reveal the full text on hover. Pass as NSelect's `render-label`
 * so over-long dropdown items show their full name without widening the menu.
 *
 * The hover tooltip is forced onto a single line (white-space: nowrap) so it widens
 * to fit the full text instead of wrapping after a certain length.
 */
export function ellipsisLabel(option: { label?: unknown }): VNodeChild {
  const label = option?.label;
  if (typeof label !== "string") return undefined;
  if (!label) return undefined;
  return h(NEllipsis, null, {
    default: () => label,
    tooltip: () => h("span", { style: { whiteSpace: "nowrap" } }, label),
  });
}

/** Placeholder text shown when a persisted model reference points to a deleted model. */
export const MISSING_MODEL_LABEL = "已删除模型";

/**
 * NSelect `fallback-option` for model-id selectors: when a bound value is absent from
 * `options` (e.g. a legacy dangling `m_xxxxxx` in app_config.json), render a clear warning
 * instead of Naive UI's default `String(value)` which leaks the opaque internal id.
 */
export function missingModelOption(value: string | number) {
  return { label: value === "" ? "" : `${MISSING_MODEL_LABEL}（请重新选择）`, value };
}

// The provider vendor dropdown presets (label/value), shared by Provider.vue and the label
// helpers. This list is a UI concern — which vendors appear as selectable presets — and is
// intentionally independent of usage eligibility (see USAGE_SUPPORTED_VENDORS): the "其他"
// sentinel is a selectable preset but is NOT usage-eligible. Vendors not listed here can still
// be typed in via the NSelect `tag` mode (free-text; inference only).
// OTHER_VENDOR is the sentinel value for a user-defined ("其他") provider.
export const OTHER_VENDOR = "other";

export const vendorOptions = [
  { label: "智谱", value: "zhipu" },
  { label: "DeepSeek", value: "deepseek" },
  { label: "火山 · agent plan", value: "volcengine-agent" },
  { label: "火山 · coding plan", value: "volcengine-coding" },
  { label: "千问 · token plan", value: "qianwen-token" },
  { label: "OpenCode", value: "opencodego" },
  { label: "其他", value: OTHER_VENDOR },
];

// Display label for a vendor value, falling back to the raw value when unknown.
export function vendorLabel(vendor: string): string {
  return vendorOptions.find((o) => o.value === vendor)?.label ?? vendor;
}

// Label for a provider/account wherever a model is shown bound to one: the account name only.
// A model is always displayed next to the account it belongs to, so the account name is the
// disambiguator — the vendor is NOT appended (it stays visible as a tag in the Provider list
// and 套餐用量). Avoids e.g. "百炼 · token plan（千问 · token plan）".
export function providerLabel(p: Provider): string {
  return p.display_name;
}

// 厂商判定已拆到 vendors.ts（浮窗独立入口不能引本文件，免得带上 Naive UI）；
// 这里保留导出，其它引用不动。
export { isUsageSupportedVendor, hasUsageAdapter } from "./vendors";
