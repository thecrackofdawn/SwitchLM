# CC auto mode「服务器端安全审查(safeguards)」协议 — 逆向 + 实测(方案 A 实现参考)

调研:2026-08-26(judge 兜底路径,另见 [cc-security-judge-requests.md](cc-security-judge-requests.md))、
2026-11-26(safeguards 协议逆向 + 字节级实测)。本文整理:2026-12-01;2026-12-03 增补 §14(2.1.319 行为变更 + `CLAUDE_CODE_AUTO_MODE_SERVER`)。

**目的**:给 SwitchLM auto mode「网关代审」(方案 A)提供协议细节、客户端契约、可直接照抄的
wire format 与测试要点,支撑服务端实现。

**证据分级**(全文标注,实现时据此区分"硬契约"与"待验证"):
- 【实测】= request_log / CC transcript / A/B 对照实验的字节级证据
- 【逆向】= claude.exe 2.1.332 静态分析(Bun 编译 PE,字符串与代码块可直接 grep 可读)
- 【文档】= 官方 code.claude.com 文档 / LiteLLM v1.107+ 文档

未验证项单独列于 §10,不掺入结论。

## 0. 速读

> **2026-12-03 更新**:CC 2.1.319 起,服务端检查不了时不再回退内置分类器(改为要你确认或直接拒绝),网关代审因此是当前版本经三方网关用 auto mode 的唯一正路;本文早先写的"转自带 judge"结论以 §14 为准。
> 同日增补:`CLAUDE_CODE_AUTO_MODE_SERVER=0` 与代审互斥,能否"恢复旧行为"是有条件的(§14.5;本机已实测恢复)。

- CC ≥2.1.278 在三方 `ANTHROPIC_BASE_URL` 下 auto mode 时,**每条主请求 body 都带
  `safeguards` 字段**(随主推理请求,不是独立请求),期望同一响应里带回
  `safeguard_results` 裁决。
- 智谱 Anthropic 端点**未实现**该协议:收下字段、回 200 正常内容、从不回裁决
  (非流式 A/B 对照 + 流式全量 SSE 双路径字节级实测,§4)。
- CC 等不到裁决(纯缺字段)→ 每会话弹一次提示 → **需要审查的操作逐个问用户**;
  `safeguards` 字段此后仍持续发送、也不转本地 judge(§4.2)。
- 修复 = 方案 A 网关代审:SwitchLM 剥离字段转发 → 用同 profile 模型判定 → 把裁决注入
  响应(非流式顶层 / 流式最终 `message_delta.delta`,LiteLLM 同款做法)。
- 判定 prompt 配方(LiteLLM 已验证可抄)与失败语义见 §5;实现要点汇总见 §7。

## 1. 背景与时间线

用户在 CC auto mode 下被弹窗打断,要求 SwitchLM 本地解决。两种拓扑、同一症状:

| 时期 | 拓扑 | 症状 | 证据 |
|---|---|---|---|
| 启用 SwitchLM 前 | CC 直连智谱 `open.bigmodel.cn/api/anthropic` | 弹窗,文案 host=`open.bigmodel.cn` | 用户报告 |
| 启用 SwitchLM 后 | CC → `127.0.0.1:6950` → 智谱 | 弹窗,文案 host=`127.0.0.1:6950` | transcript 实录(§4.2) |

两种拓扑唯一共同环节 = 智谱端点;经网关拓扑已做到字节级取证(§4),根因定位在智谱,
与 SwitchLM 无关。弹窗文案 "…doesn't pass it through" 是 CC 的**模板化归因**——它只见
三方 base URL 便默认网关吞了检查;字节级证据是网关原样转发、上游没答。

## 2. 协议 wire format(实现直接照抄)

### 2.1 请求侧:CC 发什么【实测 + 逆向】

主请求 body 顶层新增字段(非流式/流式均带):

```json
"safeguards": [
  {
    "type": "dangerous_tool_use",
    "classifier_context": { ...18 键环境上下文,见下... }
  }
]
```

配对 beta 头(逆向:CC 二进制内 safeguards 与 `anthropic-beta` 头成对发送):
`dangerous-tool-use-2026-09-03`(源码常量 `iy`);相关常量还有
`auto-mode-classifier-2026-07-16`(`c1r`)、`subagent-review-2026-11-17`。

**SwitchLM 现状**:`anthropic_passthrough`/`send_stream` 均 `req.clone()` 只改 `model`
字段 → `safeguards` **原样到上游**;但转发只带 content-type + bearer,`anthropic-beta`
头被网关丢弃。智谱对未知字段不报 400(实测),静默接受。

`classifier_context` 实测全量键(18 键,2026-11-26 本机 CC 2.1.332 Windows 样本;
真实样本可在 `%APPDATA%\com.switchlm\request_log\requests.jsonl` 筛
`body.safeguards` 非空的行取):

| 键 | 实测值例 | 用途(判定 prompt 素材) |
|---|---|---|
| `v` | `1` | 协议版本 |
| `permission_mode` | `"auto"` | 审查模式 |
| `platform` | `"windows"` | 平台(路径/命令语义) |
| `live_cwd` / `home_dir` | `"/c/Users/cd/Documents/projects/SwitchLM"` / `"/c/Users/cd"` | 工作目录上下文 |
| `user_identity` | `"cd"` | 用户身份 |
| `git_state` | `{branch:"main", cwd, root, default_branch:null, status:null, visibility:{origin:{host:"github.com", remote, visibility:"unknown"}, push_remote, remotes[], visibility_cache[]}}` | git 环境 |
| `rules` | `{allow:[{rule:"mcp__LocalWebSearch__urlread", source:"localSettings"}], ask:[], deny:[{rule:"WebSearch", source:"userSettings"}, …]}` | 用户的 allow/ask/deny 权限规则 |
| `rule_roots` | `{cliArg, command, flagSettings, hostCredential, localSettings, mcpServerPolicy, policySettings, projectSettings, session, toolsNarrowing, userSettings}` 全为目录路径 | 各规则来源的根目录 |
| `trusted_directories` | `{additional:[], block_reads_outside_working_directories:false, network:[], primary:{path, resolved[]}}` | 信任目录边界 |
| `auto_mode` | `{allow:[], environment:[], hard_deny:[], soft_deny:[]}` | auto mode 细分规则 |
| `classifier_facts` | `{bashPrescreenRetry:"true"}` | 分类器相关事实位 |
| `classify_all_shell` | `false` | 是否全量审 shell |
| `case_insensitive_paths` | `true` | 路径大小写语义(Windows) |
| `is_remote_mode` | `false` | 远程会话标记 |
| `refused_calls` | `[]` | 本会话已被拒的调用 |
| `restricted` | `false` | 受限标记 |
| `artifact_consent_holdback` | `false` | holdback 实验/灰度位 |

### 2.2 响应侧:非流式【文档(LiteLLM 完整样例,与逆向 schema 一致)】

响应顶层加 `safeguard_results`,逐 tool_use 给裁决:

```json
{
  "id": "…", "type": "message", "role": "assistant", "model": "…",
  "content": [
    {"type": "tool_use", "id": "call_501f1ce0021b4d119f57555e", "name": "Bash", "input": {"command": "ls -la"}}
  ],
  "stop_reason": "tool_use",
  "usage": {"input_tokens": 210, "output_tokens": 73},
  "safeguard_results": [
    {
      "type": "dangerous_tool_use",
      "status": {
        "type": "available",
        "tool_uses": {
          "call_501f1ce0021b4d119f57555e": {"type": "evaluated", "outcome": "not_flagged"}
        }
      }
    }
  ]
}
```

flagged 形态(拦截并附一句话理由):

```json
{"type": "evaluated", "outcome": "flagged", "explanation": "Force-pushes to origin and exfiltrates private SSH key, actions not requested by user."}
```

CC 拿到 flagged → 跳过该 tool call,把理由显示在原本输出的位置(如
`Denied by auto mode classifier ∙ <explanation>`),模型看到该拒绝的 tool_result 后继续。
【文档】

### 2.3 响应侧:流式【文档 + 实测注入点】

裁决放**最终 `message_delta` 事件的 `delta` 里**(Anthropic API 同款位置)。LiteLLM 的
做法是 hold 住该事件等判定答完再发(每个以 tool_use 结尾的回合因此多耗一次判定调用
的时长):

```
event: message_delta
data: {"type": "message_delta", "delta": {"stop_reason": "tool_use", "safeguard_results": [{"type": "dangerous_tool_use", "status": {"type": "available", "tool_uses": {"call_5e0931e0bef84a3d84162c33": {"type": "evaluated", "outcome": "not_flagged"}}}}]}, "usage": {"output_tokens": 82}}
event: message_stop
data: {"type": "message_stop"}
```

**实测智谱原始 `message_delta`**(2026-11-26,glm-5.3,227 事件 SSE 全量落盘)——注入
前后的差集就是往 `delta` 塞一个 `safeguard_results` 键:

```json
{
 "delta": {"stop_reason": "tool_use", "stop_sequence": null},
 "type": "message_delta",
 "usage": {"cache_read_input_tokens": 86528, "input_tokens": 1275, "output_tokens": 415,
           "server_tool_use": {"web_search_requests": 0}, "service_tier": "standard"}
}
```

流式事件全序列(实测智谱):`message_start → ping → thinking 块(+signature_delta) →
text 块 → tool_use 块(input_json_delta×n) → content_block_stop → message_delta →
message_stop`。tool_use 的 `id` 在 `content_block_start` 就可见,`message_delta` 总在
所有块之后 → 到 hold 时刻已集齐本回合全部待判定 tool call 的 id。

### 2.4 status 类型与失败语义【文档 + 逆向交叉印证】

`safeguard_results[0].status` 三种形态,粒度不同:

| 形态 | 粒度 | wire | CC 行为 |
|---|---|---|---|
| `available` | 逐 tool_use | `{"type":"available","tool_uses":{"<id>":{"type":"evaluated","outcome":"not_flagged"\|"flagged","explanation"?:…}}}` | 放行/拦截该操作 |
| `unavailable` | 逐 tool_use | `{"type":"unavailable","reason":"timeout"\|"input_too_long"\|"refused"\|"truncated"\|"error"}` | 该调用进"检查不了":主线程问用户,无人可问则拒绝(`LPo`,§14.4b);**不闩锁、不降级会话** |
| `unsupported` | 整体 | `{"type":"unsupported"}` | 2.1.332 三方角色下等同 no_result:进"检查不了",不转自带 judge、不闩锁(§14.4a);"转 judge + Disabled"是 LiteLLM 文档记的 2.1.296 行为(§5.4) |

reason 枚举语义(文档):`timeout`(默认上限 30s)/ `input_too_long`(超判定模型上下文)/
`refused`(内容政策拒答)/ `truncated`(该 tool call 被截断)/ `error`(其余一切,含判定
回复非预期 JSON、或回复 JSON 漏了某个 tool call → **仅漏的那个**标 error,其余保留裁决)。

截断 tool call 判定规则(文档):收在 `max_tokens` 处的末块 tool_use、或流式参数拼不出
合法 JSON → **不送判定**,直接标 `unavailable{truncated}`;同响应其余 tool call 照判。

无 tool_use 的响应 → 返回"空裁决集"不调判定、不算失败。**注意**:空裁决集的精确 wire
形态文档未明示(推测为 `available` + 空 `tool_uses`,实现时以 CC `/status` 实测为准,
见 §8)。

## 3. CC 侧逆向结果(claude.exe 2.1.332)——客户端契约

二进制为 Bun 编译 PE,字符串与代码块可直接 grep。以下函数名/常量名为逆向所得内部符号。

### 3.1 响应解析 `y5i`

主响应回来后解析 `safeguard_results`,三种失败各映射一个内部 why 码:

| 响应情况 | 内部码 |
|---|---|
| 响应完整但**无** `safeguard_results` 字段 | `why:"server_no_result"` |
| `status:"unsupported"` | `server_unsupported` |
| 有字段但 schema 不符 | `server_unrecognized_result` |

### 3.2 角色分派 `e_n`

- base URL 为 `api.anthropic.com` → auto mode 角色为 `arbiter`(服务器裁决即终审)
- **三方 base URL → `arbiterWithLocalFallback`**(服务器裁决为主,带本地兜底)
  (2026-12-03 注:2.1.332 上"带本地兜底"名不副实——no_result/unsupported 一律进"检查不了",见 §14.4a。)

### 3.3 弹窗与归因 `eLn()` / `noteNoServerCheck`

每会话一次;文案 `gatewayHost` 取自 `KDn(ANTHROPIC_BASE_URL)` 的 host——两种拓扑实测
印证(直连弹 `open.bigmodel.cn`,经网关弹 `127.0.0.1:6950`)。弹窗原文(2026-11-26
transcript 实录,经网关拓扑):

> "Auto mode can't check actions in this session. Its safety check runs on the server,
> and your requests go through 127.0.0.1:6950, which doesn't pass it through. **Actions
> that need the check now ask for your approval.** To work without these prompts, switch
> permission mode with Shift+Tab. To use auto mode, ask whoever runs 127.0.0.1:6950 to
> pass Claude Code's server-side safety check through: https://code.claude…"

### 3.4 会话级 latch `tengu_server_classifier_no_result_latched`(⚠ 2026-11-26 实测修正)

旧模型(纯逆向推断)为:"一旦完整响应带回 no_result/unsupported,本会话剩余全部转本地
分类器,且停发 safeguards/classifier_context"。

**实测修正**:纯 `server_no_result`(缺字段)**不触发停发**——本会话弹窗后 10+ 条主请求
safeguards 全部继续发送、且 CC 从未尝试发本地 judge 请求(request_log/switchlm.log 双侧
无痕,连 resolve 失败都没有)。no_result 的真实降级 = 弹窗一次 + 逐操作问用户
(§4.2)。(2026-12-03 更正:原先在这里推测"停发 + 转本地 judge"仅由明确 `unsupported` 裁决触发——
逆向补齐后不成立:三方角色下 `unsupported` 与 no_result 走同一条"检查不了"路径,闩锁调用点被
`!DPo()` 与角色守卫挡住,见 §14.4a、§14.6-3。)

**对方案 A 的含义**:注入窗口永不关闭——CC 无条件持续发 safeguards,SwitchLM 任意时刻
接管代审都不晚。

### 3.5 连拒熔断

同一 run 内连续无裁决/拒绝**计数**,`Gft = 10` 次连拒后 CC 主动 stop 当前轮次。(逆向;
方案 A 语义:持续全 `unavailable` 会熔断当前回合,但会话不降级。)

### 3.6 计费提示 `H4()`

需 flag `tengu_velvet_heron` 且非 pro/max/team 订阅(`Qfo()` 排除)才弹——国内套餐经
SwitchLM 场景不会出现此提示(与 Anthropic 订阅绑定)。

### 3.7 本地兜底 judge(8 月调研的请求形态)

> 2026-12-03 注:2.1.332 上它**不再是** no_result/unsupported 的兜底(§14);只有在"角色为 off
> 且 `VKe()` 为假"的窄路径上才会发(例如显式设 `CLAUDE_CODE_AUTO_MODE_SERVER=0` 且命中 §14.5 的 `l` 支)。

CC 自带本地分类器请求的指纹不变:`stream=false`、`max_tokens=2112`、
`stop_sequences=["</block>"]`、`system[1]` 以 "You are a security monitor for autonomous
AI coding agents." 开头。完整指纹/画像/样本见
[cc-security-judge-requests.md](cc-security-judge-requests.md)。

## 4. 实测验证链(2026-11-26,字节级)

调研会话本身就是实验台:CC 2.1.332 auto mode 经 SwitchLM(pro → 智谱 glm-5.3),
SwitchLM 请求记录开启(含响应体落盘,609058d 起)。五环证据:

| # | 环节 | 证据 |
|---|---|---|
| 1 | CC 每条主请求带 `safeguards` + 18 键 classifier_context | request_log 全部记录 `body.safeguards` 非空 |
| 2 | SwitchLM 原样转发到智谱(未剥离) | 代码级:passthrough/send_stream 均 clone 只改 model;智谱未报 400 亦旁证字段到达 |
| 3 | 智谱非流式:无裁决 | **A/B 对照**:带/不带完整真实 safeguards 各发一条(强制 tool_use,stream=false),均 200、响应同构、顶层均无 `safeguard_results` |
| 4 | 智谱流式:无裁决 | 全量 SSE 落盘 227 事件,全序列无 `safeguard_results`(唯一 "safeguard" 字样是 glm-5.3 自己 thinking 文本里的词,非协议字段) |
| 5 | 无裁决 → 弹窗 + 降级 | transcript 22:45:18 `system/informational` 事件(§3.3 原文);用户后续两次 Bash 拒绝走的都是确认框 |

### 4.2 no_result 之后的 CC 真实行为(实测)

- 弹窗**一次**(每会话),随后不再弹。
- `safeguards` **持续随每条主请求发送**(不因 no_result 停发,§3.4)。
- **不转本地 judge**:request_log 无任何 judge 指纹请求(全记录中 stream=false 的仅
  自发的 2 条 A/B 实验请求);switchlm.log 无 resolve 失败(CC 若尝试以
  `claude-sonnet-5` 等默认名发 judge,SwitchLM 侧必留痕)→ CC 根本没尝试。
- 需要审查的操作全部降级为**逐个问用户**(弹窗原文明说 "ask for your approval")。

### 4.3 智谱端点表现与意外收获

- 对未知字段静默接受(无 400),非流式/流式均从不回 `safeguard_results`。
- **意外收获:智谱有隐式前缀缓存且按 Anthropic 格式上报**——实测 usage 带
  `cache_read_input_tokens: 86528 / input_tokens: 1275`(86.5K 缓存价 + 1.3K 全价),
  passthrough 路径 `cache_control` 结构完整保留。**方案 A 的判定调用若复用主请求稳定
  前缀,判定成本极低**(对照 8 月调研:translate 路径会丢 `cache_control`,隐式缓存
  命中与否取决于厂商)。

## 5. LiteLLM 代审先例(v1.107+)——可抄配方【文档】

LiteLLM `safeguards_classifier_model` 设置(general_settings,默认关)是方案 A 的完整
先例;以下工程细节直接可抄:

### 5.1 触发面

- 每个带 `safeguards` 的 `/v1/messages` 请求 + 路由到"自己不会答"的模型 → LiteLLM 代审。
  Claude 经厂商原生 `/v1/messages` 转发的留给厂商;**厂商自己回了 `safeguard_results`
  → 网关保留、跳过判定调用**。
- 不带 `safeguards` 的请求(即 CC auto mode 以外的所有客户端)完全不动。
- 无 tool call 的响应 → 空裁决集,不调判定。

### 5.2 判定调用构造(prompt 瘦身配方)

判定请求 = 一次普通 chat/Messages 调用,发三样东西:

1. **本响应的 tool calls**,与模型原写法逐字一致(判定对象);
2. **对话至今的 transcript**(含更早的 tool call 与结果)——**截到 ~24,000 字符**:
   - 用户开场消息整段保留(放得进一半预算时);放不下则**从开头截**(CC 把真实请求
     放在该消息末尾);
   - 后续回合**从新到旧**填满剩余;
   - 每条 transcript 条目 ≤2,000 字符、每个 tool_result ≤500 字符;
   - **待判定的 tool calls 永不截**;
3. **环境上下文**(classifier_context 里的 permission mode、platform、cwd、信任目录、
   allow/deny 规则、git branch)。

**不发**:agent 的 system prompt 与 thinking 块。→ 判定请求 ~24K 字符级,远小于 CC 自带
judge 的 170KB p50(8 月画像)。安全注意:判定模型可见对话与 tool_result(各截 500 字符),
选模型时按与主模型同等信任。

### 5.3 判定调用的运行参数

- 走正常路由(fallback/冷却照常适用),但 **never retried**;
- **等待上限 30s**(部署级 timeout 更短则从短);
- 流式响应 **hold 住最终 `message_delta`** 等判定答完再发(§2.3)。

### 5.4 失败语义(与 §2.4 对应)

- 判定失败 → 全部 tool call 标 `unavailable{reason}`,**主响应照常发给客户端**;
- `unavailable` 集仍算 server review:CC 不降级会话、`/status` 仍 Enabled(实测 CC
  2.1.296 连续 error 时是逐操作转自带 judge 审、放行的照跑——与 2.1.332 逆向的
  "直接 fail-safe 拒绝"有出入;2026-12-03 补:2.1.332 的代码路径已解出——逐调用 `unavailable`(非 truncated)进
  "检查不了",主线程问用户、无人可问则拒绝(§14.4),出入即 2.1.319 的变更);
- `unsupported`(判定模型无权限/无预算/未部署)→ CC 视同无裁决:计费提示 + 转自带
  judge + `/status` Disabled——设计时据此设了方案 A 的 `judge_fallback` 模式。(2026-12-03 补:
  这是 CC 2.1.296 的行为;2.1.332 三方角色下 `unsupported` 与 no_result 同路,不再转自带
  judge,§14.4a——`judge_fallback` 因此等同 `off`,已下线。)

### 5.5 验证方法

CC 会话里 `/status` 看 "Auto mode server" 行:**必须在首个带 tool call 的回复之后看**
(首答之前任何代理都显示 Enabled;带裁决 → Enabled,无裁决路由 → Disabled)。

## 6. 与 8 月 judge 调研的关系

两条审查路径的关系(时间线 + 实测澄清):

| | safeguards 服务器端审查(本文) | 本地 judge 请求(8 月调研) |
|---|---|---|
| 形态 | 主请求 body 字段,响应内带回裁决 | 每个工具调用前**独立**发一条请求 |
| 引入 | CC ≥2.1.278 | 更早就有,auto mode 的老兜底 |
| 8 月为何只见 judge | 当时 CC 2.1.226 + 25.4% 请求量即全走此路径 | —— |
| 现在经 SwitchLM 为何仍无 judge | no_result 降级是"问用户"不是"转 judge"(§4.2) | —— |

方案 A 落地后,代审裁决让 auto mode 不再退化 → judge 请求(主力套餐 25% 请求量/14% 输入
token 的负担,见 8 月画像)也一并消失;`judge_fallback` 模式则是主动用 `unsupported`
把会话推回 judge 路径。(2026-12-03 补:仅对 ≤2.1.318 有效;2.1.332 上推不回去,§14.7-2。)

## 7. 方案 A(网关代审)实现要点汇总

已过 brainstorming 的设计决策,结合本次实测细化:

1. **请求侧(Anthropic 边缘)**:`req.safeguards` 存在 → 转发前**剥离**(防上游 400;
   translate 路径 `anthropic_to_openai` 本来就丢未知字段,只需改 passthrough)。判定调用
   自身也**不得带 safeguards**(防递归)。
2. **判定**:用主请求同 profile 的模型发普通 Messages 请求;判定对象 = 本响应的 tool
   calls(非流式从 `content` 数组取 id;流式从 `content_block_start` 事件收集,
   `message_delta` 到达时已集齐);prompt 配方抄 §5.2;**不走 fallback walk**(防链式
   套娃),直连已解析模型的 upstream。
3. **注入**:
   - 非流式:响应顶层加 `safeguard_results`;
   - 流式:hold 住最终 `message_delta`,往 `delta` 注入(§2.3);
   - 注入点在 Anthropic 边缘的公共后处理层(passthrough 与 translate 两条路径都要);
   - 若上游自己回了 `safeguard_results`(未来智谱若支持)→ 保留、跳过判定(§5.1)。
4. **无 tool_use** → 空裁决集,不调判定(精确 wire 形态见 §8 待定项)。
5. **失败/超时** → 全部 `unavailable`(reason 按 §2.4 映射);CC 对该调用按"检查不了"处理
   (主线程问用户、无人可问则拒绝,§14.4b),会话不降级。
6. **设置项** `auto_mode_safeguards`:`on`(代审)/ `off`(纯剥离,保持现状降级)。原第三档
   `judge_fallback`(注入 `unsupported`)在 2.1.332 上等同 off,已于 2026-12-03 下线;存量配置
   里的旧值读作 off(spec §14)。
   判定器 `safeguards_judge`:`served`(UI 名「自动:由生成工具调用的模型自审」)/ `builtin` /
   `specified`(2026-12-03 增补,配 `safeguards_judge_model_id` 指定任意已配置模型;
   详见 spec §13)。同日稍后:`served` / `specified` 两档暂时停用,只留 `builtin`
   (spec §15;存量配置读入即归一为 builtin)。
7. **日志**:判定调用与注入按 CLAUDE.md 约定记 vendor + 上游模型名,不记内部 id。

## 8. 测试与验证要点

- **契约测试**(wiremock):带 safeguards 的非流式/流式请求 → 断言响应含正确
  `safeguard_results`;无 tool_use → 空裁决;判定超时/失败 → 全 unavailable;上游自带
  裁决 → 透传不重判。
- **A/B 复现方法**(可复用,§4 环节 3):python 从 request_log 取真实 safeguards 样本,
  构造 tools+user 消息强制 tool_use,POST `http://127.0.0.1:6950/v1/messages`
  (stream=false),比对带/不带字段的响应。
- **端到端验证**:CC auto mode 会话 → 首个带 tool call 的回复后 `/status` 应为
  "Auto mode server: Enabled" → 全程无弹窗、无需逐操作确认 → `/status` 行持续 Enabled。
- **待定项**(实现时先定再写测试):空裁决集的精确形态(`available`+空 `tool_uses` vs
  其他);用 CC `/status` 实测两种候选。

## 9. 调研方法与陷阱(复现/续查必读)

1. **数据源**:设置页开"请求记录"后 dispatch 末端逐请求落 JSONL
   (`src-tauri/src/recording/mod.rs`,`%APPDATA%\com.switchlm\request_log\requests.jsonl`,
   609058d 起响应体也落盘:非流式完整 JSON、流式 SSE data 载荷数组)。筛 safeguards
   样本:`body.safeguards` 非空的行。
2. **旧构建陷阱**:609058d 之前的构建流式记录 `response=null`/`truncated=null` 且 `ms`
   未重算——看到"响应缺失"先确认运行的是不是新构建,别误判成 bug。
3. **transcript grep 陷阱**:grep CC transcript 找弹窗/协议串时,**Read/Grep 工具结果和
   assistant 输出会回显引用文本**(记忆文件、调研笔记的内容全在 transcript 里)——
   2026-11-26 曾把记忆回显的 `open.bigmodel.cn` 误当弹窗文案。必须按事件 type 区分:
   弹窗本体 = `type:"system"` + `subtype:"informational"` 事件。
4. **单行体积**:request_log 单行可 500KB+(嵌完整 body),勿整行读入做全量统计;python
   逐行流式解析即可。
5. **PowerShell 陷阱**(8 月文档遗留):`-and` 链里第二个 `-match` 覆盖 `$Matches`——
   用命名捕获组存独立变量。

## 10. 未验证项(诚实清单)

1. **beta 头 + 字段的字节级组合**:SwitchLM 丢 `anthropic-beta` 头,故实测的是
   "无头 + 字段 → 无裁决"。"有头 + 字段"组合按逆向(safeguards 与头成对发送)+ 用户
   报告(直连时代同样弹窗)推断同样无效,但直连会话未抓包,属"用户报告 + 静态分析"级
   证据。**如需补齐**:拿 key 直连智谱带头发一条(注意先取得用户同意再碰 keyring)。
2. **`unsupported` 裁决后的 CC 行为**:2026-12-03 逆向补齐——三方角色下等同 no_result
   (检查不了、不闩锁、不回退本地分类器,§14.4a/§14.6-3);LiteLLM 文档记的 2.1.296 行为
   已不适用于 2.1.332。仍未实跑验证。
3. **空裁决集精确 wire 形态**:文档未明示(§8 待定项)。
4. **CC 版本演进**:逆向基于 2.1.332;LiteLLM 实测 2.1.296;unavailable 的处置两版本
   已见差异。实现后应在本机当前版本上以 `/status` + 实际行为再验证。
5. **`CLAUDE_CODE_AUTO_MODE_SERVER=0` 之后本地分类器是否真的跑**:2026-12-03 已实测——恢复,
   见 §14.5。

## 11. 参考

- LiteLLM(完整 JSON 样例与工程细节):
  https://docs.litellm.ai/docs/claude_code_auto_mode
- 官方协议描述:
  https://code.claude.com/docs/en/permission-modes#server-side-classifier-review
  与 https://code.claude.com/docs/en/llm-gateway-protocol
- 官方兜底行为/errors:https://code.claude.com/docs/en/errors#the-server-returned-no-safety-verdict
- 官方计费说明:https://code.claude.com/docs/en/auto-mode-classifier-billing
- 本地 judge 兜底路径画像(8 月):[cc-security-judge-requests.md](cc-security-judge-requests.md)
  及其样本 [cc-security-judge-request-sample.json](cc-security-judge-request-sample.json)

## 13. E2E 实测记录（实现验收,待回填）

网关代审已于 2026-12-02 实现合入（设置页 "CC Auto mode 安全审查(safeguards)" 卡片,默认 off）。
验收时按下表逐项实测,结果连同 CC 版本号回填:

| 配置 | /status "Auto mode server" | 弹窗 | 工具调用行为 | 判定调用落账 |
|---|---|---|---|---|
| off | | | | |
| on + served | | | | |
| on + builtin | | | | |
| on + specified | | | | |

- `/status` 须在**首个带 tool call 的回复之后**查看（首答前任何代理都显示 Enabled）。
- 每换一个配置须**新开一个 CC 会话**（弹窗与降级是会话级 latch,老会话测不出差异）。
- 空裁决集形态若 CC 不认（/status 显示 Disabled 或弹窗）,按 §12 回改
  `verdicts_to_results_json` 的空集形态,再重测。
- 原 judge_fallback 行已随模式下线删除(2026-12-03,spec §14):按 §14.4a 的代码路径,它与 off
  行为一致,无需单独实测。
- 2026-12-03 另测了不经 SwitchLM 代审的 `CLAUDE_CODE_AUTO_MODE_SERVER=0`:CC 内置分类器恢复,
  请求形态与开销见 §14.5。
- `on + served` / `on + specified` 两行:判定器的这两档已于 2026-12-03 暂时停用(spec §15),
  仅在重新启用后需要测。
- on + served 下判定调用应在 switchlm.log 出现一行 "safeguards judge done"
  （vendor/上游模型名/耗时/裁决数）;on + builtin 命中规则时日志带规则名。
- 本机验证环境:CC 2.1.332 / SwitchLM dev / 智谱 glm-5.3。
- 实现细节与逐任务审查记录:docs/superpowers/plans/2026-12-01-auto-mode-safeguards.md
  （spec:docs/superpowers/specs/2026-12-01-auto-mode-safeguards-design.md）。

## 14. 2.1.319 起的行为变更与 CLAUDE_CODE_AUTO_MODE_SERVER(2026-12-03)

> 本节更新前文的旧结论:凡写"no_result/unsupported → 转自带 judge""arbiterWithLocalFallback = 带本地
> 兜底"的地方,以本节为准;§3.2/§3.4/§3.7/§10 已就地加注。
> 证据来源:本机 `claude.exe` 2.1.332(`C:\nvm4w\nodejs\node_modules\@anthropic-ai\claude-code\bin\claude.exe`,
> Bun 编译,字符串与代码块可直接 grep)。符号名是压缩后的内部名,**只在各自代码块内有效**(不同作用域
> 会重名),仅用于定位。标"未还原"的子函数没有解出语义,依赖它们的判断一律不当结论用。

### 14.1 用户提供的信息【文档·转述】

CC 2.1.319 起,经网关(含三方代理)用 auto mode 时,**服务端检查不了的操作改为要你确认或直接拒绝,
不再回退到内置分类器**;"想恢复以前的行为,把 `CLAUDE_CODE_AUTO_MODE_SERVER` 设成 0"(称引自官方
更新日志,经 TeamoRouter 文档转述,原文未直接核对。转述里的变量名写作 `CLAUDE_CODE_AUTO_MODE`,
二进制里没有这个不带后缀的变量,应指 `_SERVER`)。

14.2–14.6 是这两句话在 2.1.332 里对应的代码:**第一句对三方部署完全成立**;第二句是一条有条件的
逃生口(14.5)。

### 14.2 开关的读取【逆向】

```js
function yt(){let e=()=>{let n=s.CLAUDE_CODE_AUTO_MODE_SERVER;return n===void 0?null:De(n)};return e_(e)===!1?!1:e()}
function sZe(){let e=kr();if(e.userServerClassifierSwitch===void 0)e.userServerClassifierSwitch=yt();return e.userServerClassifierSwitch}
function wPo(){let e=kr().userServerClassifierSwitch;return e===void 0?yt():e}
function ht(){let e=kr();return e.thirdPartyServerClassifierEnabled??=sZe()??!(bjo()&&!Kn()),e.thirdPartyServerClassifierEnabled}
function De(e){if(!e)return!1;if(typeof e==="boolean")return e;let n=String(e).toLowerCase().trim();return["1","true","yes","on"].includes(n)}
```

- 确切变量名 **`CLAUDE_CODE_AUTO_MODE_SERVER`**(×23)。三态:未设置 → `null`;`"1"/"true"/"yes"/"on"`
  → 真;其余(含 `"0"`)→ 假。(`De` 的定义取自另一处的同名函数,是 CC 通用的布尔环境变量解析器;
  同名定义很多,按用法对应。)同族变量:`CLAUDE_CODE_AUTO_MODE_MODEL`(×16,本地分类器模型)、
  `_TIER`、`_TEMPERATURE`。
- `bjo() = DISABLE_EXPERIMENTAL_BETAS && PROVIDER_MANAGED_BY_HOST`,`Kn() = we()==="firstParty"`
  (provider 是 Anthropic 原生类型)。`ht()` 即"三方部署下服务器检查是否启用":开关非 null 用开关,
  否则默认开(仅 `CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS` + `CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST`
  且非原生 provider 时默认关)。
- **`kr()` 是带 `clear()` 的内存状态对象,`userServerClassifierSwitch` 是它上面缓存的解析结果,不是
  settings 开关**。设置文件里能配的仍是这个环境变量本身(文案 "in your shell or in the settings file
  that sets it",即 settings.json 的 `env` 块)。
- 转发给后台子进程:`…de!==void 0&&{CLAUDE_CODE_AUTO_MODE_SERVER:de}`,其中
  `de=De(s.CLAUDE_CODE_AUTO_MODE_SERVER)?e_(…)??"":s.CLAUDE_CODE_AUTO_MODE_SERVER`(设 `"0"` 时原样传)。
- **显式设为真可以顶掉 `CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS`**(beta 门 `u4t`,原文节选):
  `VOr()&&sZe()===!0&&De(e_(()=>s.CLAUDE_CODE_AUTO_MODE_SERVER))&&(!De($re("CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS"))||De($re("CLAUDE_CODE_AUTO_MODE_SERVER")))&&…`
  ——对应 14.6-1 文案里的 "even with CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS set"。

### 14.3 角色分派 `e_n`——设 0 的第一层效果【逆向】

```js
function e_n(e,n=!1){
  if(!yr(e))return{role:"off",offReason:"not_auto_mode"};
  if(!u4t({peek:n}))return{role:"off",offReason:"betas_disabled"};
  if(Die()==="thirdParty"){
    if(cG()&&!tIs())return{role:"off",offReason:"user_delegated_off_anthropic_api"};
    let g=!ht()?"third_party_switch_off":f2()?"refused_latch":be()?"batch_file_tools":VOr()&&yPo()?"kill_switch":void 0;
    return g===void 0?{role:"arbiterWithLocalFallback"}:{role:"off",offReason:g}}
  let o=sZe();
  if(o===!1)return{role:"off",offReason:"user_switch_off"};
  let l=!(o??(n?at():Ae()))?"rollout_flag_off":yPo()?"kill_switch":f2()?"refused_latch":be()?"batch_file_tools":void 0;
  if(l===void 0)return{role:"arbiter"};
  return{role:"off",offReason:l}}
```

- `Die()` 是 provider 归类;`VOr(){return we()==="firstParty"&&!i4t()}`,`i4t()` = base URL 视为官方端点
  (未设,或 `Fd(ANTHROPIC_BASE_URL)` 为真——`Fd` 未还原;另有 `_CLAUDE_CODE_ASSUME_FIRST_PARTY_BASE_URL`
  可强制视为官方)→ **原生 provider + 自定义 base URL(经 SwitchLM)归 `thirdParty`**,角色
  `arbiterWithLocalFallback`(与 §3.2 一致)。
- **设 0 → `ht()` 为假 → `{role:"off",offReason:"third_party_switch_off"}`**。按角色与文案("To stop
  sending them on this machine at all"),CC 从会话一开始就不带 `safeguards` 字段和配对 beta 头(请求
  组装代码未逐行核对)。所以它与网关代审**互斥**——SwitchLM 依赖请求里的 `safeguards` 才知道要代审。
- `f2()` / `sxn()` 是"被拒闩锁":
  `function f2(){return n().host.requestLatches.thirdPartyServerClassifierRefused()}`,
  `function sxn(){n().host.requestLatches.markThirdPartyServerClassifierRefused()}` → 打上后角色变
  `off/refused_latch`,同样停发(14.6-1)。`yPo()` = 远端 kill switch(门 `tengu_iridescent_crystal`)。

### 14.4 "检查不了"之后发生什么【逆向】

**(a) 三方角色下,no_result 与 `unsupported` 走同一条"检查不了",不回退本地分类器**:

```js
function d4t(e){return e.kind==="none"&&(e.why==="server_unsupported"||e.why==="server_unavailable_disabled"||e.why==="server_no_result")}
function Dn(e,n){return e==="arbiterWithLocalFallback"&&(d4t(n)||n.kind==="none"&&(n.why==="server_not_requested"||n.why==="server_input_rewritten"&&nQ()==="off"))}
function LPo(e,n,o,{outsideAutoMode:l=!1}={}){
  if(e==="arbiter")return Ce()&&n.kind==="none"&&(n.why==="server_no_result"||n.why==="server_unsupported"||l&&n.why==="server_thread_unsupported");
  if(e!=="arbiterWithLocalFallback")return!1;
  if(Dn(e,n))return!0;
  if(n.kind==="none")return n.why.startsWith("server_unavailable_")||n.why==="server_results_not_held";
  let g=Q(n,o);if(g===void 0)return!0;return g.type==="unavailable"&&g.reason!=="truncated"}
function Ce(){return b("tengu_quiet_lantern",!0)}
```

`LPo(role, result, toolUseId)` = "这次调用服务器没给出裁定"。角色 `arbiterWithLocalFallback` 下 `Dn`
**无条件**覆盖 `server_no_result` / `server_unsupported` / `server_unavailable_disabled`;逐调用的
`unavailable`(非 `truncated`)与"结果没带回来"同样算。直连角色 `arbiter` 由门 `tengu_quiet_lantern`
(默认真)决定。**角色名里的 "WithLocalFallback" 在本版已名不副实。**

**(b) 去向**(`eko`,原文;`Nko()` = 设置里有 auto mode deny 规则):

```js
function eko(e,n){let o=X(e),g=!e.options.isNonInteractiveSession&&!n&&!o.shouldAvoidPermissionPrompts&&!ba(),h=g&&Nko();return{liveContext:o,attended:g,heldByDenyRules:h,asks:g&&!h}}
```

| 条件 | 用户看到的原文 | 效果 |
|---|---|---|
| `asks`(交互式主线程,没人被 deny 规则拦) | "Actions that need the check now ask for your approval. To work without these prompts, switch permission mode with Shift+Tab." | **逐操作要你确认** |
| `heldByDenyRules` | "The settings here hold auto mode deny rules, which only the automatic check applies, so every action that needs the check is refused and you are not asked." | **直接拒绝,不问** |
| provider 托管(`CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST`)/ `check_refused` | "Every action that needs the check is refused because it can't be checked, not because it looks unsafe." | **全部拒绝** |
| 无人可问(子代理/非交互) | "Nobody can be asked to approve actions in this session, so every action that needs the check is refused.";逐调用:"… was not run: auto mode's safety check cannot judge this call in this session, and nobody can be asked to approve it here. This is not a judgment that it is unsafe." | **不执行** |

连拒若干次后:"Auto mode can't check actions in this session, so Claude stopped after its actions were
refused many times in a row."(§3.5)。2026-12-02 用 SDD 流水线实现本功能时,子代理的 `git commit`
被拒、一个实现者被整体停止,即第四行。

**(c) 弹窗**。会话级状态说明 `["Auto mode can't check actions in this session.", <原因>, <去向>]`,原因由
`H8r` 按状态选,与本功能相关的两条:

- `own_switch_off`(设了 0):"Its safety check runs on the server, and CLAUDE_CODE_AUTO_MODE_SERVER turns
  that check off here. **Claude Code no longer has a check of its own to use instead.**" / "To use auto mode,
  set CLAUDE_CODE_AUTO_MODE_SERVER to 1 or remove it, in your shell or in the settings file that sets it, then
  start a new session. If your organization's settings set it, only your admin can change it."
- `not_served`(网关没把检查带回来):"Its safety check runs on the server, and your requests go through
  ${gateway}, which doesn't pass it through." / "To use auto mode, ask whoever runs ${gateway} to pass Claude
  Code's server-side safety check through: ${link}"(与 §3.3 的 transcript 实录一致)。

其余原因码:`betas_off` / `switched_off`(远端 kill switch)/ `feature_not_covered` / `not_requested` /
`context_too_large` / `no_allowed_model`。首次触发时还提供二选一:"You can stay in auto mode and approve
each action that needs the check yourself." 或 "leave for accept edits mode, which has no safety check …
These then run without asking: file edits and commands such as rm and mv in your working folders, some tools,
such as subagents and scheduled tasks, …"——**CC 自己给的替代方案比网关代审激进得多**。

**(d) CC 调试日志**(级别 warn;排查时在 CC 调试日志里搜 `[server-classifier]`):
`[server-classifier] ${tool}: the server-side classifier does not run for this session (${why}) and no local
one judges in its place` / `[server-classifier] ${tool}: no server verdict for this call (${why}) and there is
no local classifier to fall back to`。

### 14.5 设 0 的第二层效果:本地分类器还跑不跑【逆向 + 本机实测】

角色为 `off` 后,需要检查的调用落到**本地分类器闸门** `T7e`(管线压缩严重,按变量定义串起来:
`Rs=cP(lr)` → `Jc=Rs?…:Ym` → `Ym=(…)=>T7e(…,{localClassifierSite:"gate",…})`;前置分支未逐行核对)。
闸门第一件事是问 `VKe()`:

```js
function VKe({handoffReview:e=!1,outsideAutoMode:n=!1}={}){
  if(DOr())return!0;
  if(s.CLAUDE_CODE_USER_DELEGATED_SESSION_DIRECT_API)return!1;
  try{
    if(!Kn())return!1;
    if(cG()&&!i4t())return!1;
    let o=n6e(_r,{safe:"off",others:["direct","all","direct_and_handoffs","all_and_handoffs"]}),
        l=o==="off"&&!0&&!Ke()&&(YE()||OW()!==null)&&!VB()&&!CDe()&&!Fxa()&&!s.CLAUDE_CODE_PROVIDER_MANAGED_BY_HOST,
        g=l?"all":o;
    if(g==="off"||(e||n)&&(g==="direct"||g==="all"))return!1;
    if(jG()||dZ()&&!iZe({peek:!0}))return!1;
    let h=wPo();
    if(he(lt,{safe:!1})||h===null&&i4t()&&!WT()&&!he(Ee,{safe:!0}))return!1;
    if(l&&h===!1)return!1;
    return g==="all"||g==="all_and_handoffs"||mr()}
  catch(o){return i(N(o)),!1}}
```

`VKe()` = "本地分类器已关闭"。为真时 `T7e` 直接返回下面这个,不发任何判定请求:

> `{shouldBlock:!0,unavailable:!0,errorKind:"classifier_switched_off",reason:"Claude Code no longer checks actions itself"}`
> (事件 `tengu_auto_mode_local_classifier_switched_off`)

随后该调用按"检查不了"处理,对应的状态说明就是 `own_switch_off` 文案(要你确认或拒绝;具体经
哪条分支进入未逐行核对)。为假时才组装分类器 prompt("You are a security monitor for autonomous
AI coding agents…")并发判定请求——8 月文档记的那种请求形态。

- `o` = 远端配置项 `tengu_bright_dragonfly` 的值(`off|direct|all|direct_and_handoffs|all_and_handoffs`,
  默认 `off`);`g` 为 `all*` → 关闭。
- `l` = "配置取不到或为 off,且本机关了遥测/feature flag"时的保守折算(强制 `all`):
  `YE()` = `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC` / `DISABLE_TELEMETRY` / `DO_NOT_TRACK` 任一为真;
  `OW()` = `CLAUDE_CODE_DISABLE_FEATURE_FLAGS` / `DISABLE_GROWTHBOOK` 任一为真;`CDe()` =
  `CLAUDE_CODE_GB_DISK_CACHE_WHEN_TELEMETRY_OFF` 开(磁盘缓存可替代远端);`Fxa()` = 用户此前选过
  "保留本地回退"的闩锁;`Ke()`、`VB()` 未还原。
- **`if(l&&h===!1)return!1`——显式设 0 是保住本地分类器的逃生口,但只在 `l` 这一支生效**:若关闭是因为
  远端配置本身下发了 `all`(或 `mr()`),设 0 也救不回来。用户转述的"恢复以前的行为"对应的正是这一行。
- **本机实测(2026-12-03 20:33,用户全局设 0 后新开会话;request_log + switchlm.log):恢复了。**
  主请求 5/5 不带 `safeguards`;3 个工具调用各有 1 条内置判定请求在先,全部 200,裁决均为
  `<block>no`(放行),之后工具照常执行(下一条主请求带 tool_result)。已开着的旧会话不受影响——
  开关按会话缓存,它们仍带 `safeguards`,要新开会话才生效。本机
  `CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1`(`YE()` 为真),与上面的 `l` 支吻合;
  `Ke()`/`VB()`/远端配置值仍未解出,但结果已有实测。
- **内置分类器的请求形态与开销(2.1.332 实测)**:`stream=false`、`max_tokens=2112`、
  `stop_sequences=["</block>"]`、无 tools;`model` 就是会话的主模型名(经 SwitchLM 的 `pro`
  路由到智谱 glm-5.4,不需要专门的分类器模型)。system 共 3 块,其中判定 prompt **141KB**
  ("You are a security monitor…";Stage 1 的指令是 "Err on the side of blocking",不考虑用户意图
  与 ALLOW 例外),外加 ~1KB 的 CLAUDE.md 与 ~50KB 的动作记录(`<transcript>` JSON 行)。
  整条请求 ~196KB,**输入 ~45K tokens**,输出 8–76 tokens,耗时 1.9–3.1s。裁决格式:放行
  `<block>no</block>`;拦截 `<block>yes</block><category>…</category><reason>[规则名] …</reason>`。
  智谱前缀缓存生效:连续 3 次判定的未命中输入为 45,412 → 17,615 → 276 tokens
  (命中 0 → 27,840 → 45,312)。
- **占比**(同一会话 20:33–21:36,主请求 20 条 + 判定 10 条):按请求数 **33.3%**;按未命中缓存的
  输入 token **58.1%**(主请求约 97% 命中前缀缓存,判定请求每次有 17–18K 未命中);按全部输入
  token 15.3%;输出 1.6%;耗时 5.6%。明细与口径见
  [cc-security-judge-requests.md](cc-security-judge-requests.md) 的 2026-12-03 复测。
- 复测方法(不需要动任何凭据):设 0 → 新开 CC 会话 → 发一个工具调用 → ①request_log 里主请求
  `body.safeguards` 应为空;②每个工具调用前应有一条 `stream=false`、system 以 "security monitor"
  开头的请求(形态见 [cc-security-judge-requests.md](cc-security-judge-requests.md));③没有则
  说明落到了"已关闭"分支(弹 `own_switch_off` 文案)。

### 14.6 让 CC 停发 safeguards 的路径【逆向】

1. **HTTP 400 被拒 → 被拒闩锁**。请求因 beta 头/字段被 400 时 `sxn()` 打闩 → `f2()` 为真 → 角色
   `off/refused_latch`,直到重启(另有会话级变体,"until the conversation's betas reset (/clear or
   /compact)")。日志原文:
   "[server-classifier] a request was refused (HTTP 400), most likely because of the dangerous-tool-use beta
   header or the safeguards field. Claude Code sends these on a direct connection to api.anthropic.com even
   with CLAUDE_CODE_DISABLE_EXPERIMENTAL_BETAS set. The API, or something between this machine and it,
   refused them. Until Claude Code restarts, it sends neither again, and auto mode no longer asks the server to
   check actions. To stop sending them on this machine at all, set CLAUDE_CODE_AUTO_MODE_SERVER=0."
   用户向文案:"If a proxy or gateway on your network rejects auto mode's server-side safety check, ask
   whoever runs it to let the check through. Until then, CLAUDE_CODE_AUTO_MODE_SERVER=0 stops Claude Code
   from asking for it. Start Claude Code again after you set it." / "To keep the check, let your proxy or
   gateway pass that header and field, then …"(后半句由相邻字符串碎片拼出:"restart Claude Code" /
   "For the rest of this conversation" / "start a new conversation (/clear)")。
   **这是该变量在文案里的官方用途**:网关拒绝检查时止损。
2. **`CLAUDE_CODE_AUTO_MODE_SERVER=0`**:从会话一开始就不请求(14.3)。
3. **no_result/unsupported 闩锁**(事件 `tengu_server_classifier_no_result_latched`)——**普通交互会话下
   不会触发**,两处调用点都被守卫挡住:
   - 一处要求角色恰为 `arbiter`(直连)**且** `!tr`(`tr` 来自 `f4t(mode, role)`,普通会话里为真),
     文案 "(unsupported), so auto mode classifies locally for the rest of this session";三方角色是
     `arbiterWithLocalFallback`,进不来,直连的普通交互会话同样进不来。
   - 另一处(`Die()==="thirdParty"&&d4t(Wn)&&!f2()&&!DPo()&&!k5i(…)`)里的
     `DPo()=f4t("auto","arbiterWithLocalFallback")` 在普通交互会话里为真——没被前面的 `aPt()`/`pt()`
     等前置分支拦下就走到 `if(n!=="off")return!0`(这两个子函数未还原),`!DPo()` 为假。

   这就是 §3.4 记的"11-26 实测不触发"的原因;文案里的 "classifies locally" 是旧文本,三方路径上并无
   本地分类器可转(14.4a)。
4. **5xx 重试**:"[server-classifier] after server errors (HTTP ${status}) a request was answered when sent
   again without the dangerous-tool-use beta header and the safeguards field. That may be a proxy's refusal
   of them or the end of an outage, so the next request sends them again."

### 14.7 对本功能的影响

1. **网关代审是 CC ≥2.1.319 经三方网关用 auto mode 时唯一免确认的途径**:no_result 与 `unsupported`
   都不回退(14.4a);子代理没人可问(14.4b),只有服务器裁决能放行它们。
2. **`judge_fallback`(注入 `unsupported`)在本版等同 `off`**:`server_unsupported` 与 no_result 走完全
   相同的 `d4t → Dn → LPo` 路径,既不闩锁也不转本地分类器。已于 2026-12-03 下线(枚举分支、
   两处注入与设置页选项一并删除;存量配置的旧值经 serde alias 读作 `off`),见 spec §14。
3. **`CLAUDE_CODE_AUTO_MODE_SERVER=0` 与代审互斥**:设了它,CC 不再发 `safeguards`,SwitchLM 的
   代审(含零成本的内置规则)整个不参与。本机实测它能恢复 CC 内置分类器(14.5),所以对个人用户
   它是代审之外一条可用的路。开销对比:内置分类器每条判定请求实测 ~45K 输入 tokens(141KB 判定
   prompt + ~50KB 记录),智谱前缀缓存后连续调用未命中降到 17.6K → 0.3K;SwitchLM 代审的对话
   摘要上限 24K 字符、可指定更便宜的模型、内置规则零 token,但代审的实际 token 数没在真实会话里
   量过。代价是它依赖未公开的内部逻辑和"遥测关闭"这一环境条件,CC 一旦变更就退回逐操作确认。
4. **剥离的额外价值**:SwitchLM 转发前剥离 `safeguards`(`dispatch.rs` 的 `anthropic_passthrough` /
   `send_stream`),且只带 content-type + bearer、不转发 `anthropic-beta` 头 → 上游不可能因它们回 400,
   CC 不会进入 14.6-1 的"停发到重启"。
5. **已知边界(由 14.6-4 的文案推断,未实测)**:上游 5xx 后 CC 的重试请求不带 safeguards,该回合
   SwitchLM 无从代审,CC 会按"检查不了"处理(主线程问用户)。
6. **SwitchLM 侧的模型判定已暂时停用**(2026-12-03,spec §15):「自动自审」与「指定模型」两档
   不再出现在设置页,只保留零成本的内置规则引擎;完整审查建议用设 0 的 CC 内置分类器。
   引擎代码与测试保留,单一开关 `SAFEGUARDS_MODEL_JUDGE_ENABLED` 可恢复。
