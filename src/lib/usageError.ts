// 用量查询错误的展示映射(kind → 中文文案 + NTag 颜色)。kind 字面量与后端
// UsageError::kind()(src-tauri/src/usage/mod.rs)一致;未知 kind 回落 other。
// 千问(qianwen-token)缺的不是密钥而是登录 cookie,not_configured 单独分支。
export const ERROR_KIND_META: Record<string, { text: string; type: "error" | "warning" }> = {
  auth: { text: "认证失败，请检查密钥", type: "error" },
  not_configured: { text: "未配置密钥", type: "error" },
  not_subscribed: { text: "未订阅套餐", type: "error" },
  network: { text: "网络异常，稍后自动重试", type: "warning" },
  parse: { text: "响应解析失败", type: "warning" },
  unsupported: { text: "不支持用量查询", type: "error" },
  other: { text: "查询失败", type: "error" },
};

/** kind → 文案/颜色;vendor 参与 not_configured 的凭据类型区分(千问=登录 cookie)。 */
export function errorMeta(kind?: string | null, vendor?: string | null) {
  if (kind === "not_configured" && vendor === "qianwen-token")
    return { text: "请先完成应用内登录", type: "error" } as const;
  return (kind && ERROR_KIND_META[kind]) || ERROR_KIND_META.other;
}
