# SwitchLM opencodego 厂商支持 + 忠实转发层 设计 spec

- 日期：2026-12-21
- 状态：待评审
- 调研依据：`dev-reference/opencodego-cc-analysis.md`（全部事实带证据等级标注【实测】/【文档】/【逆向】/【第三方】/【推断】，本文不重复论证，只引用结论）
- 关联既有 spec：`2026-07-27-switchlm-llm-proxy-design.md` §3.1（请求流水线 ④"构建"）、§3.4、§3.5（流边界）、§8（错误分类）

## 1. 背景与动机

新增厂商 `opencodego`（OpenCode Console 的 Go 订阅，`https://opencode.ai/inference/go`）。
接入调研发现两个超出"加厂商常规改动"的事实：

1. **Go 端点强制 `x-opencode-session` 头**：缺头的 POST 一律 `400 MissingSessionID`，且检查
   **先于鉴权**（无凭据探针实测，2026-12-21）。SwitchLM 出站请求当前只发 `bearer_auth` +
   `content-type`，客户端头（包括 CC 的原生会话头 `X-Claude-Code-Session-Id`）全部丢弃——
   不改转发层，opencodego 的所有转发必然 400。
2. **丢特征头有真实经济后果的机制**：CC 的 `anthropic-beta` 承载缓存 TTL（`extended-cache-ttl`）、
   服务端上下文编辑（`context-management`，直接影响 input 计费）、1M 上下文门控等；
   CC 还读取响应侧 `anthropic-ratelimit-*` 头做预算显示。这些头当前同样被丢弃。

第 2 点促使转发层从"头全丢"改为**忠实转发原则**（中转默认还原原始请求，只动必须动的），
第 1 点是它的最小强制情形。两项工作合为一个 spec。

## 2. 目标 / 非目标

**目标**

- G1 转发层：客户端请求头默认端到端转发（原值、多值不合并），只替换鉴权、剥离逐跳头；
  上游响应头对称转发回客户端。
- G2 转发层：opencodego 跳的会话头保证存在（客户端已带则不重复注入）。
- G3 接入：opencodego 厂商完整可用——转发（双协议边）、用量三窗口显示、限流 fallback、
  模型目录、连接测试与模型发现。
- G4 现有四个 vendor（智谱/火山/DeepSeek/百炼）行为只发生"恢复与 CC 直连的等价性"这一种变化，
  无其他语义改变。

**非目标**

- 不做全量头转发的精细化策略（重写/删除规则 UI）。
- 不实现 Go 的 `window_inactive`（keeper 的 vendor 扩展点，v1 保持 `None`）。
- 不做 PAYG 余额用量显示（无对应 API；usage 端点仅 Go）。
- 不接 `x-opencode-plugin` 标识头（CLI 专用，CC 直连不发送）。

## 3. 转发层设计（忠实转发）

### 3.1 原则

中转默认还原原始请求：**除非有必须改动的理由，头保持原样**——值与多值（不合并）逐字保真；
头名经 `http` crate 解析后为小写（HTTP/1.1 合法、HTTP/2 强制），承诺语义保真而非字节保真。
"必须改动"清单是穷尽的，新增任何条目需要在 spec 层论证。

### 3.2 请求侧

出站请求 = 客户端过滤头为基础，叠加每跳覆盖：

| 处理 | 头 | 必须改动的理由 |
|---|---|---|
| **替换** | `authorization`、`x-api-key` | 鉴权是中转职责。剥离客户端的两个鉴权头后，出站**统一写 `Authorization: Bearer <本跳 key>`**——现状行为，已对 4 个 vendor 生产可用、opencodego 官方文档明确 Bearer；需要 `x-api-key` 的厂商留作未来 per-vendor 扩展 |
| **剥离** | `host`、`content-length` | 指向 localhost:6950；reqwest 按 URL/body 自动生成正确值 |
| **剥离** | `content-encoding`（请求侧） | 所有出站路径的 body 都经 `serde_json` 解析后重序列化（明文 JSON），原编码声明必然失实；且 gzip body 在 dispatch 入口 `from_slice` 即解析失败，到不了出站 |
| **覆写** | `accept-encoding: identity` | 传输协商头（逐跳级）。不覆写时上游可任选压缩（无头 = 无偏好），而流式首事件窥探（rate-limit 检测）、error_adapter 关键字扫描、translate 路径 JSON 解析都要求明文 body——压缩体让 resilience 机制静默失效。显式 identity 比剥离后裸发更确定（RFC 7231：无头时服务端可任选） |
| **剥离** | `connection`、`keep-alive`、`transfer-encoding`、`te`、`trailer`、`upgrade`、`expect`、`proxy-authorization`、`proxy-authenticate` + **`connection` 值动态列出的头名** | RFC 7230 §6.1 逐跳头；`Connection: foo, bar` 中列出的头同样逐跳，过滤逻辑须解析其逗号分隔值动态加入本请求的剥离集合（请求侧与响应侧都做） |

其余全部原样转发（`anthropic-beta`、`anthropic-version`、`user-agent`、`accept`、
`x-claude-code-*`、客户端自定义头）。安全性依据：转发集 ⊆ CC 直连同一厂商时本就发送的集合
（智谱/火山等的官方 CC 接入即 `ANTHROPIC_BASE_URL` 直指其端点）。

- **统一应用于全部四个出站路径**（anthropic passthrough、openai passthrough、translate 两个方向、
  含流式）。translate 路径上 anthropic 特征头对 OpenAI 兼容上游是惰性的（被忽略），
  统一规则换取单一心智模型。
- 结构落地：两个边处理器提取 `HeaderMap` → 过滤（上表）→ 随 body 传入 `dispatch`（签名新增
  过滤头参数）→ 每跳出站构建器统一使用。`content-type` 保留客户端原值，缺失时兜底
  `application/json`（重序列化 body 恒为 JSON，语义一致）。

### 3.3 响应侧

上游响应头对称转发回客户端，剥离清单：

- 逐跳头（同 RFC 列表，含 `connection` 值动态列出的头名）；
- `content-length`：非流式路径 body 被 buffer 后重发、流式路径按 chunk 重流，长度由 axum/reqwest 生成；
- 其余全部转发，**包括 `content-encoding`**：出站已强制 `accept-encoding: identity`（§3.2），
  正常情况下响应无编码；若上游违反 identity 仍返回编码体，字节照原样透传并如实携带编码头
  （passthrough 路径字节级一致；translate/扫描路径此时会解析失败并报错，属于上游违反协议，
  透传错误可见优于静默错译）。该行为依赖"reqwest 无自动解压 feature"前提（本仓
  `default-features = false`，仅 `json/stream/rustls-tls`），实现时用 wiremock 压缩响应测试锁定；
  若未来启用自动解压 feature，此条必须随动改为剥离（对应测试会先红）。

收益实例：CC 读取 `anthropic-ratelimit-*` 响应头做预算显示，恢复后与直连行为一致。

### 3.4 opencodego 会话头注入（唯一的"加"操作）

对 vendor == `opencodego` 的每一跳出站请求，保证存在会话头：

1. 过滤后的客户端头已含任一：`x-opencode-session` / `x-claude-code-session-id` / `x-session-id`
   → 不附加。三种头单独携带均实测通过会话门（各返回 401 鉴权错误而非 400 MissingSessionID，
   【实测 2026-12-21】）；
2. 未含 → 附加 `x-opencode-session: switchlm-<hash16>`，其中 hash16 = SHA-256 前 16 hex，
   输入为 dispatch 内 `req`（serde_json::Value）序列化后的 `{system, messages[0]}` 定形结构
   （serde_json 默认 BTreeMap，序列化顺序在构建内确定）。**稳定性要求是"同边同对话稳定"**：
   同一对话恒走同一协议边、body 形状一致；不要求跨协议边哈希相等。SHA-256 对首条消息全量
   计算的 CPU 开销在亚毫秒级（网络往返占绝对大头），不做截断（YAGNI）。
   compaction 重写首条消息时会话 id 变更一次，可接受——system 前缀仍共享缓存；
3. 请求无 messages 且无 system（理论边界）→ 常量 `switchlm-anon`（保 enforcement 不 400；
   社区实测常量值可用【第三方】）。会话头值域无已知限制：任意非空 ASCII 均通过探针
   （`switchlm-` + 16 hex = 25 字符）。

其他 vendor 永不附加任何头。GET 请求（模型发现/用量）不注入（enforcement 只查 POST【实测】）。

### 3.5 请求体兼容改写：MCP 块压平

§3.1–3.2 只约束请求头；请求体默认同样原样转发（每跳只改 `model` / `stream`、剥 `safeguards`、
流式 OpenAI 路径注入 `stream_options`）。本节是请求体侧新增的"必须改动"条目，按 §3.1 的
要求在此论证。

**问题**：Claude Code 会把 MCP 工具调用以 `mcp_tool_use` / `mcp_tool_result` 块回放进
`messages` 历史（智谱的 Anthropic 端点会产出并接受这两种块）。会话一旦带着这种历史从智谱
切到、或因额度耗尽回落到不认识这两种块的厂商，每一轮都被整个拒绝，直到 compact 或新开会话。

**证据**【实测 2026-12-24，最小请求体，Anthropic 边】：

| vendor | 带 `mcp_*` 块的历史 | 同体换成 `tool_use` / `tool_result` |
|---|---|---|
| `opencodego` | 400。deepseek 系：`content type mcp_tool_use requires a native Anthropic Messages target`（网关翻译层）；claude / qwen / minimax 系过了网关后被各自上游拒。8 个模型全拒 | 200 |
| `deepseek`（自家 `/anthropic`） | 422 `unknown variant mcp_tool_use` | 200 |
| `zhipu` | 200（同一段带块历史 129 次请求全 200） | — |

**规则**：仅当本跳 vendor 在 `proxy/mcp_flatten.rs` 的 `vendor_rejects_mcp_blocks` 名单内
（`opencodego`、`deepseek`），且请求体 `messages[*].content[*]` 确实含这两种块时，在**副本**上
把每个块原位替换成一个 `text` 块（字段缺失则省略对应片段）：

- `mcp_tool_use` → `[MCP tool call] server=<server_name> name=<name> id=<id>` + 换行 + `input=<参数 JSON>`
- `mcp_tool_result` → `[MCP tool result] id=<tool_use_id>[ is_error=true]` + 换行 + 返回内容
  （content 是块数组时 text 块取文本、其余块整块序列化成一行，逐行拼接）

其余块、顺序、消息角色、顶层字段一律不动。

**为什么是 text 而不是 `tool_use` / `tool_result`**：CC 回放的真实形状里 `mcp_tool_result` 与
`mcp_tool_use` 同处一条 assistant 消息、与 thinking 块交错，且工具通常已不在 `tools` 声明里。
改成结构化工具块需要重排消息，并会触发工具配对 / thinking 签名校验；text 在任何位置都合法。
代价是模型看到的是纯文本而非结构化调用——对已执行完的历史只是上下文。

**与忠实转发的关系**：

- 入站 `req` 只读、永不被改写。回退链每一跳按该跳 vendor 各自决定；回落到智谱等支持厂商时
  发出的仍是原始块，提示词缓存前缀不受影响。
- 未命中（vendor 不在名单、或请求不含 MCP 块）时不产生副本，请求体与改前一致。
- 该跳的全部出站路径（Anthropic 透传的流式 / 非流式、Anthropic→OpenAI 翻译的流式 / 非流式）
  共用同一份归一化后的请求体；翻译路径由此从"静默丢弃 MCP 块"变为"以文本保留"。
- 只看 `messages[*].content[*]` 这一层，不深入 `tool_result.content` 等嵌套数组（CC 回放形状
  里不出现）。
- 入站请求记录（request_log）仍是原始请求；命中时记一条 info `mcp blocks flattened to text`
  （req id、vendor / 上游模型名、块数，不记内容）。

**名单准入**：新增 vendor 前必须先用最小请求体实测其 Anthropic 端点确实拒绝（流程见
`dev-reference/adding-a-provider.md` 条件改动项 F）。对支持这两种块的厂商登记，等于无故改动
一个能正常工作的请求。

## 4. opencodego 接入设计

### 4.1 vendor 注册与默认值

- slug：`opencodego`；前端标签 `OpenCode`。
- `vendorDefaults`（Go 订阅为默认，PAYG 用户手改 base_url，同一 vendor 不分流）：
  - `openai_base_url: https://opencode.ai/inference/go/openai/v1`
  - `anthropic_base_url: https://opencode.ai/inference/go/anthropic`
- `join_url` 拼接与官方文档完全吻合（anthropic + `/v1/messages`、openai + `/chat/completions`）。
- 模型发现走通用 `GET {openai_base_url}/models`（实测 200 免鉴权）；连接测试同路径，零后端改动。

### 4.2 用量适配器（`usage/opencodego.rs`）

- `GET {scheme}://{host}/inference/go/v1/usage`，Bearer 推理 key（host 从 base_url 推导，
  仿 DeepSeek `balance_url`）。无 AKSK。
- **PAYG 守卫**：base_url 不含 `/inference/go`（用户手改为 PAYG 端点）→ 直接返回
  `NotConfigured`（用量页显示 N/A），不盲拼 Go usage 端点（否则 PAYG key 必然
  403 EntitlementError 误报为鉴权失败）。
- 解析 `usage.rolling/weekly/monthly` → `QuotaTier`（name 依次 `five_hour`/`weekly_limit`/`monthly`，
  `utilization` = percent，`resets_at` = resetsAt 经 `iso_to_epoch_secs`），复用
  `snapshot_from_tiers`（首层 = five_hour 驱动 breaker `recover_at`），`billing_model: "plan"`。
- 错误：401/403 → `AuthFailed`；其余非 2xx → `Network`；坏 JSON → `Parse`。
- `status: "rate-limited"` 不特殊处理（percent=100 已表达耗尽）。
- `usage_provider_for` 注册 `"opencodego"`。

### 4.3 error_adapter

- opencodego 分支：HTTP 402 → RateLimited（同 DeepSeek 402 的"余额耗尽该切走"语义）；
  body（两种信封都扫）命中 `EntitlementError` → RateLimited（key 无法服务，切 fallback 合理）。
- `MissingSessionID`（400）**不**归限流：透传直显（出现即为我方注入缺陷，不应熔断）。
- 429 / 关键字兜底沿用通用逻辑。5xx 透传（主 spec §8）。

### 4.4 catalog

- `provider_desc.json` 加 `provider_id: "opencodego"` 条目：调研文档 §7 的 32 个 chat 模型全量，
  每条含 `upstream_model_id` + `context_size` + `output_size`（现有结构双字段均支持，值为 API
  字面值，混合进制照存，不做换算）。值为绝对 token 数，「识别上下文大小」显示与
  `classify_fallback` 容量比较均为同一量纲，混合进制不影响 UI 或比较正确性。
- `catalog.rs` 守护断言抽查代表模型（glm-5.3 / kimi-k3 / deepseek-v4.1-flash）。

### 4.5 前端

- `selectLabel.ts` `vendorOptions` 加 `{ label: "OpenCode", value: "opencodego" }`；
- `Provider.vue` `vendorDefaults` 加上述双端点；
- `types.rs` 已知 vendor 文档注释更新。

## 5. 数据流示例（评审用）

CC → SwitchLM `POST /v1/messages`（头：`authorization: Bearer sk-local`、`anthropic-version`、
`anthropic-beta: claude-code-20250219,…`、`x-claude-code-session-id: abc`、`user-agent`、
`content-type`、`content-length`）→ opencodego 跳：

```
出站 = anthropic-version ✓ 原样
     + anthropic-beta ✓ 原样
     + x-claude-code-session-id ✓ 原样（命中注入规则 1，不加 x-opencode-session；实测该头过会话门）
     + user-agent / accept / content-type ✓ 原样
     + accept-encoding: identity        （覆写——保 resilience 机制见明文 body）
     + authorization = Bearer oc_sk_…   （替换）
     − host / content-length / content-encoding / connection 及其动态列表…（剥离）
```

上游 200（SSE）→ 响应头：`content-type`、`anthropic-ratelimit-*`、`request-id` ✓ 转发回客户端；
`transfer-encoding`、`content-length` 剥离。

## 6. 测试策略

- **转发层（wiremock，核心资产）**：
  - 请求侧：值/多值逐字保真（头名小写、语义保真）；auth 替换；剥离矩阵——静态逐跳头 +
    `connection` 动态列表（请求、响应两侧）+ 请求侧 `content-encoding` + `accept-encoding`
    覆写 identity；translate 路径同样转发；
  - 会话头：opencodego 缺头注入（值稳定、同对话相同）/ 三种客户端会话头任一存在时不附加 /
    其他 vendor 不附加；
  - 响应侧：`anthropic-ratelimit-*`/`request-id` 转发；`transfer-encoding`/`content-length` 剥离；
    gzip `content-encoding` 透传（锁定"无自动解压"前提）；
  - 回归：现有 dispatch/edge 测试全绿（行为变化 = 多了头，断言不冲突）。
- **用量适配器**：正常三窗口 / rate-limited / 401 / 403 EntitlementError / 坏 JSON / URL 推导 /
  base_url 非 Go 端点 → `NotConfigured`。
- **error_adapter**：402 → fallback；`EntitlementError` 两种信封 → fallback；`MissingSessionID` 透传。
- **catalog**：`cargo test --lib config::catalog`；前端 `pnpm exec vue-tsc --noEmit`。
- 实施走 TDD；验证基线 `cargo test`（当前 lib 基线 + 本变更）+ clippy 基线（26 warning，不跑 fmt）。

## 7. 兼容性与风险

| 风险 | 评估 | 缓解 |
|---|---|---|
| 现有 4 vendor 收到"新"头后行为变化 | 低：直连模式下它们本就收这些头；转发 = 恢复直连等价 | 转发集 ⊆ 直连集合；wiremock 回归 + 用户实机抽查 |
| CC 签名/完整性头转发后被拒 | 低：这些头面向 Anthropic 一方基建，第三方上游不校验（直连第三方时也发送且可用） | 出现即透传给用户可见，不熔断 |
| 会话哈希碰撞/compaction 变更 | 低：影响仅缓存亲和，不影响正确性 | 常量兜底保证 enforcement 通过 |
| reqwest 未来启用自动解压 | `content-encoding` 转发语义反转 | §3.3 标注了随动条件 + 压缩透传测试会先红 |
| 上游违反 identity 仍返回压缩体 | 低：协议违反；passthrough 路径字节透传仍正确 | translate/扫描路径解析失败并报错可见（§3.3），不静默错译 |
| HTTP/2 上游头名小写化 | 语义无损（HTTP/2 规范） | 不承诺字节序/大小写保真，承诺语义保真 |

## 8. 开放问题（接入后带 key 校准）

1. 429 的实际 body 形状与 `Retry-After` 传递。
2. Go 额度耗尽（"requests are refused"）的真实状态码与信封。
3. usage 三窗口在真实订阅下的数值表现；`window_inactive` 在响应中的表达（决定是否接 keeper）。
4. 免费模型（`*-free`）在非 OpenCode harness 的 403 行为。
5. `EntitlementError` 403 是否也承载内容策略拒绝（若是，关键字精确匹配 `EntitlementError`
   不会误伤，但值得观测 `request_log` 确认）。
