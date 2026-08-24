# 用量错误显示遗留问题修复 — 设计

日期:2026-08-24
状态:已批准
关联:`2026-08-24-usage-error-display-design.md`(主设计的终审遗留项)

## 背景

主设计落地后终审遗留两项:

1. **千问文案误导** — 千问(qianwen-token)未登录时,缺的是登录 cookie,但 `kind=not_configured` 映射为「未配置密钥」,引导用户去改密钥(没用)。
2. **Dashboard 不复用映射** — 配额 chip 查询失败时仍显示写死的「查询失败」,tooltip 是裸英文 detail;且 tooltip 无宽度限制,长 detail(含上游响应体)会撑爆悬浮层。

## 设计

### 1. 新建 `src/lib/usageError.ts`

`ERROR_KIND_META`(六条,文案不变)与 `errorMeta()` 从 `Usage.vue` 迁入,签名加 vendor 参数:

```ts
export function errorMeta(kind?: string | null, vendor?: string | null) {
  if (kind === "not_configured" && vendor === "qianwen-token")
    return { text: "请先完成应用内登录", type: "error" };
  return (kind && ERROR_KIND_META[kind]) || ERROR_KIND_META.other;
}
```

`Usage.vue` 删除本地定义改 import;错误行调用传 `(c.error.kind, c.vendor)`(cards 已带 vendor 字段)。后端零改动。

### 2. Dashboard chip 复用映射

`quotaUtils.ts` `deriveQuotaChips` 失败分支(chip 无 snapshot 时):

- `text` 从写死 `"查询失败"` 改为 `errorMeta(entry.error?.kind, provider.vendor).text`
- `tooltip` 从裸 `entry.error?.detail` 改为 `${文案}\n${detail}`(`detail` 可能 undefined,此时只显示文案)
- `QuotaChip` 接口不变

`Dashboard.vue` 可用额度卡片的 tooltip 内容包一层防溢出:

```vue
<div style="max-width: 360px; word-break: break-all; white-space: pre-line">{{ c.tooltip }}</div>
```

(`white-space: pre-line` 让 tooltip 里的 `\n` 生效;样式与 Usage.vue 错误行 tooltip 一致。)

## 非目标(YAGNI)

- 不改后端(UsageError/序列化/types.ts 均不动)。
- 路由节点徽章(deriveNodeQuota)不加错误展示——维持返回 null 不渲染。
- NEmpty「仅 unsupported 厂商」文案特判不动。
- usage_order 拖拽遗留(隐藏厂商掉出排序,自愈)不动。

## 测试

前端无测试基建;`pnpm exec vue-tsc --noEmit` 过类型即为验收。
