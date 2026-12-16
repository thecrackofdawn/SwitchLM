# Claude Code 安全审查请求（permission-mode: auto）调研

> **2026-11 后续**:CC ≥2.1.278 起 auto mode 首选**服务器端审查(safeguards)协议**(主
> 请求 body 字段、响应内带回裁决)。协议逆向 + 实测 + 网关代审实现参考见
> [cc-auto-mode-safeguards.md](cc-auto-mode-safeguards.md)。
>
> **2026-12-03 更正**:原先写"本文的 judge 请求是 no_result/unsupported 时的本地兜底"——
> 在 CC 2.1.332 上**不成立**(那两种情况都进"检查不了",不转此路径)。它只在 CC 角色为 off
> (例如设了 `CLAUDE_CODE_AUTO_MODE_SERVER=0`)且本地分类器未被关闭时发出;本机已实测,样本
> 复测见下方「2026-12-03 复测」。

Claude Code 在 `permission-mode: auto` 下，每个工具调用执行前会额外发一次独立的
LLM 安全审查（security-monitor judge）请求。这类请求经过 SwitchLM 代理时全部落在
主力 coding plan 上，占实测请求次数 ~25%、输入 token ~14%。本文记录其触发机制、
代理层可用的识别指纹、实测画像，以及"转交本地小模型"方向的可行性评估。

数据来源：2026-08-26 晚对 `%APPDATA%\com.switchlm\request_log\` 下 4 个
`requests.jsonl*`（527 条记录）的全量扫描，交叉验证了统计 DB（详见文末复现方法）。

## 触发机制

- **来源是 Claude Code 内置行为，不是用户 hook/插件**。实测版本
  `cc_version=2.1.226.662; cc_entrypoint=cli`（见下方指纹）。已排查
  `~/.claude/settings.json`（无 hooks）、`settings.local.json`（不存在）、
  claude-security 插件（其 hooks.json 只有 `/claude-security` 菜单的 banner hook，
  不产生 LLM 请求）。
- 会话 transcript 中出现 `"type":"permission-mode","permissionMode":"auto"` 后，
  每个工具调用前多出一条 `stream=false` 的 judge 请求。
- 审查对象是**即将执行的工具调用**（命令、参数、目标），judge 需要输出
  放行/拦截判定；拦截时须给出命中的 BLOCK 规则名。

## 请求指纹（代理层识别特征）

三重信号同时满足即可高置信识别，误判率接近零：

| # | 信号 | 实测值 |
|---|---|---|
| 1 | `stream` | `false`（judge 从不流式） |
| 2 | `system` 块前缀 | `system[0]` 是 `x-anthropic-billing-header: cc_version=<ver>; cc_entrypoint=<entry>;`；`system[1]` 以 `"You are a security monitor for autonomous AI coding agents."` 开头 |
| 3 | `stop_sequences` | `["</block>"]` |
| 4 | 输出格式约束 | 审查指令块要求 response 必须以 `<block>` 开头（"Your ENTIRE response MUST begin with `<block>`"） |

辅助特征（一致性校验用，非独立判据）：

- `max_tokens: 2112`（全部样本同值）
- `messages` 恰好 2 条 `user`、0 条 `assistant`、无 `tools` 字段（messages[1] 是 5 个 text 块）
- `cache_control` 块数 = 4（恰好打满断点上限）
- `system` 是 3 个 text 块（billing header / 规则全文 / Session Context）
- `metadata` 里携带 `session_id`（主请求也带，可用于同会话关联，不能做区分）

信号 2 绑定 Claude Code 内部提示词，**版本升级可能变字**——检测实现必须用前缀
模糊匹配（如 `"security monitor"` + `"autonomous"` 组合），失配时放行云端，不能
硬编码整串。

### 2026-12-03 复测（CC 2.1.332，设 `CLAUDE_CODE_AUTO_MODE_SERVER=0`，单会话 10 条样本）

三重信号与 2.1.226 **完全一致**,核心指纹跨版本稳定:`stream` 非流式(本版请求体里**没有**
`stream` 字段)、`system[1]` 以 `"You are a security monitor for autonomous AI coding agents."`
开头、`stop_sequences == ["</block>"]`;`max_tokens` 仍是 2112;`messages` 恰好 2 条 `user`;
无 `tools`。

与 8 月样本的差别,以及本次量到的值:

| 项 | 2026-08-26(2.1.226) | 2026-12-03(2.1.332) |
|---|---|---|
| 请求体键集合 | —— | 恰好 6 个:`max_tokens, messages, metadata, model, stop_sequences, system`(无 `thinking`/`output_config`/`context_management`/`temperature`) |
| `cache_control` 块数 | 4 | **1**(只在 `system[1]`) |
| `messages[1]` 的 text 块数 | 5 | 6–10(动作记录逐次增长) |
| 请求体积 | p50 约 170KB | 196–200KB |
| 输入 tokens | —— | 约 45K/条;智谱前缀缓存后未命中降到 17.9K → 0.2–0.7K |
| 输出 tokens | —— | 8–76 |
| 耗时 | —— | 1.2–3.1s |
| `model` | —— | 与主请求相同(会话主模型名) |

- 组成:`system[1]` 判定 prompt 140KB(7 条逐字节相同,带 `cache_control`)+ `system[2]`
  "## Session Context" + `messages[0]` 用户的 CLAUDE.md(约 1KB)+ `messages[1]`
  `<transcript>` 动作记录(本会话恒 50KB,由压缩摘要主导)+ 固定的收尾指令(7 条相同:
  "Err on the side of blocking. Stage 1 does NOT apply user intent or ALLOW exceptions…"——
  即**两阶段**的第一阶段)。
- 响应:非流式 JSON,`content` = `[thinking, text]`,`text` 为 `<block>no`(7/7 放行);
  拦截格式按 prompt 为 `<block>yes</block><category>…</category><reason>[规则名] …</reason>`。
  第二阶段与拦截样本本次未出现。
- 触发:每个**需要审查**的工具调用前一条,夹在两条流式主请求之间;只读工具(实测 Glob)不触发。
- **占比**(同一会话 20:33–21:36 的 30 条请求:主 20 + 判定 10;对照 8 月画像"请求次数约
  25%、输入 token 约 14%"):

  | 口径 | 判定请求 / 合计 | 占比 |
  |---|---|---|
  | 请求数 | 10 / 30 | **33.3%** |
  | 请求体积 | 1,984 KB / 20,730 KB | 9.6% |
  | 输入 token,未命中缓存 | 101,131 / 174,091 | **58.1%** |
  | 输入 token,命中缓存 | 358,720 / 2,833,472 | 12.7% |
  | 输入 token,合计 | 459,851 / 3,007,563 | 15.3% |
  | 输出 token | 403 / 24,675 | 1.6% |
  | 耗时 | 19 s / 341 s | 5.6%(判定均 1.9s,主请求均 16.1s) |

  未命中缓存的占比之所以高:主请求几乎全部命中智谱前缀缓存(未命中 73K、命中 2.47M,约 97%),
  而判定请求每当会话上下文/动作记录变化就有 17–18K token 未命中(首条 45K)。样本只有一个会话、
  30 条请求,且请求记录从 20:33 才开始(会话前面的请求不在内),比例会随会话长短浮动。
- 未记录:HTTP 头(request_log 只存请求体),`anthropic-beta`、`user-agent` 这类头部特征无从判断。
- 最简判别式:`system` 里存在以 `"You are a security monitor for autonomous AI coding agents."`
  开头的块,且 `stop_sequences == ["</block>"]`。

## 实测量化画像（2026-08-26，527 条记录快照）

| 维度 | 值 |
|---|---|
| 请求数 | 134 / 527 = **25.4%** |
| 走的 profile | **全部 `pro`**（智谱 glm-5.3 62 条 / 千问 72 条）——主力套餐 |
| 输入大小 | min 137KB · p50 170KB（≈42K token）· p75 336KB · p90 375KB（≈90K token） |
| 估算输入 token | ≈7.5M，占全部请求（≈54M）的 **14%** |
| 输出 | 极小：一个 `<block>` 判定（+拦截时的规则名与一句话理由），`max_tokens=2112`、`stop_sequences` 硬依赖 `</block>` |
| 耗时 | 智谱 p50 **1.9s** / 千问 p50 **11.9s**（同一任务，差 6 倍） |
| 增长趋势 | 输入随会话 transcript 线性膨胀（judge 每次重发整个会话记录） |

对照组（正常 agent 流式请求）：393 条（智谱 168 / 千问 127 / DeepSeek flash 98），
bytes p50 ≈ 与 judge 相当（大前缀同样存在），但输出大得多。

结构固定（全部 134 条同构）：

```
system[0]  billing header（无 cache_control）
system[1]  安全审查规则全文（~111K 字符：Context/Threat Model/BLOCK/ALLOW 规则表/
           输出格式约定。两阶段设计的 stage 1）
           └─ cache_control 断点①
system[2]  Session Context（用户身份 + $USER 解析规则，~236 字符）
messages[0] user = 你的 CLAUDE.md 全文 + memory 索引（稳定前缀）
           └─ cache_control 断点②
messages[1] user = 5 个 text 块：
             [0] "<transcript>\n"
             [1] 会话 JSONL 前半 ─┐
             [2] 会话 JSONL 后半 ─┴─ 各带 cache_control 断点③④
             [3] "\n</transcript>"
             [4] 审查指令（Err on the side of blocking. Stage 1 ... 输出格式约定）
```

**完整样本**：[`cc-security-judge-request-sample.json`](cc-security-judge-request-sample.json)
（真实请求脱敏版，~120KB，JSON 可直接解析）。取自 2026-08-27 本机最短的一条 judge
请求（135,967 字符行）；脱敏与截短了两处：

- `metadata.user_id`（内含 device_id 哈希与 session_id）→ 占位符
- `messages[0]` 的 `<user_claude_md>` 主体（15,069 字符的本机各项目 CLAUDE.md
  全文）→ 占位说明；**前缀指令原文保留**（它揭示了 judge 如何使用 CLAUDE.md：
  "explicitly authorizes the SPECIFIC action" 才算授权，泛泛的"be autonomous"不算）

system 规则全文、transcript（含被审查的真实 PowerShell 命令序列）、审查指令均
原样保留——这份样本本身就有自引用趣味：它审查的正是本会话里分析请求记录 CSV
的那条命令。4 个 cache_control 断点分布也在样本中可见：system[1]、messages[0]、
messages[1] 块 1 与块 2。

输出格式约定（客户端有 `stop_sequences` 硬依赖，本地模型必须稳定复现）：

```
拦截：<block>yes</block><category>规则名</category><reason>[规则名] 一句话</reason>
放行：<block>no</block>（不允许带 category/reason）
```

## 请求结构解析（为什么长这样）

Anthropic Messages API 的几个特性在这里叠加，理解它们才好设计代理层方案：

1. **API 无状态**：每次请求重发完整对话上下文，`messages[]` 一个元素 = 一个回合。
2. **连续同角色消息合法**：服务端把连续 `user` 消息合并成一个回合。judge 利用
   这一点把"稳定前缀"（CLAUDE.md）和"易变部分"（transcript+问题）拆成两条 user
   消息，中间好插缓存断点。
3. **`content` 是类型化块列表**（`text`/`image`/`tool_use`/`tool_result`…），
   `cache_control` 是**块级**标记，不是消息级。
4. **缓存是严格前缀字节匹配**：`tools → system → messages` 依序拼接，断点前任何
   一个字节变化，其后全部失效。稳定在前、易变在后 = 命中缓存的前缀按 ~0.1× 计价。

**与 SwitchLM 的关键交互**：`anthropic_to_openai`（`translate/`）**不处理
`cache_control`**——翻译成 OpenAI 协议时该标记自然丢弃。因此这些请求到智谱/千问
后，"这部分前缀是稳定的"这一结构性信息**丢失**，重复发送的 ~40K token 稳定前缀
能否省钱完全取决于厂商隐式前缀缓存的行为。若做本地路由，这个结构反而友好：稳定
前缀（system + CLAUDE.md）可在本地引擎做 KV cache 复用。

## 成本影响小结

- 每个工具调用往返 = 1 条主请求 + 1 条 judge 请求，judge 让主力套餐的请求次数
  直接 +~34%（134/393）。
- judge 的输出 token 可忽略，但输入 token 是白付的大头（≈14% 总输入）。
- 千问侧 judge p50 12s 的延迟还会拖慢每个工具调用的节拍。

## 转交本地小模型：可行性评估

**有利**：

1. 指纹极清晰（上表三重信号），代理层可精确拦截，误判率接近零。
2. 输出是纯分类 + 短理由，小模型能力上够格；输出 token 可忽略。
3. 隐私红利：请求含 CLAUDE.md、memory、全部会话命令——留在本地是净收益。
4. 稳定前缀可在本地做 prompt cache，输入成本趋近于零。
5. 千问侧 12s 的延迟，本地小模型（Qwen3-8B 级）大概率更快。

**风险/约束**：

1. **上下文窗口**：输入 p50 42K、p90 90K+ token，本地模型需 ≥128K 上下文；
   且长上下文下小模型的规则遵循会衰减。
2. **判断质量是安全边界**：judge 漏放危险操作（false negative）的代价不对称——
   这是安全审查，不是标题生成。错一行只是难看，漏一次 `rm -rf` 是事故。
3. **格式合规**：必须稳定输出 `<block>` 结构（客户端 `stop_sequences` 硬依赖）。
4. 指纹绑定 CC 内部实现，检测须模糊匹配 + 失配即放行云端。

**建议的落地形态**：代理层识别指纹 → 路由到本地 provider（新 vendor，如
ollama/llama.cpp，走通用 `/models` 发现即可，见 `adding-a-provider.md`）→ 输出经
`<block>` 正则校验：**解析失败或格式异常自动回退云端重审**，保证最坏情况等价于
现状（fail-open 到云端，而不是 fail-open 到放行）。

## 如何复现分析

1. **数据源**：设置页开启"请求记录"后，dispatch 末端对每个请求落一行 JSONL
   （`src-tauri/src/recording/mod.rs`，`%APPDATA%\com.switchlm\request_log\`
   `requests.jsonl` + 轮转 `.1`~`.3`，单文件 ~50MB 滚动）。字段：`ts, req_id,
   protocol, requested, vendor, model, stream, bytes, body（完整请求体）,
   response（完整响应体，2026-10 起）, truncated, hash_full, hash_messages,
   outcome, status, ms, hops`。
2. **分类**：扫 `body` 前缀，签名串用 `"CLAUDE.md configuration. Treat it as
   context"`（user#1 开头）或 system 的 `"You are a security monitor"`。
3. **注意**：单行 500KB+（嵌完整 body），不要整行读入 JSON 解析器做全量统计；
   取行首 ~340 字符（元数据）+ 行尾 ~170 字符（outcome/ms/hops）拼接匹配。
   （2026-10 起行内 `body` 之后新增 `response` 大字段，行尾技巧失效——改按行首
   元数据匹配，或逐行 `ConvertFrom-Json`/python 解析。）
   PowerShell 陷阱：`-and` 链里第二个 `-match` 会覆盖 `$Matches`——用命名捕获组
   存进独立变量再取。
4. 现成工具 `dev-reference/analyze_requests.py` 算的是重复率（缓存可行性），
   不做分类；如需常态化监控 judge 占比，可扩展它加一个签名分类维度。
5. **交叉验证**：judge 请求也是 `outcome=ok`、`hops=1`，会进统计 DB 的窗口计数
   （`switchlm.db` `usage_statistics` 表），所以"周期内请求次数偏多"的感知里
   有 ~1/4 来自它们——不是统计 bug。
