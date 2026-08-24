# 用量错误显示遗留问题修复 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 错误 kind→文案映射抽到共享模块并加千问登录文案分支;Dashboard 配额 chip 复用该映射并给 tooltip 防溢出。

**Architecture:** 新建 `src/lib/usageError.ts`(`ERROR_KIND_META` + `errorMeta(kind, vendor)`),`Usage.vue` 改 import 并传 vendor;`quotaUtils.ts` 失败分支的 chip text/tooltip 改用 `errorMeta`;`Dashboard.vue` tooltip 包防溢出 div。后端零改动。

**Tech Stack:** Vue 3 `<script setup>` + TS / pnpm + vue-tsc(纯前端,无后端改动)

**Spec:** `docs/superpowers/specs/2026-08-24-usage-error-leftovers-design.md`

## Global Constraints

- 提交信息**禁止** `Co-Authored-By` 尾注/AI 署名(CLAUDE.md)。
- 前端包管理器是 **pnpm**;类型检查用 `pnpm exec vue-tsc --noEmit`。
- UI 文案中文。
- 后端(usage 枚举、序列化、`types.ts`)零改动。
- 验收门槛是类型检查过(前端无测试基建);两个任务各自的 `pnpm exec vue-tsc --noEmit` 必须 exit 0。

---

### Task 1: 共享模块 `usageError.ts` + Usage.vue 接入 + 千问文案

**Files:**
- Create: `src/lib/usageError.ts`
- Modify: `src/views/Usage.vue`(L40-51 本地定义删除;L287-292 错误行调用传 vendor)

**Interfaces:**
- Consumes: `Usage.vue` 现有 `ERROR_KIND_META`(L41-48)与 `errorMeta()`(L49-51);`UsageCard.vendor: string | null`(cards computed 已产出)
- Produces(供 Task 2 消费):
  ```ts
  // src/lib/usageError.ts
  export const ERROR_KIND_META: Record<string, { text: string; type: "error" | "warning" }>;
  export function errorMeta(kind?: string | null, vendor?: string | null): { text: string; type: "error" | "warning" };
  ```

- [ ] **Step 1: Create `src/lib/usageError.ts`**

文件头注释风格模仿 `quotaUtils.ts`(中文说明 + 简短行注释):

```ts
// 用量查询错误的展示映射(kind → 中文文案 + NTag 颜色)。kind 字面量与后端
// UsageError::kind()(src-tauri/src/usage/mod.rs)一致;未知 kind 回落 other。
// 千问(qianwen-token)缺的不是密钥而是登录 cookie,not_configured 单独分支。
export const ERROR_KIND_META: Record<string, { text: string; type: "error" | "warning" }> = {
  auth: { text: "认证失败，请检查密钥", type: "error" },
  not_configured: { text: "未配置密钥", type: "error" },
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
```

注:文案六条与 Usage.vue 现状逐字一致(迁移非改写);千问分支文案「请先完成应用内登录」。

- [ ] **Step 2: Usage.vue 删除本地定义,改 import**

L40-51 的 `ERROR_KIND_META` + `errorMeta` 整块删除;script 顶部(现有 `../lib/*` import 一带)加:

```ts
import { errorMeta } from "../lib/usageError";
```

- [ ] **Step 3: Usage.vue 错误行调用传 vendor**

L287-292 错误行 NTooltip 的 trigger 改为传 vendor:

```vue
<NTooltip v-if="c.error" placement="top">
  <template #trigger>
                <NTag :type="errorMeta(c.error.kind, c.vendor).type" size="small">{{ errorMeta(c.error.kind, c.vendor).text }}</NTag>
              </template>
              <div style="max-width: 360px; word-break: break-all">{{ c.error.detail }}</div>
            </NTooltip>
```

(仅两处 `errorMeta(...)` 调用加第二参 `c.vendor`;其余不动。)

- [ ] **Step 4: Type-check**

Run: `pnpm exec vue-tsc --noEmit`
Expected: exit 0

- [ ] **Step 5: Commit**

```bash
git add src/lib/usageError.ts src/views/Usage.vue
git commit -m "refactor(usage): 错误 kind 映射抽到 lib/usageError.ts,千问 not_configured 提示登录"
```

---

### Task 2: Dashboard chip 复用映射 + tooltip 防溢出

**Files:**
- Modify: `src/lib/quotaUtils.ts`(L1 import;L136-148 失败分支)
- Modify: `src/views/Dashboard.vue`(L241 tooltip 内容包防溢出 div)

**Interfaces:**
- Consumes: Task 1 的 `errorMeta(kind?, vendor?)`(from `./usageError`);现有 `hasUsageAdapter`、`QuotaChip`
- Produces: 无下游依赖(叶子 UI 改动)

- [ ] **Step 1: quotaUtils.ts import errorMeta**

L2 现有 import 行后加(或并入新行,保持文件风格):

```ts
import { errorMeta } from "./usageError";
```

- [ ] **Step 2: 改写失败分支**

L136-148 整块替换为:

```ts
    // No snapshot: an adapted vendor's query actually failed → kind 映射文案
    // (认证失败/网络异常/未配置密钥/千问未登录…); a known vendor without an
    // adapter → "不支持". Both render a neutral placeholder chip.
    if (!snap) {
      const supported = hasUsageAdapter(provider.vendor);
      const meta = errorMeta(entry.error?.kind, provider.vendor);
      chips.push({
        key: entry.provider_id,
        label,
        text: supported ? meta.text : "不支持",
        tooltip: supported
          ? entry.error?.detail
            ? `${meta.text}\n${entry.error.detail}`
            : meta.text
          : "该服务商暂不支持用量查询",
        status: "neutral",
      });
      continue;
    }
```

(行为变化:chip 文本从写死「查询失败」变为映射文案;tooltip 变为「文案\n detail」,detail 缺失只显示文案;不支持分支文案不变。)

- [ ] **Step 3: Dashboard.vue tooltip 防溢出**

L241 的裸插值 `{{ c.tooltip }}` 改为:

```vue
          <div style="max-width: 360px; word-break: break-all; white-space: pre-line">{{ c.tooltip }}</div>
```

注:此改动作用于该 NTooltip 的所有 chip(成功态 tooltip 如「5 小时窗口:可用 90%(已用 10%)…」也经此 div 渲染——这些短文本在 360px 内单行,`pre-line` 不含 `\n` 不换行,行为不变)。

- [ ] **Step 4: Type-check**

Run: `pnpm exec vue-tsc --noEmit`
Expected: exit 0

- [ ] **Step 5: Commit**

```bash
git add src/lib/quotaUtils.ts src/views/Dashboard.vue
git commit -m "feat(usage): Dashboard 配额 chip 复用 kind 映射文案,tooltip 防溢出"
```

---

## Self-Review 结论

- **Spec 覆盖**:usageError.ts 新建+vendor 分支(Task 1)、Usage.vue 接入(Task 1)、quotaUtils text/tooltip 改造(Task 2)、Dashboard 防溢出 div(Task 2)、非目标(后端/节点徽章/NEmpty/usage_order 均未触碰)。验收门槛 vue-tsc 两任务各含。
- **占位符扫描**:无;所有步骤含完整代码。
- **类型一致性**:`errorMeta(kind?: string | null, vendor?: string | null)` 在 Task 1 定义、Task 2 以 `(entry.error?.kind, provider.vendor)` 调用一致;`ERROR_KIND_META` 六键与现网逐字一致。
