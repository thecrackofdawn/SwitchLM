# 5h 配额窗口保活（quota window keeper）— 设计

- 日期：2026-11-30
- 状态：已通过 brainstorming，待实现计划
- 关联：主设计 `2026-07-27-switchlm-llm-proxy-design.md`（§6.3 断路器恢复、§6.4 用量缓存）；参考实现 `zai_refresh/quota_refresher.py`（仓库外，`C:\Users\cd\Documents\projects\zai_refresh\`）

## 1. 问题

智谱 GLM Coding Plan 的 5 小时滚动窗口机制：**上一个有效窗口结束后，新窗口的计时不从时间上自动接续，而是从下一次成功请求才开始**。两个后果：

1. **重置时间不可预期** — 窗口边界由「下一次请求何时到来」决定；agent 冷启动的那一刻才开启窗口，`reset_at` 随之漂移。
2. **用量显示歧义** — 窗口未激活时额度接口的 `TOKENS_LIMIT` 条目为 `percentage=0` 且无 `nextResetTime`；现有解析把它当作「5h 档 0% 使用」，与「窗口激活中、恰好 0%」不可区分。

参考实现 quota_refresher.py 的解法（cron 单次执行）：查额度 → 发现 `percentage=0`（不在窗口期）→ 向 **coding 专属端点**发一条最小请求（"hi"）激活新窗口 → sleep 3s 回查确认（`percentage>0` 或出现 `nextResetTime`）。

来自参考实现实测注释的关键上游事实：

- 激活请求**必须走 `/api/coding/` 通道**（SwitchLM 智谱默认 base_url `https://open.bigmodel.cn/api/coding/paas/v4` 已满足）；标准 `/api/paas/v4` 通道走独立计费，不消耗也不激活套餐额度。
- 服务端有时以 HTTP 200 返回错误结构（body 带 `error` 字段）——成功判定必须检查 `error` 字段，不能只看状态码。
- 刚激活时 usage 统计可能有延迟，但 `nextResetTime` 会立即出现（verify 的判定依据）。

## 2. 目标

新增后台「窗口保活」任务：每轮检查各账号用量快照，发现 5h 窗口未激活且该账号开关开启 → 自动发一条最小激活请求 → 回查确认并刷新用量缓存。效果：开关开启的智谱账号始终有一个活跃的 5h 窗口，重置时间可预期，用量显示始终有真实数据。

范围：**智谱先行**。检测信号与触发机制按 vendor 可扩展设计（火山/千问的窗口语义未实测，验证后再接入）。断路器、协议翻译、代理请求路径零改动。

## 3. 与参考实现的对照（含三处有意偏离）

| quota_refresher.py 的行为 | 本设计 | 一致性 |
|---|---|---|
| 查额度，`TOKENS_LIMIT percentage==0` → 触发 | 同（改用 `window_inactive` 信号，判定条件同源） | 一致 |
| POST coding 端点 `/api/coding/paas/v4/chat/completions`，Bearer | 同（provider 的 `openai_base_url` + `/chat/completions`） | 一致 |
| 请求体 `{"model": "glm-4.7", "messages": [{"role":"user","content":"hi"}]}` | 模型取该 provider config 顺序第一个；另加 `max_tokens: 1` | **偏离 1/2** |
| 10s 超时 | 15s（对齐 SwitchLM 用量适配器统一超时） | 微调 |
| 成功判定：HTTP 200 且 body 无 `error` 字段 | 同 | 一致 |
| `time.sleep(3)` → 回查 → `percentage>0` 或出现 `nextResetTime` 即激活 | 同（失效缓存 + 3s + 强制新鲜回查，信号翻转为准） | 一致 |
| 无限速（靠 cron 调度节奏，支持时间段配置） | 每 provider 至多 5 分钟一次触发尝试 | **偏离 3** |

偏离理由：

1. **模型名**：例子硬编码 `glm-4.7`；SwitchLM 各账号配置的模型不同，硬编码会打到账号无权限的模型。取「该 provider 在 config 顺序中的第一个模型」保证可用。
2. **`max_tokens: 1`**：例子不设，回复会消耗几十 token 套餐额度；设 1 把激活成本压到最小，其余行为不变。
3. **5 分钟触发限速**：例子由 cron 控制节奏；本设计检测是 60s 一轮，不加限速则「上游挂掉 / 激活不反映」场景会每 60s 发一条请求。安全垫，不改变正常路径。

## 4. 决策（brainstorming 锁定）

| 决策 | 选择 |
|---|---|
| 核心行为 | 完整复刻 quota_refresher：检测未激活 → 自动发最小请求激活 → 回查确认 |
| 服务商范围 | 智谱先行；机制 vendor 可扩展 |
| 配置粒度 | `Provider.quota_window_keeper: Option<bool>`；`None` → vendor 默认（zhipu=开，其余=关） |
| 检查节奏 | 固定 60s 一轮，缓存友好；不新增设置项 |
| 架构 | 独立后台任务（`agent_sync` 同构先例）；不挂用量读路径、不走代理回环 |
| 触发请求 | 直接 reqwest POST，不经 dispatch（不进统计/请求记录） |
| 限速 | 每 provider 至多 5 分钟一次触发尝试（任务内存，不持久化） |
| 用量展示 | 不加「未激活」UI（v1 范围外） |
| 触发模型 | provider 的 config 顺序第一个模型；无模型 → warn 跳过 |

## 5. 检测信号：`UsageSnapshot.window_inactive`

新字段 `#[serde(default)] pub window_inactive: Option<bool>`（`usage/mod.rs`）：

- `Some(true)` — 该账号的 5h 滚动窗口存在但未激活（上一个有效窗口已结束、新窗口未开始）；
- `Some(false)` — 窗口激活中；
- `None` — 不适用 / 未知（vendor 无此概念、查询失败、无法判定）。

**智谱判定规则**（在 zhipu 适配器内实现为纯函数，写进 query 返回的快照）：对 `data.limits[]` 中被分类为 5h 档的 `TOKENS_LIMIT` 条目（`classify_zhipu_window` 显式 `unit=3`，或兜底启发式落入 five_hour 槽位的条目）：

- 条目存在且 `percentage == 0` 且无 `nextResetTime` → `Some(true)`（未激活）；
- 条目存在且（`percentage > 0` 或有 `nextResetTime`）→ `Some(false)`（激活中；刚激活统计延迟时 percentage 可能为 0 但 reset 时间已出现）；
- 无 5h 档条目（raw fallback 路径、老套餐形态变化等）→ `None`。

老/新套餐均有 5h 条目（`unit:3` 实测两代套餐都在），故正常路径总能判定。tier 解析保持现状（未激活条目仍进 five_hour 档、0%、无 reset），UI 不变；信号是增量信息，同时服务于 §6 的验证步骤（激活成功 ⇔ 回查信号翻转为 `Some(false)`）。

**vendor 扩展点**：火山/千问/DeepSeek 适配器不设置该字段 → 恒 `None` → keeper 天然跳过。将来接入新 vendor = 适配器给信号 + `keeper_enabled` 的 vendor 默认表加一行，keeper 主逻辑零改动。

## 6. Keeper 算法

每轮（60s 间隔；轮内串行处理所有 provider；一轮完成才 sleep 下一轮，无并发重叠）对每个 provider：

1. 读最新 config：`provider.keeper_enabled()` 为 false → skip。（`keeper_enabled() = quota_window_keeper.unwrap_or(vendor == "zhipu")`。）
2. `commands::query_usage(state, &id)` — 缓存友好：60s TTL；托盘 15s 循环已把缓存捂热时**零额外查询**，托盘循环停摆时 keeper 自己兜底查。检测延迟 ≈ 60s。
3. 快照 `window_inactive == Some(true)` → 查限速表（`next_allowed[provider_id]`）：`now < next_allowed` → skip；否则执行激活流程：
   1. 取该 provider 在 config 顺序中的第一个 model（日志带 vendor + `upstream_model_id`）。无模型 → warn 跳过。
   2. `POST {provider.openai_base_url}/chat/completions`，Bearer key（keyring 推理密钥，与 dispatch 同源），body：

      ```json
      {"model": "<upstream_model_id>", "messages": [{"role": "user", "content": "hi"}],
       "max_tokens": 1, "stream": false}
      ```

      15s 超时。
   3. **无论成败，先写限速表**（`now + 300s`）。
   4. 成功（HTTP 2xx 且 body JSON 无 `error` 字段）→ `usage_cache.invalidate(provider_id)` → sleep 3s（`verify_delay` 参数，测试传 0）→ `query_usage`（缓存已失效，必然新鲜；写回缓存 + `notify_usage_snapshot` → 托盘/前端自动更新）。回查 `window_inactive == Some(false)` → info「窗口已激活」；仍 inactive → warn「已发送激活请求，但回查仍未反映窗口激活」（上游统计延迟）。
   5. 失败（网络错 / 非 2xx / body 带 `error`）→ warn（带 HTTP 状态码与响应体片段）。限速表已挡住后续 5 分钟内的重试。

边界语义：

- **真实流量与 keeper 竞争激活**：无害 — 窗口已被真实请求激活，多发的 hi 消耗 ~1 token。
- **断路器**：keeper 不碰 `HealthRegistry`，只看窗口信号、不看熔断状态。未激活 ⇒ 旧窗口已结束 ⇒ Exhausted 熔断的 `recover_at` 已过期 ⇒ 模型本就不在 cooling，惰性恢复照旧；新窗口激活后下一次请求自然走通。Transient 熔断与本功能正交：极端情形（如周窗耗尽导致请求 429 而窗口未激活）下激活请求会失败，走 §8 的失败路径（warn + 限速），不与熔断互相干扰。keeper 的用量查询产生的新鲜快照会经统一钩子 `notify_usage_snapshot` 参与断路器的额度恢复对账（主设计 §4.5），与托盘/前端轮询的快照同路——keeper 自身没有任何针对熔断器的逻辑。
- **进程重启**：限速表清零，从当前用量状态自然恢复；无持久化状态。
- **多账号**：每 provider 独立检测/触发/限速。

## 7. 架构

### 7.1 新模块 `src-tauri/src/usage/keeper.rs`

```rust
/// 触发限速（任务内存；不持久化、不进 AppState）
struct KeeperState { next_allowed: HashMap<String, i64> }  // provider_id -> epoch secs

/// 一轮检查+触发。verify_delay 参数化（生产 3s / 测试 0s）。
pub async fn keeper_round(state: &AppState, ks: &mut KeeperState, verify_delay: Duration);

/// lib.rs setup 末尾 spawn：loop { sleep 60s; keeper_round(...) }
pub fn spawn_keeper_task(state: Arc<AppState>);
```

- spawn 位置：`lib.rs` setup，紧挨 `agent_sync::spawn_sync_task`（先例同构：每轮重读 config，开关翻转 ≤60s 生效，无额外插销）。
- 时间源：`state.clock.now_secs()`（FakeClock 可确定性测试）。轮间 sleep 用真实 `tokio::time::sleep`；测试直接调 `keeper_round` 不经循环。
- 触发请求的 reqwest client 按调用构建（与现有 usage 适配器一致），15s 超时。

### 7.2 配置（`config/types.rs`）

```rust
/// 5h 配额窗口保活开关。None = 用户未触碰（旧配置/新建默认）→ 按 vendor 解析默认；
/// Some(true/false) = 用户显式选择固化。见 spec 2026-11-30 §7.2。
#[serde(default, skip_serializing_if = "Option::is_none")]
pub quota_window_keeper: Option<bool>,

/// 保活是否生效：显式值优先，否则 vendor 默认（当前仅 zhipu 开）。
pub fn keeper_enabled(&self) -> bool { self.quota_window_keeper.unwrap_or(self.vendor == "zhipu") }
```

- 旧 `app_config.json` 无此字段 → serde 填 `None` → 智谱账号自动获得默认开启；用户关掉后写 `Some(false)` 固化。**无迁移脚本**（`None` 语义即迁移）。
- `upsert_provider` 现有持久化路径自动携带新字段（非密钥字段，正常提交）。

### 7.3 前端

- `src/lib/types.ts` 镜像：`Provider.quota_window_keeper: boolean | null`、`UsageSnapshot.window_inactive: boolean | null`（手维护镜像约定，snake_case 保持）。
- `src/views/Provider.vue` 编辑表单：vendor=zhipu 时渲染 NSwitch「5h 窗口保活」+ 说明文案（「检测到 5h 窗口未激活时，自动发送一条最小请求开启新窗口，保证始终有活跃窗口」）；表单初值 `null` 按 vendor 默认渲染（zhipu=开）；提交写 true/false。其它 vendor 不渲染（扩展点：vendor 支持表）。
- **无新 command**：开关走 `upsert_provider`；keeper 后台自治；`commands.ts` 零改动。

## 8. 错误处理

| 情形 | 行为 |
|---|---|
| 用量查询失败（网络/鉴权/解析/not_subscribed） | 无快照 → 不触发；下一轮自然重试（60s）；错误照常 surfaced 到用量 UI |
| 账号无配置模型 | warn 跳过（构造不出账号可用的模型名） |
| 激活请求网络错 / 非 2xx | warn + 限速 5 分钟 |
| HTTP 200 但 body 带 `error` 字段 | 同失败处理（上游已知行为） |
| 回查仍 inactive | warn「统计延迟」；限速挡住 5 分钟内重复触发 |
| 开关运行中翻转 | 下一轮（≤60s）生效 |
| keeper 任务异常 | 所有错误吞掉记日志、绝不 panic / 绝不阻断（`agent_sync` 同款纪律） |

日志：`tracing` target `switchlm::keeper`；全部带 **vendor + 上游模型名**（repo 约定，不带 opaque id）。五类：触发 / 已激活 / 失败（HTTP 码 + 响应片段）/ 回查未反映 / 无模型跳过。

## 9. 测试

全部 `cargo test`（wiremock + FakeClock + MemoryStore），无新依赖：

1. **信号**（zhipu.rs）：
   - `percentage=0` 且无 `nextResetTime`（5h 档条目）→ `window_inactive == Some(true)`；
   - 激活中 0%（有 `nextResetTime`）→ `Some(false)`；
   - `percentage>0` → `Some(false)`；
   - 无 `TOKENS_LIMIT`（raw fallback 路径）→ `None`；
   - 千问 / 火山 / DeepSeek 快照 → `None`（未设置即默认）。
2. **keeper_round**（`verify_delay = 0`）：
   - 开关关（`Some(false)`，以及非 zhipu vendor + `None`）→ 不发 POST；
   - `None + zhipu`（默认开）+ inactive → POST 断言：到 `/chat/completions`、Bearer 头、body 的 model=账号首模型、content="hi"、max_tokens=1、stream=false → 回查后窗口激活 → 缓存/notify 更新；
   - 激活请求 500 → warn + 限速：FakeClock 推进 60s 再跑一轮不再 POST；推进 300s 后允许重试；
   - 成功后 5 分钟内 inactive 复现 → 不重复触发；
   - 无模型 → 跳过（无 POST）。
3. **默认解析**：`None+zhipu→true`、`None+volcengine→false`、`Some(false)+zhipu→false`、`Some(true)+deepseek→true`。
4. **serde 往返**：旧 Provider JSON 无字段 → `None`；`Some(true/false)` 序列化往返；`skip_serializing_if` 生效（None 不落盘）。

## 10. 范围外（v1）

- 火山 / 千问接入（等窗口语义实测；改动点 = 适配器给信号 + `keeper_enabled` vendor 默认表）。
- 用量页 / 托盘的「未激活」状态 UI 展示（信号已备，展示另立项）。
- 激活时间段限定（zai_refresh 的「自定义刷新时间段」；YAGNI）。
- 触发结果的前端可视化（日志为准）。
- 激活请求走代理回环 / 计入请求统计与请求记录。
