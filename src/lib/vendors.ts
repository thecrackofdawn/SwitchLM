// 厂商判定纯函数（无 Vue / Naive UI 依赖）。从 selectLabel.ts 拆出：
// quotaUtils 与套餐浮窗（独立页面入口，不能把 Naive UI 带进渲染进程）共用这一份。

// 有用量额度标签位置的厂商名单（可显示数值 / 查询失败 / 不支持 占位）。与 vendorOptions
// 有意分开：「其他」是可选项但没有额度可查。须与 src-tauri/src/usage/mod.rs 的
// `usage_provider_for` 保持同步。
const USAGE_SUPPORTED_VENDORS = ["zhipu", "deepseek", "volcengine-agent", "volcengine-coding", "qianwen-token", "opencodego"];
export function isUsageSupportedVendor(vendor?: string | null): boolean {
  return !!vendor && USAGE_SUPPORTED_VENDORS.includes(vendor);
}

// 有后端用量适配器的厂商（真能查到额度）。与上一名单 today 相同但有意分列：
// 将来可能先「支持」后接适配器；有支持无适配器 → 空快照显示「不支持」。
const USAGE_ADAPTER_VENDORS = ["zhipu", "deepseek", "volcengine-agent", "volcengine-coding", "qianwen-token", "opencodego"];
export function hasUsageAdapter(vendor?: string | null): boolean {
  return !!vendor && USAGE_ADAPTER_VENDORS.includes(vendor);
}
