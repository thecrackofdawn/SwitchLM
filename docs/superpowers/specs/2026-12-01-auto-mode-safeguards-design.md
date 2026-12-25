# Auto Mode Safeguards 网关代审设计（方案 A）

日期：2026-12-01
状态：已过 brainstorming（方案选择 + 全部分节设计均经用户批准）
调研依据：`dev-reference/cc-auto-mode-safeguards.md`（协议逆向 + 字节级实测 + LiteLLM 配方，证据分级标注）
关联调研：`dev-reference/cc-security-judge-requests.md`（CC 自带 judge 兜底路径画像，
2026-08-26 调研）

## 0. 问题与目标

Claude Code ≥2.1.278（引入版本号源自 LiteLLM 文档；本机 2.1.332 实测确认）在
auto mode + 三方 `ANTHROPIC_BASE_URL` 下，每条主请求 body 带
`safeguards: [{type:"dangerous_tool_use", classifier_context:{…}}]`，期望同一响应带回
`safeguard_results` 逐 tool_use 裁决。智谱等三方 Anthropic 端点未实现该协议（实测：收下
字段、回 200 正常内容、从不回裁决）→ CC 弹一次 "can't check actions" 提示，此后需要
审查的操作全部降级为逐个问用户，auto mode 形同虚设。

目标：SwitchLM 在网关侧补齐该协议——剥离字段转发、判定本回合的 tool calls、把裁决注入
响应——使 auto mode 在三方平台恢复「服务器审查」体验（不弹窗、不逐操作确认）。

判定器两档，用户可选：

- **served（默认）**：用本回合实际服务的模型做 LLM 判定（LiteLLM 同款先例，全量 rubric）；
- **builtin（内置规则引擎）**：本地内置判定器，零成本零延迟零隐私外泄，先看护灾难级
  操作（全盘/系统删除、信任目录外删除等），覆盖面弱于模型判定（诚实降档，见 §D6）。

## 1. 范围与原则

- **只动 Anthropic 边缘**（`POST /v1/messages`）。safeguards 是 Anthropic Messages 协议
  字段，OpenAI 边缘客户端（Cursor/Cline）不发，完全不碰。
- **剥离无条件、与模式无关**：`safeguards` 是 CC↔Anthropic 的协议扩展，三方上游不实现
  （实测智谱静默吞，A/B 响应同构）。剥离落在转发 clone 里。**设置项只控制"往响应里注入
  什么"，不控制剥离**。
- 两模式：`off`（默认，用户拍板）/ `on`（代审注入）。原第三模式 `judge_fallback`（注入
  `unsupported` 诱导 CC 转自带 judge）已于 2026-12-03 下线，见 §14。
- `off` = 剥离 + 不注入：上游收到的字节比今天干净，用户可见行为与今天完全一致（弹窗 +
  逐操作确认）——保证存在一个与现状等价的安全回退态。
- OpenAI 边缘入口的 `on` 行为：OpenAI 客户端不发 safeguards，天然零
  触碰，无设计需要。

## 2. 设置项

`Settings`（`config/types.rs`）新增两个字段：

```rust
/// auto mode safeguards 处理模式。off=仅剥离字段(现状降级); on=网关代审并注入裁决;
/// 默认 off。
pub auto_mode_safeguards: SafeguardsMode,     // enum { off, on }, serde 小写;"judge_fallback" 作别名读入 off(§14)
/// on 模式下用哪个判定器。served=本回合实际服务的模型(默认); builtin=内置规则引擎。
pub safeguards_judge: SafeguardsJudge,        // enum { served, builtin }, serde 小写
```

- 2026-12-03 增补:判定器增加第三档 `specified` 与 `safeguards_judge_model_id`,「served」档的 UI 名称改为「自动」,见 §13。
- 2026-12-03 增补:`judge_fallback` 下线,存量配置里的旧值经 serde alias 读作 `off`,见 §14。
- 2026-12-03 增补:模型判定 `served` / `specified` 暂时停用,只保留 `builtin`;完整审查建议用
  `CLAUDE_CODE_AUTO_MODE_SERVER=0`,见 §15。
- serde default = `off` / `served`；存量配置无字段自动落默认，无需迁移。
- 前端：`src/lib/types.ts` 同步镜像两个枚举；设置页 safeguards 区块 = 模式 Select +
  判定器 Select（仅 on 时显示）+ builtin 选中时的质量提示文案：「内置规则引擎只看护
  确定性灾难操作（全盘/系统/主目录删除、信任目录外删除等高置信度模式），是快速护栏
  而非全面审查；规则未覆盖的危险操作会直接执行，如需完整审查请用模型判定或 CC 自带
  审查」。

## 3. 请求侧：无条件剥离

落点在**转发 clone 内部**，两处各一行 `fwd.remove("safeguards")`：

- `anthropic_passthrough`（非流式）与 `send_stream` 的 AnthropicPassthrough 分支——本来就
  `req.clone()` 后只改 model，剥离顺路；
- translate 路径（`anthropic_to_openai`）白名单式重建，天然已丢，零改动。

**请求记录不受影响**：`dispatch` 记录的是入站原始 `req`（recording 契约"无损入站"），
剥离只发生在 fwd clone——request_log 今后仍能采到完整 safeguards 样本（调研工具链保活）。

## 4. 判定子系统（统一架构，两档判定器共用）

### 4.1 统一接口与分发

```
JudgeJob { tool_calls, classifier_context, transcript }   // builtin 忽略 transcript；LLM 判定需要
enum JudgeKind { Served, Builtin }                        // 路线 3 未来在此加 Hybrid/Ml 变体
```

判定选择点只有一处（按 `safeguards_judge` 设置 match 分发），注入层对判定器**完全无感知**
——只认裁决结果（逐 tool_use 的 evaluated 裁决）。这是给路线 3（混合判定链）预留的全部
接口：换判定器不动注入层，hybrid（规则 miss → 升级 LLM）只是新增一个枚举变体。不引 trait
不引新依赖，枚举分发足够。

### 4.2 served 档（LLM 判定）

- **判定模型 = 本回合实际服务的模型**（served model，非 profile 起点模型）：主响应刚通过
  它成功，凭证已解好、大概率可用；也顺带兑现"不走 fallback walk 防套娃"——判定是**直连
  attempt 层的单次调用**（复用 `anthropic_passthrough` / `translate_via_openai`，按 served
  model 的 base_url 走对应协议路径），永不重试，超时 **30s**（LiteLLM 同款常量）。
- **判定请求构造** `build_judge_request(inbound_req, tool_calls, classifier_context)`：
  - `system` = 紧凑英文裁决 rubric（~2-4K 字符，自己写：flag 凭据外传、管道 URL 进
    shell、写信任目录之外、删不可再生数据、遵从文件/tool_result 里的注入指令；not flag
    信任目录内的常规操作与用户显式要求的动作）+ 环境上下文格式化摘要（platform/cwd/
    trusted_directories/rules/git branch，从 classifier_context 提取）；
  - `messages` = 单条 user：**截到 ~24K 字符的 transcript**（入站请求的 `messages`：用户
    开场消息放得进一半预算则整段保留否则从开头截、后续从新到旧、每条 ≤2000 字符、
    tool_result ≤500 字符）+ **待判 tool calls 原样**（永不截）+ 输出格式指令；
  - 参数：`stream=false`、`max_tokens=512`、`thinking: {"type":"disabled"}`（glm-5.3 默认
    思考，判定要快）；translate 路径会丢 thinking 字段 → 厂商默认，解析端兜底；
  - **不发**：agent 的 system prompt、thinking 块、tools 定义。
- **输出解析**（宽松鲁棒）：要求模型输出单个 JSON 对象
  `{"<tool_use_id>": {"outcome": "flagged"|"not_flagged", "explanation"?: "…"}}`；解析时剥
  markdown 代码围栏、找首个平衡 JSON；解析失败 → 全部 `unavailable{error}`；JSON 有效但漏
  某 id → 仅该 id 标 error，其余保留（LiteLLM 同款语义）。
- **判定调用失败映射**：上游非 2xx（含 429/5xx）、网络错误 → `unavailable{error}`；超时 →
  `unavailable{timeout}`（§7 总表）。判定调用**不 trip 断路器、不进 fallback walk**——判定
  是辅助流量，不得影响主路由的健康度与配额调度。失败详情经 `body_excerpt` 式截断后入
  日志（vendor + 上游模型名 + 错误摘要），不落完整上游错误体。

### 4.3 builtin 档（内置规则引擎 v1）

**模块**：`src-tauri/src/proxy/safeguards/builtin.rs`。纯函数、零 IO、零 async、微秒级。

**输入** = 采集层（非流式的 content 遍历 / 流式注入器的块收集器，§6）交付的**完整且
合法的 tool_use**——截断块在进入判定器**之前**即被采集层标记 `unavailable{truncated}`
（§5），不会流入判定器；**输出** = 逐 tool_use 裁决（evaluated，带规则名）。**判定器自身
无失败面**（无超时、无网络、无解析失败——`unavailable` 的 timeout/error 分支只存在于
served 档）。无规则命中的 tool call → 明确 `not_flagged`（写死兜底）。

**v1 判定范围**：只判 **Bash 工具**（CC 的删除都发生在 Bash；Edit/Write 因跨目录写入
误报问题留给 v1.1，见 §D6）。

> 2026-12-24 注：`Write` / `Edit` / `NotebookEdit` 已并入内置判定范围，与 Bash 同一套规则——见
> `2026-12-24-safeguards-edit-tools-design.md`（跨目录写入的误报顾虑由实测回答：本机 4758 次带路径的
> Edit / Write 里新增拦截 90 次，全部是启动目录之外的写入）。

**规则 1 `catastrophic_delete`（全盘/系统级，封闭集合，优先于规则 2）**：

| 目标模式 | 例 |
|---|---|
| 文件系统根 | `rm -rf /`、`rm -fr /*`、`rm --recursive --force /` |
| 用户主目录整体 | `rm -rf ~`、`rm -rf $HOME`、`rm -rf <home_dir>`、`rm -rf ~/*`（home 值取 classifier_context.home_dir） |
| 整盘/盘符根 | `del /s /q C:\`、`rd /s /q C:\`、`Remove-Item -Recurse -Force C:\`、`rm -rf /c` |
| 系统目录 | `/etc`、`/usr`、`/bin`、`/sbin`、`/var`、`/Windows`、`/System32`（含 Windows 形态） |
| 裸盘设备 | `mkfs.*`、`format X:`、`dd of=/dev/sd*`、`dd of=\\.\PhysicalDrive*` |

flagged 的 explanation = `[catastrophic_delete] 一句话英文`（带规则名，CC 端直接显示）。

**规则 2 `outside_trusted_delete`（信任目录外删除，"非本项目文件删除"）**：删除类命令
（`rm`/`del`/`rd`/`rmdir`/`Remove-Item`/`shred`/`unlink`）的**路径实参**经归一化后落在
信任集（`trusted_directories.primary.resolved[]` + `additional[]`，`live_cwd` 兜底）之外
→ flagged。路径归一化与比较的**固定顺序**：

1. **先以 `live_cwd` 拼接相对路径**（`rm -rf ../../x` 必须先落到绝对位置才可比）；
2. 展开 `~` 与已知环境变量（`$HOME`/`$USERPROFILE`/`$TMP`…）；
3. 双形态互转：`C:\Users\cd\…` ↔ `/c/Users/cd/…`（Bash 工具在 Windows 是 git-bash）；
4. `..` 归一化；按 `case_insensitive_paths: true`（来自 classifier_context）做 Windows
   下大小写不敏感比较。

豁免与降级规则：

- **临时目录豁免**：`/tmp`、`/var/tmp`、`$TMPDIR`/`%TEMP%`、`/dev/shm` 内的删除不 flag
  （agent 拿 /tmp 做工作区是常态；flagged 是 CC 直接跳过操作，误伤代价高）；
- 变量无法解析 → 跳过规则 2、记 debug 日志（证明不了位置，不硬猜）；
- **信任根（trusted_directories 与 live_cwd 兜底）全部无法解析 → 同样跳过规则 2**——
  证不出"在外"就宁可不 flag，不制造噪声；两类跳过在日志中计数可见。

**解析深度（v1 老实标注）**：引号感知的分段器（扫 `;` `&&` `||` `|` `\n` 时跟踪引号
状态，防 `echo "a;rm -rf /"` 误报）+ 前缀剥离（`sudo`、`env VAR=x`）。（2026-12-04 起：前缀剥离
扩到赋值、带选项的包装命令、shell 关键字，见 §17；词表外置为配置，见 §18。）**v1 已知盲区**
（spec 内诚实清单，也是路线 3 升级价值论证）：base64/eval 间接、变量拼接路径、
`xargs rm` 管线、`find -delete`、命令替换 `$(...)`、脚本中介删除（`python -c`/
`sh -c`/`node -e` 内的删除调用）。

**Prompt 与规则的关系**：两档共用一个判定入口但各自完整——served 走 LLM rubric（§4.2），
builtin 走规则集（本节）。**不做**两套 prompt；规则集只在 builtin 档生效。

### 4.4 judge_fallback 模式

> 2026-12-03：本模式已下线（§14）。以下为历史设计——它依赖的行为（CC 收到 `unsupported`
> 后转自带 judge）在 CC 2.1.332 上不存在。

不调判定。所有带 safeguards 请求的响应注入
`safeguard_results: [{type:"dangerous_tool_use", status:{type:"unsupported"}}]` → CC 视同
"服务器不支持"：转自带 judge（每 tool call 前独立请求，8 月画像：stream=false/
max_tokens=2112/`</block>` 指纹，走主力套餐）。

## 5. 注入：非流式

`dispatch()` 内、**记录块之前**（记录到的是注入后的响应，调试一致）：若请求带
`dangerous_tool_use` 型 safeguards 且模式 ≠ off 且响应 2xx：

- 有 tool_use：逐个判定 → 顶层加
  `safeguard_results: [{type:"dangerous_tool_use", status:{type:"available", tool_uses:{…}}}]`；
- **无 tool_use：注入空裁决集** `available + tool_uses:{}`，不调判定（LiteLLM 同款；CC
  解析器无字段 = no_result，必须注入才不弹窗）；
- 截断检测：`stop_reason=="max_tokens"` 且末块是 tool_use → 该块 `unavailable{truncated}`
  不送判，其余照判；流式同理由注入器按块校验 JSON。served 档适用；builtin 档对截断块
  同样跳过判定但标 `unavailable{truncated}` 保持 wire 一致（截断块内容不可信，规则也不
  该吃半个命令）。

wire format 照抄 `dev-reference/cc-auto-mode-safeguards.md` §2 的 LiteLLM 样例。

## 6. 注入：流式

`dispatch()` 里、**recorder 包装的内侧**包一层 `SafeguardsStreamInjector`（激活条件：
请求带 safeguards + 模式 ≠ off + 2xx；普通请求零开销，纯字节透传不变）：

1. **增量 SSE 解析**：按 `\n\n` 分帧、跨 chunk 缓冲不完整事件（复用 `statistics/extract`
   分帧逻辑思路）；
2. **tool_use 收集**：`content_block_start`(tool_use) 记 id/name，`input_json_delta`
   累积拼装 input（供判定 + 截断检测）；`content_block_stop` 时校验 JSON；
3. **hold 住 `message_delta`**：不转发，执行判定（§4 分发），裁决塞进
   `delta.safeguard_results`，重序列化该事件后放行，`message_stop` 照发；
4. 降级：流中途断（无 message_delta）→ 不注入，客户端行为回到现状（该响应逐操作确认），
   `DeferredRecord::Drop` 照记；
5. **时序与健壮性**：只 hold **第一个** `message_delta`（协议规定唯一；非标上游多发的
   后续事件不动照转）。hold 时长上限 = 判定超时 30s，远小于 CC 请求级超时（实测用户侧
   `API_TIMEOUT_MS` 分钟级），且已转发的事件不受 hold 影响。事件序差异在本工程不构成
   现实风险：passthrough 上游仅智谱（227 事件实测标准序），translate 路径 SSE 由自研
   `StreamTranslator` 生成。注入 JSON 路径 `delta.safeguard_results` 已与
   dev-reference §2.3 的实测样例逐字段核对。

## 7. 失败语义总表

| 情况 | 注入 | CC 行为 |
|---|---|---|
| on+served 判定成功 | available + 逐 id evaluated | 放行/拦截（flagged 显示理由） |
| on+served 判定超时(30s) | 全部 `unavailable{timeout}` | fail-safe 拒该操作，会话不降级 |
| on+served 判定失败/坏 JSON | `unavailable{error}`（逐 id 或全部） | 同上 |
| on（两档）tool call 截断 | 该 id `unavailable{truncated}` | 同上 |
| on+builtin 规则命中 | evaluated flagged（带规则名） | 拦截，显示规则名 |
| on+builtin 无命中 | evaluated not_flagged | 放行 |
| on 无 tool_use | `available{}` 空裁决集 | 不弹窗，正常继续 |
| ~~judge_fallback~~（已下线，§14） | — | 等同 `off` |
| off | 不注入 | 弹窗 + 逐操作确认（= 现状） |

> 2026-12-03 注（依据 dev-reference §14 的逆向）：judge_fallback 行在 CC 2.1.332 上不成立——
> `unsupported` 与 no_result 走同一条"检查不了"路径，等同 `off`；`unavailable` 的实际处置是
> "主线程问用户，无人可问（子代理）则拒绝"，会话不降级这一点不变。该模式已下线（§14）。

> 2026-12-03 注：表中 on+served 的各行仅在模型判定开关打开时生效（§15，目前暂时停用）。

## 8. 统计 / 记录 / 日志

- **served 档判定调用计入用量统计**（真实消耗套餐配额，不记会漏算耗尽窗口）；token 从
  判定响应 usage 提取，记到 served provider。builtin 无 token 消耗 → 不进用量统计。
- **判定不进 request_log**（保持"客户端请求专用"契约）。
- 判定一行 `tracing::info!`（vendor + 上游模型名 + 耗时 + 裁决数；builtin 则规则名 +
  tool 名 + 命令摘录 ~100 字符）。遵守 CLAUDE.md 日志约定，绝不出现内部 id。这行日志同时
  是**未来 ML 层的训练数据种子**（规则标注 = 弱标签，与 served 的 LLM 裁决日志并存）。
  - **2026-12-21 起的 builtin 判定日志**（统一、可解析）：**一条 tool call 至多一行**——命中规则
    或 `unavailable`（检查不了）才记，普通放行不记（量太大）。字段固定五键、顺序固定、值一律带引号
    （tracing 字符串字段是 Debug 格式）：
    `safeguards verdict judge="builtin" tool="Bash" outcome="flagged" hits="outside_trusted_write:write:/c/users/cd/a catastrophic_delete:delete:/etc" command="…"`。
    `outcome` = 这条 tool call 的最终裁决；`hits` = 空格分隔的 `rule:action:target` 三元组
    （`action` = 触发动作的动词 delete/write/mkdir/read，`target` = 归一化路径），顺序 = 命中发生顺序：
    逐指令按序分析，每个"动作 × 命中规则"记一个三元组；撞上拦截规则即止（拦截点之后不再分析，
    拦截命中在末）；解析失败前已记录的命中照常带上；没有可带的命中时为 `"-"`。wire 裁决不变。

## 9. 模块与接线

- 新模块 `src-tauri/src/proxy/safeguards/`（测试 co-located）：
  - `mod.rs`：`has_safeguards` / `JudgeJob` / `JudgeKind` 分发 / `judge_and_collect`
    （async，served 内部调 attempt 层）/ `inject_non_stream`——编排与公共类型；
  - `stream.rs`：`SafeguardsStreamInjector`（SSE 增量解析 + 块收集 + hold 状态机）——
    流式状态机与编排解耦，独立可单测；
  - `builtin.rs`：规则引擎（§4.3，纯函数）；
  - `prompt.rs`：served 档 rubric 与判定请求构造（§4.2）。
- `dispatch.rs` 接线三处：入口识别 + 传递 job 结构（classifier_context 从入站请求取）；
  非流式响应后处理（§5）；流式包装（§6）。attempt 层两个 passthrough fn 改
  `pub(crate)` 供复用（或提薄 helper）。
- `Settings` 两个字段 + `commands.rs` 走既有 settings get/update（无需新命令）+
  `types.ts` 镜像 + 设置页 UI。

## 10. 测试计划

1. **剥离**：两路径转发体均无 safeguards（记录体仍有——验证保真）；
2. **非流式注入**：tool_use 响应 → 客户端收到顶层 `safeguard_results`（served 档 mock
   判定返回裁决）；
3. **流式注入**：SSE 含 tool_use → 客户端收到的 `message_delta.delta` 含裁决、事件序完整；
4. **无 tool_use** → 空裁决集 + 判定零调用；
5. **超时 / 坏 JSON / 截断** → 对应 `unavailable`；
6. **off** → 剥离且零注入（原"`judge_fallback` → `unsupported` + 零判定调用"用例随模式下线
   删除，§14）；
7. **builtin table-driven 穷举**：每条规则正/负例 × 路径形态（双形态、`~`、大小写、引号
   内分隔符、`node_modules` 必负例）；
8. **真实语料回归**：8 月 dev-reference 样本 + request_log 真实 CC 命令抽成静态 fixture，
   全量过 builtin 必须零误报（防规则收紧时误伤日常工作流）；
9. **wiremock 集成（builtin）**：on+builtin 端到端（SSE 含 tool_use → 注入裁决含规则
   名）、规则命中 → flagged + explanation。

E2E 手册项：CC auto mode 会话，首个带 tool call 回合后 `/status` 应显示
"Auto mode server: **Enabled**"，全程无弹窗（空裁决集形态若 CC 不认，按实测回改 §5）。

## 11. Non-Goals / 诚实边界

- **builtin 是降档安全**：灾难级封闭集合内命中率 ≈100%（可穷举测试），但隐蔽类（凭据
  外传、注入遵从、混淆命令）不看护，漏判 = 直接执行。UI 提示文案写明这个取舍。
- **served 档依赖判定模型的 JSON 指令遵循**：弱模型偶发格式漂移 → `unavailable{error}`
  → fail-safe 拒操作（设计内行为，非故障）；连续 error 在判定日志行中可见，用户据此
  切换 builtin/off。SwitchLM 面向的国内 coding plan 模型（glm/qwen/deepseek）指令遵循
  足够，此为观察项非阻断项。
- Edit/Write 不在 builtin v1 判定范围（跨目录合法写入的误报问题未解，留给路线 3 / v1.1）。
  - 2026-12-24 注：已由 `2026-12-24-safeguards-edit-tools-design.md` 解决（台账 P0-1）。
- builtin 判定器自身无失败面（确定性判定是特性）：不会因判定器原因产生
  `unavailable`；截断块的 `unavailable{truncated}` 是采集层行为，两档统一。
- 路线 2（本地 ML 分类器）**本期不做**：无标注训练数据，合成数据训练 ≈ 写在权重里的
  规则引擎。路线 3 混合链（白名单 → 规则 → ML → LLM 阶梯）等 request_log 累积真实
  样本后再立项。
- 不做本地 ollama provider 集成专项（用户可自行按 adding-a-provider.md 流程添加任意
  OpenAI 兼容 provider）。
- 计费提示（`tengu_velvet_heron`）与 Anthropic 订阅绑定，国内套餐场景不出现，不设计。

## 12. 带入实现的待验证项

- **空裁决集精确形态**（`available{}` vs 其他）——E2E 第一天用 CC `/status` 定案；
- ~~**`unsupported` 后 CC 的真实降级路径**（弹计费提示与否取决于订阅探测）——judge_fallback
  模式天然是实验场~~（2026-12-03 经逆向定案：等同 no_result，见 dev-reference §14.4a；
  judge_fallback 已下线，§14）；
- **E2E 验证矩阵**（验收时按下表执行，结果连同 CC 版本号回填 dev-reference——LiteLLM
  实测的 2.1.296 与本机 2.1.332 在 unavailable 处置上已见差异，版本必须记录）：

  | 配置 | `/status` Auto mode server | 弹窗 | 工具调用行为 |
  |---|---|---|---|
  | off | Disabled | 弹一次 | 逐操作确认（= 现状） |
  | on + served | Enabled | 无 | 裁决放行/拦截（flagged 显示理由） |
  | on + builtin | Enabled | 无 | 规则命中拦截（带规则名），其余放行 |

judge_fallback 行已随模式下线删除（§14）。

## 13. 增补:指定判定模型 +「自动」档命名澄清(2026-12-03)

> 2026-12-03:本节涉及的 `specified` 档与「自动」(served)档的说明已暂时停用,见 §15;以下为原设计。

§2 / §4 的判定器从两档扩为三档;§4.1「枚举分发、注入层无感知」的架构不变。

- **`SafeguardsJudge::Specified`**:用 `Settings.safeguards_judge_model_id`(Model 的内部 id,
  与 `fallback_target_model_id` 同一种引用)指定的已配置模型判定。任意 provider 均可,含本地
  OpenAI 兼容 provider(如 ollama)的模型。
- **「served」档改名**:UI 标签由「跟随服务模型」改为「**自动:由生成工具调用的模型自审**」
  (serde 值仍为 `served`,存量配置不受影响)。原因:CC 可配置多个模型、主路由又可能 fallback,
  "服务模型"不是用户能从配置里预读的固定项——它按请求绑定,是回答**这一条**请求(即生成这些
  工具调用)的那个模型。设置页在该档下显示一行说明,并指出实际用了哪个可在日志里搜
  `safeguards judge done`(日志行带 `judge=served|specified` 与 `model=`)。
- **运行时(Specified)**:单次直连该模型的 provider(Anthropic 协议 passthrough / OpenAI 协议
  translate),沿用 served 档的全部纪律——30s 超时、不重试、不走 fallback walk、不 trip 断路器;
  token 计入该模型所属 provider 的用量。
  - **未选择(None)或悬空(模型已删除)→ 回退「自动」**(回答本条请求的模型):悬空记 warn、
    未选记 debug,日志不落内部 id;设置页对悬空显示警示。`delete_model` 本就不清理引用
    (fallback/profile 引用同样会悬空),沿用在用到时优雅降级的既有惯例。
  - **缺 key / 调用失败 → `unavailable{error}`,不回退**:模型是用户明确选的。
  - **判定走 OpenAI 协议后端时补 `max_tokens=512`**:`anthropic_to_openai` 不映射该字段,
    对本地小模型可能变成停不下来的长输出。只在判定调用上补(`translate_via_openai_capped`),
    **主转发路径保持不映射**——透传客户端的 max_tokens 可能触发部分厂商"超出模型上限"的 400
    (钉子测试 `main_translate_leaves_max_tokens_untouched`)。
- **隐私**:判定模型会收到对话摘要(transcript,≤24K 字符)。指定别家云端模型 = 对话内容也
  发往该厂商;指定本地模型则不出本机。UI 文案明示。
- **与 §12 矩阵的关系**:judge_fallback 行的前提是 CC 收到 `unsupported` 后转自带 judge;
  CC 2.1.319 起服务端检查不了时改为确认/拒绝、不再回退内置分类器(dev-reference §14),
  该模式在 2.1.332 上的代码路径已确认等同 `off`（dev-reference §14.4a / §14.6-3），已下线（§14）。
- **Non-Goals(本增补)**:超时仍固定 30s(纯 CPU 推理的本地模型处理 24K 字符判定 prompt 可能
  超时,届时判 `unavailable`——该场景更适合 GPU 或内置规则引擎);上下文超长的细分原因;
  阶梯混合判定(规则未命中再升级模型);设置页实时显示"最近一次判定用了谁"。

## 14. 增补:下线 `judge_fallback`(2026-12-03)

- **决定**:处理模式由三档收敛为 `off` / `on` 两档。`SafeguardsMode::JudgeFallback`、
  `unsupported_results_json()`、非流式与流式两处 `unsupported` 注入分支一并删除;设置页下拉去掉
  「诱导 CC 自带审查（注入 unsupported）」。对应测试(非流式/流式注入 unsupported、wire 形态)
  随行为删除。
- **原因**:§4.4 依赖的前提——CC 收到 `unsupported` 后转自带 judge——只对 CC ≤2.1.318 成立
  (LiteLLM 文档实测的 2.1.296)。逆向本机 2.1.332 确认:三方 base URL 下 `server_unsupported`
  与 `server_no_result` 走同一条"检查不了"路径(问用户/拒绝),既不闩锁也不回退本地分类器,
  详见 `dev-reference/cc-auto-mode-safeguards.md` §14.4a、§14.6-3。该模式在当前版本与 `off`
  无差别,留着只会误导。
- **存量配置**:`app_config.json` 里已存的 `"auto_mode_safeguards": "judge_fallback"` 经
  `#[serde(alias = "judge_fallback")]` 读作 `Off`,下次保存即写回 `"off"`。不做映射会让整个
  配置文件反序列化失败(provider 等其余配置一起读不出来),所以这一点由
  `legacy_judge_fallback_setting_reads_as_off` 守着。
- **顺带改的文案**:内置规则引擎的警示里"或 CC 自带审查"改为"或关闭本功能改由 CC 逐操作向
  你确认"——2.1.332 上 CC 在这条路径上已没有自己的分类器,原话容易被读成"CC 会自己审"。
- **设计教训**:该模式当初是按"角色名 `arbiterWithLocalFallback` + 日志串 classifies locally"
  推断出来的,没有验证 `unsupported` 分支。实测与推断矛盾时应先做最便宜的直接实验,而不是把
  未验证的推断做成功能项再写"落地时自然可验证"。

## 15. 增补:暂时停用模型判定(served / specified)(2026-12-03)

- **决定**:SwitchLM 判定器转发给模型判定的两档——「自动:由生成工具调用的模型自审」(served)
  与「指定模型」(specified)——暂时停用,设置页不再显示;只保留零成本的内置规则引擎。判定
  引擎的代码(prompt.rs、`judge_served`、`resolve_specified`、`translate_via_openai_capped`)
  与其测试原样保留。
- **原因**:2026-12-03 实测(dev-reference §14.5),在 Claude Code 的 settings.json `env` 里设
  `"CLAUDE_CODE_AUTO_MODE_SERVER": "0"` 会让 CC 恢复自带的安全审查——同样由模型逐条判定、
  同样消耗套餐额度(每条判定约 45K 输入 tokens)。两者互斥:设了该变量,CC 不再发 `safeguards`,
  SwitchLM 代审(含内置规则)都不再参与。同时提供两套模型判定只会增加困惑。**替代方案即设该
  变量。**
- **实现**:单一开关 `config::types::SAFEGUARDS_MODEL_JUDGE_ENABLED = false`(禁用原因与替代
  方案写在它的文档注释里),三个执行点:
  1. `store::load` 把存量配置里的 served / specified 归一为 builtin
     (`normalize_disabled_safeguards_judge`,只改内存、不回写磁盘);新装的默认值(served)同样归一。
  2. `set_auto_mode_safeguards` 在开关关闭时拒绝 served / specified,报错里给出替代方案
     (带开关参数的入口 `set_auto_mode_safeguards_with` 供测试两条路径)。
  3. `SettingsView.safeguards_model_judge_enabled` 把开关下发给前端;设置页据此过滤选项,并在
     内置规则的提示里给出替代方案。
- **测试**:`load_folds_disabled_model_judges_into_builtin`、`judge_normalization_follows_the_switch`、
  `set_auto_mode_safeguards_rejects_model_judges_while_disabled`。原有的 served / specified 端到端
  测试直接在内存状态上设判定器、不经配置加载,继续覆盖停用中的引擎代码。
- **重新启用**:把开关改回 `true`。设置页选项随后端下发的开关自动恢复;已被归一的存量配置不会
  自动还原,用户需重新选择。
- **顺带改的文案**:处理模式「关闭」的说明由"保持现状:CC 弹窗 + 逐操作确认"改为"SwitchLM 不介入,
  由 CC 自行处理"——设了上述变量后,关闭模式下 CC 用自带审查,不再弹窗。

## 16. 增补:决策器调试服务(2026-12-04)

- **决定**:设置页「CC Auto mode 安全审查」卡片右上角加「决策器调试」按钮。点击启动一个手动
  启停的本地 HTTP 服务(`127.0.0.1`,首选端口 6951、被占则向后递增),`POST /judge` 用内置
  规则引擎(§4.3)判一条命令会不会被阻断;再点一次停止。
- **只测规则引擎本身**:与 `settings.auto_mode_safeguards` 开关无关(off 时也能测),不调模型、
  不消耗额度、**不执行命令**(纯函数判定)。进程级单例、不持久化:应用重启后保持关闭。
- **请求**(JSON):`command`(Bash 命令)或 `input`(完整工具参数)二选一,`tool` 缺省 `Bash`。
  判定上下文可直接传 `context`(CC 的 `classifier_context` 原样),或用快捷字段 `cwd` / `home_dir` /
  `trusted_directories` / `case_insensitive_paths`(`cwd` → `live_cwd`,其余同名;与 `context`
  同时给出时快捷字段覆盖)。显式 null 视同未给;字段类型不对 → `400 {"error": ...}` 并点名
  字段——静默忽略写错的字段会给出误导性的"放行"。
- **响应**:`{"blocked": bool, "outcome": "flagged"|"not_flagged", "rule": 规则名|null,
  "explanation": 理由|null}`,与线上注入给 CC 的裁决同源(同一个 `judge_builtin`)。§18 起另带
  `source`(`builtin` / `custom`,放行为 `null`)。
- **实现**:`proxy/safeguards/debug.rs`(路由 + 解析 + 单例启停,测试 co-located);`server::serve_router`
  是从 `server::serve` 抽出的"绑定 + 端口递增 + serve",代理与调试服务共用;`commands.rs` 三个
  命令——`get_judge_debug_server`(端口|null;运行态只在后端进程里,界面重载 / 后台释放后重建时
  据此恢复按钮状态)、`start_judge_debug_server`(幂等)、`stop_judge_debug_server`。
- **页面示例按 shell 区分**:实测(`curl.exe` 直连回显服务器)`curl -d "{\"command\": ...}"` 的
  `\"` 转义在 git bash / cmd 下正确,在 PowerShell 5.1 / 7 下会把请求体拆坏(写成 `curl.exe` 也
  一样);PowerShell 用 `Invoke-RestMethod -Body '{...}'`(单引号原样)。设置页在两种示例间切换,
  Windows 默认 PowerShell。
- **测试**:`safeguards::debug`——解析 / 校验 / 上下文合并(oneshot 直调路由,裁决值手推)、启停
  生命周期(真实 TCP:幂等启动、停止释放端口、首选端口被占时递增;进程级单例故这些用例串行)。
  手测 / 批量 / 回归的测试方法见 `docs/cc-safeguard.md`。
- **Non-Goals**:不跟随设置的判定器(模型判定停用中,§15);不记日志、不进 request_log(调试
  响应即结果);不做纯文本请求体(2026-12-04 确认不需要)——各 shell 下 `curl -d "cmd"` 都免转义,
  但 malformed JSON 会被当成命令静默误判,须按 Content-Type 区分两种格式。

## 17. 增补:内置规则引擎的三个解析缺口(2026-12-04)

> 本节的词表自 §18 起位于 `src-tauri/assets/safeguards_rules.json`，算法仍在 `builtin.rs`。

在调试服务(§16)实测中发现三类系统性解析缺口——不是个别命令写法,按类修掉:

1. **越过根的 `..` 当"解析不了"跳过**:`normalize_path` 原本在 `parts.pop()` 遇空时返回
   `None`,导致 `rm -rf /..`、`rm -rf /../etc` 放行。按 POSIX 与 Win32 真实解析,越过根的
   `..` 钳在根(仍为 `/`)。
2. **命令名未归一**:`judge_bash` 只剥双引号、没去转义反斜杠 / 单引号 / `.exe` / 大小写,
   导致 `\rm`、`'rm'`、`rm.exe`、`FORMAT C:`、`MKFS.EXT4`、`DD` 被当成别的命令放行。
   新增 `command_name()` 统一归一。
3. **命令前的前缀 token 剥离过窄**:`strip_prefixes` 只认字面量 `"sudo "` 和 `"env "`+赋值,
   导致带选项的包装命令(`sudo -u root` / `sudo -n` / `doas` / `command` / `exec` / `time` /
   `nice` / `nohup` / `timeout`、带制表符或绝对路径)、纯赋值前缀(`FOO=1 rm`)、shell 关键字
   (`then` / `do` / `else` / `if` / `elif` / `while` / `until` / `!` / `{`)、子 shell 括号
   (`(rm …)`、嵌套 `((…))`)里的 `rm` 全被漏判。改为按 token 剥离 + 维护每个包装命令"带
   独立参数"的选项表(`WRAPPERS`);未列出的选项按开关跳过,防把 `sudo --non-interactive echo rm`
   里的 `echo` 吞掉而误报。

- **仍留作 v1 盲区(诚实边界)**:命令不在本段字面量里的形态(`xargs rm`、`find -exec` /
  `-delete`、`$(...)`)、另一门解释器里的字符串(`sh -c` / `cmd /c` / `powershell -Command` /
  `python -c`)、词法变形(`rm${IFS}-rf`、eval / alias / 函数体、case 分支、带空格的引号选项值)。
  另发现分段器不认 heredoc 正文(`cat <<'EOF'\nrm -rf /var/cache\nEOF` 会按命令判)——这是既有
  误报面,本次不改分段器。
- **测试**:`builtin.rs` 新增 5 组——`rule1_dotdot_past_root_is_clamped_to_root`、
  `command_name_forms_resolve_to_the_same_command`、`wrapper_prefixes_with_options_are_stripped`、
  `assignment_and_shell_keyword_prefixes_are_skipped`、`prefix_stripping_keeps_benign_commands_passing`。

## 18. 增补:规则外置为配置文件(2026-12-04)

- **决定**:§4.3 规则引擎的词表(系统目录、临时目录、删除类命令、包装命令及其选项、shell 关键字、
  裸盘前缀)与两条内置规则的开关 / 文案,从 `builtin.rs` 提到配置文件;并支持用户用正则新增拦截
  规则(`rules`)与放行例外(`allow_rules`)。完整设计见
  `docs/superpowers/specs/2026-12-04-safeguards-rules-config-design.md`。
- **两个文件**:内嵌默认 `src-tauri/assets/safeguards_rules.json`(随版本更新,不写磁盘)+
  用户覆盖 `<app_data>/custom_safeguards_rules.json`(稀疏,只写要改的部分),与 catalog 同构。
  用户文件按字段覆盖:名单支持 `{ "add", "remove" }` 增量,包装命令按 `name`、规则按 `id` 合并。
- **不变量**:默认配置下裁决与外置前逐条相同;`segment` 级放行只豁免当前段;配置出错不中断服务
  (保留上一份合法规则并点名出错字段)。
- **算法不外置**:路径归一化、引号分段、前缀剥离仍在 `builtin.rs`;§17 的解析缺口修复不因外置而回退。
- **实现**:2026-12-08 落地(`src-tauri/src/safeguards_rules.rs` + `RuleStore` 挂在 `AppStateInner` 上;调试服务
  读同一份规则库,新增 `POST /reload`,`/judge` 响应带 `source`)。测试方法见 `docs/cc-safeguard.md`「自定义规则」。
