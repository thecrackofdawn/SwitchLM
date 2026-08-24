# 套餐用量错误显示优化 — 设计

日期:2026-08-24
状态:已批准

## 背景与问题

套餐用量页(`Usage.vue`)查询失败时,错误以 `NTag type="error"` 直接渲染后端拼接的原始英文字符串(`UsageEntry.error: Option<String>`),存在:

1. **中英文混杂** — `UsageError` thiserror 文案是英文,火山 `PlanModelError` 是中文。
2. **无分类** — "不支持用量查询"(正常态)与"认证失败"(需用户行动)同样显示红色错误。
3. **可能超长** — `"API error (HTTP {status}): {body}"` 会把上游完整响应体塞进标签。
4. **不可操作** — 用户无法从错误信息得知该做什么。

错误产生链路:`UsageProvider::query` 返回 `Result<UsageSnapshot, UsageError>`(6 变体枚举,`usage/mod.rs`)→ `query_usage`(`commands.rs`)`.to_string()` 压平 → `get_all_usage` 填入 `UsageEntry.error: Option<String>` → 前端红色 NTag 渲染。

## 目标

- 错误按类型(kind)结构化传到前端,前端映射简短中文文案。
- 标签只显示映射后的短中文;原始 detail 放 tooltip 悬浮展示。
- 错误行显示在服务商名下方,单独占一行(现状布局)。
- `unsupported` 类(厂商无用量 API,如自定义 vendor)的卡片整卡从用量页隐藏。

## 非目标(YAGNI)

- 不加"去配置密钥"跳转按钮。
- 不缓存错误、不加错误过渡态(维持每 60s 自动重查现行为)。
- 托盘不改(现状即忽略失败查询,`gather_usage` 只收 `Ok`)。
- 不改 `zhipu.rs` 中未接入调用链的 `ZhipuQuotaResult` 死代码文案。
- 智谱/千问等适配器内部错误文案不改(它们都归入既有 `UsageError` 变体)。

## 设计

### 后端:`UsageError` 结构化透传

`src-tauri/src/usage/mod.rs`:

- `UsageError` 新增 `pub fn kind(&self) -> &'static str` 方法,映射:

  | 变体 | kind |
  |---|---|
  | `AuthFailed(_)` | `"auth"` |
  | `Network(_)` | `"network"` |
  | `Parse(_)` | `"parse"` |
  | `NotConfigured` | `"not_configured"` |
  | `UnsupportedByProvider` | `"unsupported"` |
  | `CodingPlan(_)` | `"other"` |

`src-tauri/src/commands.rs`:

- 新结构:

  ```rust
  #[derive(Clone, Debug, Serialize)]
  pub struct UsageErrorInfo {
      pub kind: String,
      pub detail: String,
  }
  ```

- `query_usage` 返回类型 `Result<UsageSnapshot, String>` → `Result<UsageSnapshot, UsageErrorInfo>`:
  - provider not found(`format!("provider {provider_id} not found")`)→ `UsageErrorInfo { kind: "other", detail: <原文> }`
  - `usage_provider_for` 返回 None(`"服务商 '{vendor}' 不支持用量查询"`)→ `kind: "unsupported"`
  - 适配器 `UsageError` → `UsageErrorInfo { kind: e.kind().into(), detail: e.to_string() }`
- `get_all_usage` 的 `UsageEntry.error` 改为 `Option<UsageErrorInfo>`,失败分支填结构体。
- `get_usage`(单查询命令)返回类型同步改为 `Result<UsageSnapshot, UsageErrorInfo>`。
- 熔断恢复路径 `usage_snapshot_realtime`(`proxy/dispatch.rs`)不受影响——它消费 `Ok` 分支,`Err` 直接 `None`。

### 前端:类型镜像 + 渲染

`src/lib/types.ts`:

```ts
export interface UsageErrorInfo {
  kind: string; // "auth" | "network" | "parse" | "not_configured" | "unsupported" | "other"
  detail: string;
}

export interface UsageEntry {
  provider_id: string;
  snapshot?: UsageSnapshot | null;
  error?: UsageErrorInfo | null;
}
```

`src/lib/commands.ts`:`get_usage` 包装的类型签名同步(无调用方,仅保持镜像一致)。

`src/views/Usage.vue`:

1. **kind → 文案/颜色映射表**(模块级常量):

   | kind | 文案 | NTag type |
   |---|---|---|
   | `auth` | 认证失败,请检查密钥 | `error` |
   | `not_configured` | 未配置密钥 | `error` |
   | `network` | 网络异常,稍后自动重试 | `warning` |
   | `parse` | 响应解析失败 | `warning` |
   | `other` | 查询失败 | `error` |

2. **错误行布局**:标题行(服务商名 + vendor 标签)下方单独一行 `NTag`,文案取映射表,外包 `NTooltip` 悬浮显示 `error.detail` 原文。未映射 kind 落入 `other` 处理。

3. **unsupported 卡片隐藏**:`cards` computed 过滤 `entry.error?.kind === "unsupported"` 的条目,整卡不出(后端仍返回,托盘不受影响;隐藏后不占拖拽排序位)。

### 数据流(改后)

```
适配器 Err(UsageError)
  → query_usage 映射 UsageErrorInfo { kind, detail }
  → get_all_usage 填 UsageEntry.error: Option<UsageErrorInfo>
  → 前端 runtime.usage
  → cards computed: unsupported 过滤;其余生成卡片
  → 模板: 错误行 = 映射文案 NTag + tooltip(detail)
```

## 错误处理

- 后端映射层不改任何错误的产生语义;`CodingPlan` 归 `other` 是因为火山 Soft 错误(套餐层业务错)无独立用户行动。
- 前端对未知 kind 防御性回落 `other`。
- `detail` 可能很长(含上游响应体)——只在 tooltip 出现,不参与布局。

## 测试

- Rust(`#[cfg(test)]` co-located):
  - `usage/mod.rs`:`kind()` 六变体映射断言。
  - `commands.rs`:`query_usage` 对 provider 不存在(→ `other`)、unsupported vendor(→ `unsupported`)、适配器错误(→ 对应 kind)的返回断言;`get_all_usage` 错误路径序列化形状(`kind`/`detail` 字段存在)。
- 前端:无测试基建;`pnpm exec vue-tsc --noEmit` 类型检查通过。

## 涉及文件

| 文件 | 改动 |
|---|---|
| `src-tauri/src/usage/mod.rs` | `UsageError` + `kind()` 方法 |
| `src-tauri/src/commands.rs` | `UsageErrorInfo`、`query_usage`/`get_usage`/`get_all_usage` 返回类型 |
| `src/lib/types.ts` | `UsageErrorInfo`、`UsageEntry.error` 类型 |
| `src/lib/commands.ts` | `get_usage` 签名镜像 |
| `src/views/Usage.vue` | 映射表、错误行、unsupported 过滤 |
