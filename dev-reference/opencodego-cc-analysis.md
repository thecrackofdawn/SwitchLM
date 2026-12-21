# OpenCode Go 对 Claude Code 的支持：技术分析

> 厂商调研记录，2026-12-21。为接入 vendor `opencodego`（SwitchLM）做的分析，覆盖官方接入方式、
> 端点、鉴权、会话头强制、用量 API、错误格式、模型目录数据源，以及对 SwitchLM 转发层设计的含义。
> 结论先行：**Go 端点强制要求 `x-opencode-session` 头（缺头一律 400，先于鉴权检查）**，
> SwitchLM 当前"出站只发 bearer + content-type"的构建方式必须改为忠实转发（见 §9）。

## 证据等级标注

本文所有事实按来源标注：

| 标注 | 含义 |
|---|---|
| 【实测】 | 本机探针直接验证（curl / 二进制 grep），注明日期 |
| 【文档】 | OpenCode 官方文档（opencode.ai/docs/console/*） |
| 【逆向】 | npm 包 `@opencode/console` 0.1.18 或本机 Claude Code 2.1.332 二进制提取 |
| 【第三方】 | GitHub issue 等社区报告，未本地复现 |
| 【推断】 | 由上述证据推理得出，未独立验证 |

## 1. 厂商概况

OpenCode Console（<https://opencode.ai/console>）是一个 AI 网关：聚合多家上游模型，
对 coding agent 暴露 OpenAI / Anthropic / Gemini 兼容端点，跨协议自动翻译（"每个文本模型都可通过
任一 API 家族访问，Console 负责翻译"【文档】）。两种付费形态：

- **按量付费（PAYG）**：credits 余额计费，端点 `https://opencode.ai/inference/...`
- **OpenCode Go**：订阅套餐（Go / Go Plus / Go Teams），共享额度池，端点
  `https://opencode.ai/inference/go/...`——对齐 SwitchLM 的 "coding plan" 概念

Go 额度模型【文档】：**5 小时窗口**（20% 月额度，滚动）、**周窗口**（50%，周一 00:00 UTC 重置）、
**月窗口**（账期重置）。超额后请求被拒，可开 "Use balance" 回落到 PAYG 余额。

## 2. 官方 Claude Code 接入方式

### 2.1 一键 CLI（`npx @opencode/console setup claude-code`）

OAuth 设备码流：终端起命令 → 浏览器开 Console → 核对码 → 批准并选 workspace【文档】。
拆包（`@opencode/console` 0.1.18【逆向】）确认它写 `~/.claude/settings.json`：

```json
{
  "env": {
    "ANTHROPIC_BASE_URL": "…（PAYG 或 Go，见 §3）",
    "ANTHROPIC_DEFAULT_OPUS_MODEL": "<workspace 模型>",
    "ANTHROPIC_DEFAULT_SONNET_MODEL": "<workspace 模型>",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL": "<workspace 模型>",
    "ANTHROPIC_MODEL": "<仅 Go 时写>",
    "ANTHROPIC_CUSTOM_HEADERS": "<保留已有项> + X-Opencode-Plugin: opencode-console/<版本>"
  }
}
```

`ANTHROPIC_CUSTOM_HEADERS` 的合并逻辑在包内可见（按空格分段、过滤同名旧项再追加）【逆向】；
注入的头名 `x-opencode-plugin` 系从 Codex 配置的 `extra_headers` 对应推断【推断】。
注意 **CLI 不写 `ANTHROPIC_AUTH_TOKEN`**（OAuth 凭据走 settings 的其他字段）；文档另提示：
若 shell 里已有 `ANTHROPIC_API_KEY`/`ANTHROPIC_AUTH_TOKEN`，CC 会优先用它们而非 workspace。
此外还装策略 hooks、MCP、skills——与 SwitchLM 无关（不做策略代审）。

### 2.2 手动配置（SwitchLM 相关的只有这两个 env）

```bash
export ANTHROPIC_BASE_URL="https://opencode.ai/inference/go/anthropic"   # Go
export ANTHROPIC_AUTH_TOKEN="oc_sk_..."                                  # Console API key
```

【文档·harnesses/claude-code】"Claude Code appends `/v1/messages` to the base URL"——
与 SwitchLM `join_url` 的拼接规则（`anthropic_base_url + /v1/messages`）完全一致。

## 3. 端点与鉴权

| 用途 | Go | PAYG |
|---|---|---|
| Anthropic 边 | `https://opencode.ai/inference/go/anthropic` + `/v1/messages` | `https://opencode.ai/inference/anthropic` + `/v1/messages` |
| OpenAI 边 | `https://opencode.ai/inference/go/openai/v1` + `/chat/completions` | `https://opencode.ai/inference/openai/v1` |
| 模型列表 | `GET /inference/go/v1/models` | `GET /inference/v1/models` |
| 用量 | `GET /inference/go/v1/usage` | （无，看 credits） |

- 鉴权：`Authorization: Bearer oc_sk_...`（Console API key，Console 网页创建，仅显示一次）【文档】。
  Anthropic 边同样用 Bearer（不用 `x-api-key`）【文档】——与 SwitchLM 出站 `bearer_auth` 一致。
- 模型列表端点**免鉴权**：`/go/v1/models` 与 `/go/openai/v1/models` 均实测 200【实测 2026-12-21】，
  SwitchLM 通用发现路径 `GET {openai_base_url}/models` 可直接用，无需特殊发现逻辑。
- 每个 API 家族服务所有付费/Go 文本模型，跨家族由 Console 翻译【文档】——passthrough 与
  translate 两条转发路径都可用。

## 4. 会话头强制（`x-opencode-session`）——本次调研的核心事实

### 4.1 强制性：一手实测确认

【实测 2026-12-21，无凭据探针】

```
POST /inference/go/openai/v1/chat/completions   （无鉴权、无会话头）
→ 400 {"type":"error","error":{"type":"MissingSessionID",
     "message":"Request is missing x-opencode-session and cannot be routed efficiently.
     Please see https://opencode.ai/docs/console/go/#where-can-i-use-it"}}

POST 同端点（带 x-opencode-session: probe-test-123，仍无鉴权）
→ 401 {"error":{"type":"authentication_error","message":"OpenCode Go requires an API key"}}
```

三个结论：

1. **缺会话头一律 400，且检查先于鉴权**（无 key 也会先撞会话头错误）。
2. 两种错误**信封形状不同**：会话错误是 Console 原生信封 `{"type":"error","error":{…}}`；
   鉴权错误是 OpenAI 风格 `{"error":{…}}`。error_adapter 识别时都要兼容。
3. 只拦截 POST；GET（模型发现/用量）不受限【第三方·claude-code-router#1780】，
   与 "GET /models 这类请求是独立流程" 的社区观察一致【第三方·DSH 插件 README】。

时间线【第三方】：OpenCode 2026-09-03 公告要求携带会话头，2026-09-05/06 起强制报错
（claude-code-router#1780、claude-code-proxy#137 等一批代理工具同期翻车，均以注入头修复）。
本文探针证明截至 2026-12-21 强制仍然生效。

### 4.2 取值语义

- **任意非空稳定字符串**即可通过，无需服务端注册【第三方·CCR#1780 实测；本文探针的假值也通过了前置检查】。
- 同值请求粘同一后端 → prompt cache 复用【文档："route a conversation consistently and reuse its
  prompt cache"；第三方·DSH README："同值请求粘在同一后端以保 prompt cache"】。
- 官方要求"每个对话一个稳定 ID"【文档】。
- Console **同时认 Claude Code 原生会话头**："Console also recognizes the native session headers
  sent by Claude Code, Codex, Hermes, and Pi, so none of them need extra configuration"【文档】。
  Claude Code 的原生头名 `X-Claude-Code-Session-Id` 在本机 CC 2.1.332 二进制中确认存在（4 处常量，
  属 `x-claude-code-*` 出站头家族）【实测】。

### 4.3 缓存经济学（为什么值得认真对待）

- 模型列表 API 直接返回价格：如 `deepseek-v4.1-flash` input $0.15/M、cache read $0.003/M——
  缓存命中约为 input 价的 1/50【实测】。
- Go 的额度消耗按请求成本计（"Go responses report how much each request counted in
  `opencode.allowance`"【文档】）；响应 usage 里有 `opencode.tokens.cache_read` 字段【文档】。
- 因此：粘路由 → 命中长前缀缓存 → **同额度下可用请求量显著增加**。会话头不是可选优化，
  是 Go 计费模型下的省钱必需品。

## 5. 用量 API（`GET /inference/go/v1/usage`）

Bearer 鉴权【文档】；无鉴权探针返回 `401 {"type":"error","error":{"type":"AuthError",
"message":"Unauthorized"}}`【实测 2026-12-21】。

响应结构【文档】：

```json
{ "usage": {
  "rolling": { "status": "ok", "percent": 30, "resetsAt": "2026-11-21T15:00:00.000Z" },
  "weekly":  { "status": "rate-limited", "percent": 100, "resetsAt": "2026-11-23T00:00:00.000Z" },
  "monthly": { "status": "ok", "percent": 50, "resetsAt": "2026-12-01T00:00:00.000Z" }
}}
```

- `rolling` = 5h 窗口，`weekly` = 周窗口，`monthly` = 月窗口；`status`: `"ok" | "rate-limited"`。
- 与 SwitchLM `UsageTier.window` 枚举（`five_hour` | `weekly_limit` | `monthly`）一一对应，
  `billing_model: "plan"`，复用 `snapshot_from_tiers` 即可，零结构障碍。
- key 无 Go 订阅时：`403 {"type":"error","error":{"type":"EntitlementError",
  "message":"OpenCode Go subscription required."}}`【文档】。
- 5h 窗口"从首次使用额度时开始"【文档】→ 存在"窗口未激活"状态；usage 响应如何表达未激活
  未知【推断：可能 percent=0 或缺字段】。SwitchLM 的 `window_inactive` 扩展点（keeper 的 vendor
  钩子）v1 先不接，保持 `None`。

## 6. 错误格式汇总（error_adapter 视角）

| 状态 | 信封 | 语义 | SwitchLM 归类 |
|---|---|---|---|
| 400 | `{"type":"error","error":{"type":"MissingSessionID",…}}` | 缺会话头 | **透传**（我们自己注入失误才算出现；不熔断） |
| 401 | 两种信封都有实例 | 鉴权失败 | 透传（现有行为） |
| 402 | OpenAI 风格 | 余额不足（PAYG） | **→ fallback**（同 DeepSeek 402 逻辑；用户已决策） |
| 403 | `…{"type":"EntitlementError",…}` | key 无 Go 订阅 / 模型未启用 | **→ fallback**（用户已决策）【推断：403 也可能承载内容策略拒绝，但关键字按 EntitlementError 精确匹配，不会误伤】 |
| 429 | 带 `Retry-After`【文档·audio 小节】 | 限流 | 通用 429 兜底已覆盖 |
| 5xx | — | 上游故障 | 透传（spec §8） |

注意【推断】：状态码语义表出自文档 audio 小节，推广到 chat 端点属合理推断；429 的实际 body
形状、Go 额度耗尽（"requests are refused"【文档】）的真实状态码均未实测（无 key），
接入后建议在 `request_log` 观测面校准一次。

## 7. 模型目录数据源（`GET /inference/go/v1/models`）

免鉴权【实测】。字段完备，SwitchLM catalog 所需的全部直接可得【实测 2026-12-21】：

```json
{ "id": "deepseek-v4.1-flash", "type": "chat", "canonical_id": "deepseek/deepseek-v4.1-flash-1214",
  "limit": { "context": 1000000, "output": 384000 },
  "cost": { "text": { "input": {"price": 0.15, "cache": {"read": 0.003}}, "output": {"price": 0.6} } },
  "capabilities": {…}, "modalities": {…} }
```

当前 Go 有 **32 个 chat 模型**（另有 image/video/transcription/speech/embedding/decision 等非
chat 类型，SwitchLM 不用）。全部 chat 模型 id 与 limit（精确 token 字面值，**混合进制**——
`glm-5.3` 1000000、`kimi-k3` 1048576、`subq-savant-1.4-free` 4194304；catalog 照字面值存，
不做进制换算）：

| id | context | output | | id | context | output |
|---|---|---|---|---|---|---|
| deepseek-v4.1-flash | 1000000 | 384000 | | kimi-k3.1-pro | 1048576 | 1048576 |
| deepseek-v4.1-flash-fast | 1000000 | 384000 | | kimi-k3.1-pro-fast | 1048576 | 1048576 |
| deepseek-v4-pro | 1000000 | 384000 | | iceman-contributor-free | 1048576 | 131072 |
| glm-5.3 | 1000000 | 131072 | | gemini-4-argon | 1048576 | 65536 |
| glm-5.3-flash | 1000000 | 131072 | | hy4 | 1048576 | 65536 |
| glm-5.3-fast | 1000000 | 131072 | | hy4-flash | 1048576 | 65536 |
| glm-5.4 | 1000000 | 131072 | | qwen4-max | 1000000 | 262144 |
| grok-4.7 | 500000 | 500000 | | longcat-2.5 | 1000000 | 262144 |
| gpt-5.6-luna | 1050000 | 128000 | | step-5 | 1000000 | 65536 |
| gpt-6-luna | 1050000 | 128000 | | beam-contributor | 1048576 | 131072 |
| claude-haiku-5-5 | 1000000 | 128000 | | muse-ember-1.1 | 1048576 | 270000 |
| kimi-k3 | 1048576 | 1048576 | | subq-savant-1.4-free | 4194304 | 4194304 |
| mimo-v2.6-flash | 1048576 | 131072 | | minimax-m3 | 1000000 | 131072 |
| mimo-v2.6-pro | 1048576 | 131072 | | minimax-m3.1-flash | 1000000 | 524288 |
| minimax-m4 | 1000000 | 262144 | | qwen3.8-max | 1000000 | 131072 |
| qwen3.8-flash | 1000000 | 131072 | | qwen3.7-plus | 1000000 | 65536 |

免费模型（`*-free`、部分 stealth 模型）在 Go 外的 harness 上不可用（HTTP 403）【文档】；
catalog 照录但用户配置时应自担可用性。

## 8. Claude Code 出站头（转发设计的依据）

本机 CC 2.1.332 二进制提取【实测】：

- **会话头**：`X-Claude-Code-Session-Id`（OpenCode Console 官方声明认它【文档】）。
- **`anthropic-beta` 注册表**（feature → beta 值，出站按需携带）：`claude-code-20250219`、
  `oauth-2025-04-20`、`interleaved-thinking-2025-05-14`、`context-1m-2025-08-07`（1M 上下文门控）、
  `context-management-2025-06-27`（服务端上下文编辑，直接影响 input 计费）、
  `extended-cache-ttl-2025-04-11`（1h 缓存 TTL，默认 5m，直接影响缓存收益）、
  `prompt-caching-scope-2026-01-05`、`prompt-caching-evict-2026-05-12`、
  `cache-keepalive-2026-09-03`、`effort-2025-11-24`、`tool-search-tool-2025-10-19`、
  `advanced-tool-use-2025-11-20`、`task-budgets-2026-03-13` 等。
- CC 对 "gateway provider" 会主动抑制实验性 beta、仅保留 tool-search——CC 自身就把第三方网关
  当作 beta 语义敏感场景【逆向】。
- 其余 `x-claude-code-*` 家族（`signature`、`tunnel-credential-epoch`、`managed-settings-checksum`、
  `agent-id`、`request-class` 等）为 CC↔Anthropic 基建/遥测信号。
- 智谱/火山/DeepSeek/百炼的官方 CC 接入方式就是 `ANTHROPIC_BASE_URL` 直指其 Anthropic 端点——
  它们在直连模式下日常接收 CC 全量头，对这套头**不存在兼容性问题**（SwitchLM 转发它们只是
  恢复与直连的等价性；转发集 ⊆ 直连本就发送的集合）。

## 9. 对 SwitchLM 的设计结论

### 9.1 转发层：忠实转发原则（中转默认还原原始请求）

- **默认转发全部客户端头**（原值、多值不合并）。只动必须动的：
  - **替换** `authorization`/`x-api-key` → 本跳 Provider 的 key（中转的本质职责）；
  - **剥离** `host`、`content-length`（指向 localhost，reqwest 按 URL/body 自动生成）；
  - **剥离** RFC 7230 逐跳头：`connection`/`keep-alive`/`transfer-encoding`/`te`/`trailer`/
    `upgrade`/`expect`/`proxy-*`。
- 丢 `anthropic-beta` 存在真实经济损失机制（缓存 TTL 退化到 5m、服务端上下文编辑失效、
  1M 门控被拒）——"丢了没出事"未经证实，不得作为设计依据。
- **响应侧镜像**：上游响应头同样转发回客户端（剥逐跳头 + `content-length` + `content-encoding`，
  后者因 body 经 SwitchLM 重流且 reqwest 可能已自动解压）。CC 会读响应里的
  `anthropic-ratelimit-*` 头做预算显示，当前也被丢弃。
- **opencodego 会话头是唯一的"加"操作**：客户端已带任一会话头（`x-opencode-session` /
  `X-Claude-Code-Session-Id` / `x-session-id`）→ 随原始请求转发，不再附加；没带且本跳
  vendor == `opencodego` → 补 `x-opencode-session`（请求体哈希（system + messages[0]）
  前缀 `switchlm-` → 常量 `switchlm-anon` 兜底）；其他 vendor 永不附加。
  GET 不注入（不受限）。

### 9.2 接入改动清单（按 dev-reference/adding-a-provider.md 决策表）

| 项 | 内容 |
|---|---|
| vendor slug | `opencodego`，前端标签 `OpenCode`；默认按 Go 端点回填 base_url（PAYG 用户手改） |
| `vendorDefaults` | openai: `https://opencode.ai/inference/go/openai/v1`；anthropic: `https://opencode.ai/inference/go/anthropic` |
| 用量适配器 | 新模块 `usage/opencodego.rs`：`GET {host}/inference/go/v1/usage` → 三窗口映射（rolling→five_hour、weekly→weekly_limit、monthly→monthly），`billing_model: "plan"`；401/403 → AuthFailed |
| error_adapter | 402 → fallback（同 DeepSeek）；body 命中 `EntitlementError` → fallback；`MissingSessionID` 透传 |
| catalog | `provider_desc.json` 加 32 个 chat 模型（§7 表，字面值直存）+ catalog.rs 守护断言 |
| 转发层 | §9.1 忠实转发 + 会话头注入（wiremock 全覆盖测试） |
| 不改 | 模型发现（通用 `/models` 实测可用）、AKSK、遗留迁移 |

### 9.3 未决 / 接入后需校准

- 带 key 的实测（无凭据，待用户提供或自查）：429 实际 body、Go 额度耗尽的真实状态码、
  usage 三窗口在真实订阅下的表现、`window_inactive` 语义。
- `x-opencode-plugin` 头名系从 Codex 配置推断【推断】，接入无关紧要（CC 不需要它）。
- 免费模型在非 OpenCode harness 的 403 行为未实测。
