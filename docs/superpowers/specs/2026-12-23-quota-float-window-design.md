# 套餐浮窗（quota-float）设计

- 日期：2026-12-23 初稿（以 egui 应用为宿主）；**2026-12-24 改写为 Tauri 宿主**（需求方决定「egui 的方案不采用了，还是基于 Tauri 这套 UI 体系来设计」，egui 版技术方案作废；§1 的产品决定沿用）。
- 状态：Windows 侧实施基线已定（关键行为与内存数字由一次性原型实测，附录 A）；Linux 侧待实测（§12）。下一步是实施计划。
- 范围：桌面置顶小窗本身的窗口、内容、数据、位置、交互、开关。代理、托盘行为、后台内存优化本身不在本文。
- 上游 spec：
  - `docs/superpowers/specs/2026-07-30-dashboard-available-quota-chips-design.md`（额度口径、阈值）
  - `docs/superpowers/specs/2026-07-31-usage-order-and-tray-plan-usage-design.md`（用量排序、托盘用量展示）
  - `docs/superpowers/specs/2026-08-14-background-webview-destroy-design.md`（后台 webview 销毁）

## 0. 背景与目标

SwitchLM 收进托盘后，想看各套餐还剩多少，只能右键托盘菜单或把主窗口叫出来。本功能加一个桌面置顶小窗，常驻显示每个套餐的剩余额度。

浮窗是 Tauri 应用里的**第二个网页窗口**（`WebviewWindow`），与主窗口共用一套界面体系（Vue 3 + `tokens.css` + 现有的额度口径函数）。代价是浮窗开着期间 WebView2 进程常驻，见 §13。

**目标**

1. 一眼看到每个套餐还剩多少。
2. 不挡事：小、置顶、不进任务栏、创建时不抢焦点、不出现错误尺寸的闪动。
3. 关掉就没了：开关关闭即销毁窗口，不留常驻开销。
4. 贴边不占地方：拖到屏幕左/右边缘自动收缩成几根竖线，悬停展开（§7）。

**非目标**：见 §14。

## 1. 已确认的产品决定

| 项 | 决定 |
|---|---|
| 显示范围 | 全部有用量数据的套餐，集合与排序跟「套餐用量」页一致 |
| 每行内容 | 「名称 + 一个数」。三档限制（5 小时 / 周 / 月）只显示 **5 小时档的剩余**（带回落，见 §4）；按量付费显示余额 |
| 悬停提示 | 每行有，复用概览页额度标签已有的提示文字（§4） |
| 贴边收缩条 | 浮窗拖到屏幕左/右边缘（拖动停 200 ms 后外框距工作区边缘 ≤ 8 逻辑像素）自动收缩成几根竖线；悬停 200 ms 展开回完整浮窗，移开 300 ms 收回；拖离边缘退出贴边（§7） |
| 竖线画法 | 一个套餐一根竖线：整条是有外框的长方形（高 = 100%），下段剩余填服务商色、上段已用填灰、外框同服务商色；低额度不改色（§7） |
| 按量付费的线长 | 固定 100 元 = 满格，超出封顶，下限 0（§7） |
| 厂商色 | 智谱蓝、火山橙、DeepSeek 紫、千问青、OpenCode 绿（§7） |
| 形态 | 置顶、无边框圆角、可拖动、不进任务栏、不抢焦点、记住位置和开关状态 |
| 入口 | 托盘菜单勾选项 + 设置页开关 + 浮窗上的 ✕（三处同一设置） |
| 默认 | 关闭 |
| 数据目录 | 与主窗口共用（实测拆开更费内存，§13） |

```
╭─────────────────────╮
│ 套餐余量         ✕ │  ← 标题栏 = 拖动区
│ 智谱 Pro       68% │
│ 火山 Coding    90% │
│ 阿里 Bailian   12% │  ← 低于 30% 橙色，低于 10% 红色
│ DeepSeek   CNY 48.77│
╰─────────────────────╯
```

约 210 逻辑像素宽（窗外四周各 6 像素透明边，见 §5）；高度随套餐数变化，最多显示 16 行。

## 2. 总体结构

浮窗页面是**独立入口**，窗口由后端一个模块全权管理。页面特有的动作是四个新命令（关闭、报行数、唤起主窗口、悬停展开/收回），其余数据都用现有命令拿。逐节确认时比较过三个方案，选「独立页面 + 后端管窗口」：

- 页面不加载路由、状态仓、Naive UI、网络字体 → 渲染进程最小（实测纯 HTML 约 20 MB）。
- 窗口生命周期、位置记忆、回屏是纯 Rust，可写单元测试。
- 浮窗只开放「拖动」相关权限。

被否决的另两个：同一单页应用按窗口标签分流（外壳依赖仍被加载、启动逻辑耦合）；页面自己管窗口（启动时位置会跳、开关状态两处存、权限面大）。

```
quota-float.html ─▶ src/quota-float/main.ts ─▶ QuotaFloat.vue
                                                   │ invoke
                         ┌─────────────────────────┼─────────────────────┬──────────────────┐
                         ▼                         ▼                     ▼                  ▼
                 quota_float_resize      quota_float_close       show_main_window   quota_float_hover
                 （按行数定尺寸）         （关闭并写回开关）       （唤起主窗口）     （悬停展开/收回）
                         └───────────────▶ src-tauri/src/quota_float.rs ◀─── 托盘勾选 / 设置页开关 / 启动
                                              窗口创建、销毁、位置记忆、回屏、贴边与展开
```

| 位置 | 职责 |
|---|---|
| `src-tauri/src/quota_float.rs`（新） | 窗口参数、创建/销毁、尺寸公式、位置记忆与回屏、贴边/悬停展开状态机、统一开关入口 `set_enabled`、窗口事件处理 |
| `quota-float.html` + `src/quota-float/main.ts`（新） | 浮窗页面入口：只挂一个组件 |
| `src/quota-float/QuotaFloat.vue`（新） | 浮窗组件：外观、轮询、命令调用、两种布局（完整 / 竖线） |
| `src/quota-float/rows.ts`（新） | 纯函数：`floatRows` 把用量快照变成行（复用 `deriveQuotaChips`）；竖线的剩余比例与厂商色键 |
| `src/lib/vendors.ts`（新） | 从 `selectLabel.ts` 拆出的厂商判定纯函数（避免把 Naive UI 带进浮窗） |

**改动清单**

| 文件 | 改动 |
|---|---|
| `src-tauri/src/quota_float.rs`（新） | 浮窗模块（上表第一行） |
| `src-tauri/src/config/types.rs` | `Settings` 加 `quota_float_enabled`、`quota_float_pos`、`quota_float_dock`；`WindowPos`、`QuotaFloatDockState { edge, y }` 类型；`impl Default` 与现有测试字面量同步 |
| `src-tauri/src/commands.rs` | `SettingsView` 加 `quota_float_enabled`；新命令 `set_quota_float`、`quota_float_resize`、`quota_float_close`、`show_main_window`、`quota_float_hover`；`quit_app` 退出前 flush 浮窗位置 |
| `src-tauri/src/lib.rs` | 注册命令；`setup` 末尾按开关创建浮窗；`on_window_event` 加 `quota-float` 分支转给 `quota_float::on_window_event` |
| `src-tauri/src/tray.rs` | 规格与菜单加「套餐浮窗」勾选项；`quota_float` 菜单事件；退出前 flush 浮窗位置 |
| `src-tauri/capabilities/quota-float.json`（新） | 浮窗权限（§6） |
| `quota-float.html`、`src/quota-float/{main.ts,QuotaFloat.vue,rows.ts,rows.test.ts}`（新） | 浮窗页面与单测 |
| `src/lib/vendors.ts`（新）、`src/lib/selectLabel.ts` | 厂商判定拆出，原处转出 |
| `src/lib/quotaUtils.ts` | 改从 `vendors.ts` 引 `isUsageSupportedVendor` / `hasUsageAdapter` |
| `src/lib/commands.ts`、`src/lib/types.ts`、`src/stores/system.ts`、`src/views/Settings.vue` | 命令封装、`SettingsView` 字段、`saveQuotaFloat`、设置卡片与事件监听 |
| `src/styles/tokens.css` | 新增 5 个厂商色 token（深浅两套，§7） |
| `vite.config.ts`、`package.json` | 多入口构建；`vitest` 开发依赖与 `test` 脚本（§11） |

## 3. 窗口与生命周期

**窗口参数**

```rust
WebviewWindowBuilder::new(app, "quota-float", WebviewUrl::App("quota-float.html".into()))
    .title("SwitchLM 套餐余量")   // 任务管理器 / 辅助功能可识别
    .inner_size(w, h)             // 逻辑像素；创建时先用 1 行尺寸 window_size(1) 占位
    .decorations(false)           // 无边框
    .transparent(true)            // 背景透明，圆角和阴影由页面自己画
    .shadow(false)                // 关掉系统阴影（Windows 11 上它还会给无边框窗口加 1px 边框和圆角）
    .always_on_top(true)
    .skip_taskbar(true)           // 不进任务栏
    .resizable(false)
    .maximizable(false)           // 不可缩放时双指/快捷键也不应变大
    .minimizable(false)           // 没有任务栏按钮，被最小化就找不回
    .focused(false)               // 创建时不抢焦点
    .visible(false)               // 先定位、页面报告行数后再显示（见下）
    .disable_drag_drop_handler()
    .build()
```

实测（附录 A）：无边框 + 透明 + 圆角 + 中文渲染正常；置顶回读为真；系统任务栏上只有主窗口那一个按钮；创建后未获焦点；`set_position(物理坐标)` 精确生效；拖动与双击标题栏符合预期。

**创建顺序与首帧契约**（避免「先以错误尺寸闪一下」）

1. 以不可见状态创建窗口（初始尺寸：普通态 `window_size(1)`，记住了贴边状态则 `strip_size(1)`，§7），按记忆的普通位置或贴边位置定位（§5、§7），同时挂一个 2 秒兜底定时器。
2. 页面在每次数据加载完后调用 `quota_float_resize(rows: u32)`（`rows` = 要显示的数据行数；空状态那行占位算 1）。**第一次调用**时后端取消兜底定时器，按当前形态（普通 `window_size(rows)` / 贴边未展开 `strip_size(rows)`）设尺寸并 `show()` 窗口。
3. 之后的调用：尺寸不变就什么都不做；变了就更新尺寸并按 §5「行数变化」保持在工作区内。窗口已不存在时静默返回 `Ok(())`。
4. 兜底：2 秒内没收到第一次调用（例如开发服务器没起、页面脚本出错），定时器按当前形态的 1 行尺寸设尺寸并显示；之后页面才上报的话按第 3 条正常调整。
5. 前端不做单独的「就绪」命令：第一次数据加载后就会调 `quota_float_resize`，它既是尺寸上报也是首帧显示信号。（附录 A 里的 `float_ready` 是原型自带的测量命令，不属于设计。）

**统一开关入口**

`quota_float::set_enabled(app, enabled)`：写设置并落盘 → 开则 `ensure_window`，关则 `destroy_window` → 发事件 `quota-float-changed` → 立刻重建托盘菜单。所有入口只调它：

| 触发 | 处理 |
|---|---|
| 启动时设置为开 | `setup` 末尾 `ensure_window`（窗口按上面顺序显示，不抢焦点） |
| 托盘勾选 | `on_menu_event` 的 `quota_float` 项 → 异步 `set_enabled(!当前值)` |
| 设置页开关 | 命令 `set_quota_float(enabled)` → `set_enabled` |
| 浮窗 ✕ | 页面 `invoke("quota_float_close")` → `set_enabled(false)` |
| Alt+F4 / 系统关闭 | 窗口事件 `CloseRequested` → `prevent_close()` + 异步 `set_enabled(false)`（销毁由 `set_enabled` 统一做） |

- 关闭是**销毁窗口**（`destroy()`），不是隐藏。
- 贴边收缩与悬停展开只是同一个窗口的形态变化（§7），不触发创建/销毁。
- **串行化**：`set_enabled` 全程持有一把进程级异步互斥锁（锁内：读当前值 → 比对是否需要动手 → 写设置落盘 → 建/毁窗口 → 发事件 → 重建托盘菜单）。并发调用排队执行、按到达顺序生效，最终状态等于最后一次调用的值。锁内先比对当前设置与窗口现状（开且窗口在 / 关且窗口不在算已满足），满足则空操作。
- 关闭时先收位置再销毁：在锁内取消 500 ms 写盘定时器、取出待写位置，与 `enabled = false` 合并在同一次配置写里一次落盘，然后才 `destroy()`（§5）。
- 快速反复开关：销毁是异步的，标签可能尚未释放，`ensure_window` 的创建失败就每 50 ms 重试，最多 10 次，仍失败只记日志。
- 与现有逻辑的关系：
  - 后台内存优化（`idle_destroy.rs`）只看 `"main"`，不用改。浮窗开着时主窗口照样能被销毁，主页面的渲染进程照常退出（实测 1 秒内）。
  - 应用已有的 `ExitRequested { code: None } → prevent_exit`（`lib.rs`）保证「主窗口已销毁时再关浮窗」不会让代理和托盘退出。
  - 应用退出（托盘「退出」/ `quit_app`）在 `app.exit(0)` 之前先 flush 待写的浮窗位置（§5）；系统会话结束（`WM_ENDSESSION` 硬退出，`lib.rs` 的 `Exit` 分支）或进程被强制结束时来不及 flush，丢最后 500 毫秒内的位置。

## 4. 内容与数据

**行从哪来**：`src/quota-float/rows.ts` 的 `floatRows(usage, providers, order) -> FloatRow[]`，直接复用概览页额度标签的函数 `deriveQuotaChips`（`src/lib/quotaUtils.ts`）。下列规则全部沿用，**不新写口径**：

- 哪些套餐有行、排序（按 `usage_order`，未列者排最后、保持配置顺序）。
- 三档套餐取 5 小时 → 周 → 月第一个有值的窗口；剩余 = max(0, 100 − 已用%)。
- 按量付费取 `remaining`。
- 颜色阈值（见下表）。

前置改动：`quotaUtils.ts` 依赖的 `isUsageSupportedVendor` / `hasUsageAdapter` 目前在 `selectLabel.ts`（该文件引了 Naive UI 的 `NEllipsis`）。把它们挪到新文件 `src/lib/vendors.ts`，`selectLabel.ts` 原样转出（其它引用不动），`quotaUtils.ts` 改从 `vendors.ts` 引 `isUsageSupportedVendor`。

**每行显示**

| 情况 | 数值列 | 颜色 |
|---|---|---|
| 套餐 | `68%`（不带「剩」字，最多一位小数） | 剩余 < 10% 红，< 30% 橙，其余正文色 |
| 按量付费 | `CNY 48.77`（两位小数） | 余额 ≤ 0 红，< 10 橙，其余正文色 |
| 查询失败 | 短词，见下表 | 灰 |
| 有数据但读不出数 | `无数据` | 灰 |
| 暂不支持用量查询 | `不支持` | 灰 |

数值列的取值：`FloatRow.value` 对能算出数的行取 `deriveQuotaChips` 文本去掉前缀「剩 」（与 `deriveNodeQuota` 的裸数值同格式）；其余行取占位文字。

**失败短词**（小窗放不下长文案；完整原因在悬停提示和「套餐用量」页）

| `error.kind` | 短词 | 对应现有文案（`src/lib/usageError.ts`） |
|---|---|---|
| `auth` | 认证失败 | 认证失败，请检查密钥 |
| `not_configured`，厂商是 `qianwen-token` | 未登录 | 请先完成应用内登录 |
| `not_configured`，其它厂商 | 未配置 | 未配置密钥 |
| `not_subscribed` | 未订阅 | 未订阅套餐 |
| `network` | 网络异常 | 网络异常，稍后自动重试 |
| `parse` | 解析失败 | 响应解析失败 |
| `unsupported` | 不支持 | 不支持用量查询 |
| 其它或未知 | 查询失败 | 查询失败 |

**悬停提示**：每行 `title` 属性直接用 `deriveQuotaChips` 产出的 `tooltip` 文案，不新写。套餐行如「5 小时窗口：可用 68%（已用 32%），重置于 …」；按量付费行「按量付费余额（耗尽停机）」；失败行是完整文案加后端 `detail`。原生提示是独立的系统小窗，可以超出浮窗边界（实测向右超出 700 像素仍完整显示）。

**名称**：只显示 `provider.display_name`，不拼厂商名。过长时末尾省略（`text-overflow: ellipsis`；全名在本行悬停提示里）。egui 版草案写的是中间省略，网页没有现成支持，不手写测量。

**刷新**

- 页面启动时调用 `get_settings` 读 `usage_refresh_interval_secs`（与设置页同夹取范围，默认 60 秒），立即拉一次数据，之后按该间隔轮询三个现有命令：`get_all_usage`、`get_providers`、`get_usage_order`。
- 后端用量缓存 60 秒，托盘也每 15 秒拉同一份，**浮窗不增加任何上游请求**。
- 某一轮失败静默，下一轮重试（沿用 `usePolling` 的约定）。

**空与溢出**：没有任何行时显示一行 `暂无用量数据`（灰，按 1 行算高）。超过 16 行时在浮窗内滚动（`max-height: 16 × 22px`）。

**外观**

- 面板：宽 210 逻辑像素，圆角 8，1 像素边框，底色 `--sl-panel`；窗外四周各 6 像素透明边放 CSS 阴影。
- 配色全部取自 `src/styles/tokens.css`（全应用只有这一份）：正文 `--sl-ink`、占位 `--sl-text-3`、偏低 `--sl-cool`、告警 `--sl-trip`、面板 `--sl-panel`、边框 `--sl-line`；深浅色由 `prefers-color-scheme` 自动切换。
- 字体用 `--sl-font-sans` 的系统回退（Microsoft YaHei UI / PingFang SC / system-ui）。**不加载主界面 `index.html` 里的 Google 字体**，浮窗不发任何网络字体请求。
- 主题：主界面目前也只跟随系统（`App.vue` 的 `isDark` 来自 `matchMedia("(prefers-color-scheme: dark)")`，没有应用内主题开关），所以两边一致；将来若加应用内主题切换，两处要一起改。

## 5. 尺寸、位置与记忆

**尺寸**：`window_size(rows) -> (f64, f64)`（逻辑像素），纯函数、可单测：

- 宽 = 222（面板 210 + 两侧各 6 透明边）。
- 高 = 50 + 行数 × 22；行数夹在 1..=16（标题栏 26、上下内边距 12、阴影留白 12；最多 16 行 → 高 402）。

**位置记忆**

- `Settings.quota_float_pos: Option<WindowPos>`（`WindowPos { x: i32, y: i32 }`，窗口左上角，**物理像素**）。`#[serde(default, skip_serializing_if = "Option::is_none")]`：没有值时不写入配置文件，旧配置直接可读。用物理像素，跨不同缩放比例的显示器搬动后仍能回到原处。
- 保存时机：窗口事件 `Moved(pos)` 到来、且窗口当时可见且未最小化时（创建期的隐藏定位、Win+D 收起等噪声一律忽略）记下待写位置，并把写盘推迟 500 毫秒（重入就重新计时）；定时器到点把位置写入设置并落盘，此时不再核对可见性。
- 关闭浮窗（`set_enabled(false)`）时：在 `set_enabled` 的锁内取消写盘定时器、取出待写位置，与 `quota_float_enabled = false` 合在**同一次**配置写里落盘，再销毁窗口（§3）。
- 防抖定时器和关闭时的 flush 都只改 `quota_float_pos` 这一个字段（读-改-写都在配置写锁内），两者先后交错也不会互相覆盖。
- 贴边态的贴靠边与纵向位置存在 `Settings.quota_float_dock: Option<QuotaFloatDockState { edge: "left" | "right", y: i32 }>`（y = 小条顶边物理像素），规则见 §7；贴边态只更新它，`quota_float_pos` 保持普通浮窗的最后位置。两项都在关闭/显式退出时一起 flush。
- 显式退出（托盘「退出」、`quit_app`）在 `app.exit(0)` 之前先 flush 待写位置。剩余的丢失窗口只有：进程被强制结束（崩溃、任务管理器结束、系统会话结束），丢最后 500 毫秒内的位置。

**恢复时的回屏**

Tauri 2.11.5 直接提供每台显示器扣除任务栏后的工作区（`Monitor::work_area()`，实测 2080 高的屏可用区为 1984）以及位置、尺寸、缩放比例，所以回屏是跨平台的纯函数，不调系统接口：

- `clamp_to_work_area(pos, logical_size, monitors, primary) -> (i32, i32)`：
  - 对每台显示器 i 用它**自己的**缩放比例 sᵢ 把 `logical_size` 换成物理尺寸（四舍五入），与工作区求交集面积；选面积最大的那台。
  - 用选中显示器的 s 得到最终物理尺寸，把窗口夹进它的工作区：在工作区内不动；部分出界拉回；窗口比工作区大就贴左上角。
  - 所有交集面积都是 0（显示器拔了）→ 回退主显示器。
  - 运算用 `i64`，兼容副屏负坐标。位置坐标来自 `outer_position` / `Moved`（物理像素），与 `set_position(PhysicalPosition)` 同一坐标系。
- `default_position(logical_size, primary)`：主显示器工作区右下角，留 16 逻辑像素（按该屏缩放换算）边距。实测默认位置会和 Windows 通知弹出区重叠，拖走一次就记住了。

**行数变化**：`quota_float_resize(rows)` 更新尺寸后，若窗口底边超出当前显示器工作区（例如浮窗停在右下角时新增了一个服务商），把窗口整体上移，保证完整可见。不移动已在屏幕内的窗口。

**Wayland**：不支持指定和读取窗口位置，由系统摆放，`Moved` 只会给出无意义的 `(0, 0)`。Linux 上若会话是 Wayland（环境变量 `XDG_SESSION_TYPE=wayland` 或存在 `WAYLAND_DISPLAY`），创建时不调 `set_position`（交给合成器），也不记录 `Moved`、不写 `quota_float_pos`。判定与效果列入 Linux 待实测（§12）。

## 6. 交互

| 操作 | 行为 | 状态 |
|---|---|---|
| 按住标题栏拖动 | 移动窗口。标题栏（及其文字）带 `data-tauri-drag-region`，Tauri 的拖动脚本在按下时发 `start_dragging` | 实测：拖动 120×84 像素，位移一致 |
| 点 ✕ | 关闭浮窗（§3）。按钮元素会拦住拖动脚本，点它不会变成拖窗口（源码核实） | 与关闭同一入口 |
| 双击标题栏 | 无动作（脚本会发 `internal_toggle_maximize`，Tauri 先判断窗口是否可缩放，不可缩放即空操作） | 实测：尺寸、位置不变 |
| 点某一行 | 显示并聚焦主窗口，不跳转页面。命令 `show_main_window` → `idle_destroy::summon_main_window` | 命令与现有唤起逻辑同路 |
| 悬停某一行 | 该行高亮；显示悬停提示（§4） | 提示可超出窗口：实测 |
| 拖到屏幕左/右边缘松手 | 收缩成贴边小条（§7） | — |
| 鼠标停在小条上 200 毫秒 | 展开回完整浮窗；移开 300 毫秒收回（§7） | — |
| 拖动小条 | 沿边缘上下移动；松手仍靠边则保持贴边，拖离边缘则变回普通浮窗（§7） | — |
| 行数超过 16 | 浮窗内滚动 | — |

浮窗权限（新 `capabilities/quota-float.json`，`windows: ["quota-float"]`）：只给 `core:window:allow-start-dragging`、`core:window:allow-internal-toggle-maximize`（后者保证双击是安静的空操作，而不是权限报错）和 `core:event:allow-listen` / `core:event:allow-unlisten`（监听形态事件）。

## 7. 贴边收缩条

浮窗的第二种形态：拖到屏幕**左/右边缘**自动收缩成几根竖线；鼠标悬停展开回完整浮窗。同一个窗口、同一份页面，只改窗口位置/尺寸、页面换布局；不新开 webview，内存数字不变（§13）。

**三种形态**

| 形态 | 说明 | 窗口尺寸（逻辑像素） | 记忆 |
|---|---|---|---|
| 普通浮窗 | 主形态 | `window_size(rows)`：宽 222，高 50 + 22n | `quota_float_pos`（左上角物理像素） |
| 贴边收缩（小条） | 贴在左/右工作区边缘的竖线组 | `strip_size(rows)`：高 52，宽 8 + 12n（= 12 + 8n + 4(n−1)） | `quota_float_dock = { edge, y }`（y = 小条顶边物理像素） |
| 贴边展开 | 鼠标悬停时的临时展开，就是完整浮窗 | `window_size(rows)` | 不记忆（临时态） |

**进入与退出**

- **拖动中贴边即钉住、松手才定**（2026-12-24 再调整）：
  - 普通浮窗被拖动时，窗口外框边缘一进入所在显示器工作区左/右边缘的 **8 逻辑像素**范围（与下面的判定同一条规则）并**停留 100 毫秒** → 立刻钉住：**窗口左上角移到小条贴边位置**（贴右边 = 工作区右缘 − 小条宽，贴左边 = 工作区左缘；纵向取那一刻的位置再夹进工作区），页面把小条画在窗口左上角、其余透明（事件 `quota-float-dock-preview { edge }`，只发给浮窗窗口）。停留期间离开范围 → 取消、什么都不发生（跨显示器拖动经过两屏交界不会闪一下贴边）。
  - **拖动中不改窗口尺寸**（2026-12-24 真机修复：系统拖动是模态移动循环，期间改窗口尺寸会被系统按原尺寸挡住、WebView2 内容也不跟着收敛，会出现"小条画在大深色面板里、圆角不对"，松手后才恢复）。钉住期间窗口仍是完整大小，只是左上角钉在小条位置、其余部分透明。
  - 钉住后**不响应鼠标移动**直到真正松开鼠标：钉住时结束系统拖动（Windows 发 `WM_CANCELMODE` 取消正在进行的移动循环；否则系统每次鼠标移动都先把窗口带到鼠标下，拉回之前偶尔会闪一帧在鼠标下——2026-12-24 真机反馈）。窗口停在钉住的左上角（窗口不跟鼠标、不被带出屏幕）；没有取消接口的平台退回在每次位置变化时立刻拉回。这期间悬停不响应（`quota_float_hover` 忽略）。
  - **真正松开鼠标才算结束**：Windows 查鼠标左键真实状态（`GetAsyncKeyState`）；没有跨平台接口的平台（Linux）退回「窗口静止 200 毫秒 = 松手」。松开时**才把窗口缩成小条尺寸**（左上角不动，画面无缝；按钉住位置重算一次贴边落位兜底），发 `quota-float-mode` 换成小条布局；之后拖小条、悬停展开等照常。
  - 因此「静止 200 毫秒」不再等于松手：拖动中按住不动不落位、不收缩、不收回。
  - 不经过钉住直接松手（进范围不到 100 毫秒就松手）走下面的松手判定，仍在边缘范围就按贴边落位。
- 松手判定（`Moved` 事件静默 200 毫秒后，且 Windows 上等到左键松开）：
  - 窗口外框贴住所在显示器工作区的**左或右边缘**（间距 ≤ 8 逻辑像素）→ 进入/保持贴边收缩态。
  - 否则 → 普通浮窗，按松手位置（§5 回屏规则）并记忆。这条也覆盖「把贴边小条往屏幕里拖松手」= 退出贴边：展开后的完整浮窗**近边与小条近边对齐**（贴右边则右缘对齐），拖离多远停多远，落位后保证不在 8 像素贴边范围内（2026-12-24 修复：此前展开时被夹回屏幕边缘，离开不到约 160 像素会先展开又立刻吸回贴边）。
  - **反方向（小条拖离边缘）不钉、不提前变**：仍是松手后才变回浮窗（拖动中小条跟着鼠标）。
- 贴在左边还是右边、纵向位置，随 `quota_float_dock` 记住；重启后若开关开着回到贴边收缩态（未展开）。
- 贴上/下边缘不触发（竖线只在左右边成立）。

**悬停展开**

- 鼠标进入小条并停留 200 毫秒 → 展开为完整浮窗；移开 300 毫秒 → 收回小条。两个延迟防鼠标路过边缘误触；延迟内移走/回来则取消展开/收回（可取消定时器，后到状态取消先到的）。
- 贴边钉住或松开那一刻鼠标正好压在小条上（拖到边缘时很常见）→ **这次不算悬停**：页面忽略这次「鼠标进入」，等鼠标离开小条一次之后再进入才展开。否则会先收边、随即又弹回完整浮窗（2026-12-24 修复）。开机恢复贴边小条同理。- 展开位置：贴边那侧的外缘对齐工作区边缘；纵向让小条矩形完整落在展开窗口内（小条对着展开窗口居中），超出工作区则夹回。这样窗口展开/收回时鼠标不会因窗口挪走而丢掉悬停。
- 展开态就是完整浮窗的交互：点行唤起主窗口、✕ 关闭、按住标题栏拖动——拖动中一旦拖离贴边范围（超过 8 像素）就**立刻退出贴边**（回到普通浮窗继续拖，不等松手），拖回边缘会重新钉住、松手收缩成小条；松手时仍在贴边范围内则保持展开（2026-12-24 修复：此前展开态拖动全程不判定，拖离再拖回一直卡在展开态不收缩）。
- 小条上没有 ✕、不能点行；Alt+F4 照常关闭（§3 的 `CloseRequested` 路径）。

**协议与状态**

- 页面检测 `mouseenter` / `mouseleave` → 调 `quota_float_hover(over: bool)`；200 / 300 毫秒延迟由页面用可取消定时器实现，`quota_float_hover` 立即生效。后端维护形态状态（`docked`、`expanded`、`edge`），变化时发事件 `quota-float-mode { docked, expanded, edge, pointer_inside }`（非贴边时 `edge` 为 `null`；`pointer_inside` = 形态变化那一刻鼠标是否在浮窗矩形内，查不到按否；页面只在「变成小条」（含松开解锁再发一次）时用它决定这次悬停算不算数），页面据此切换布局（完整 / 竖线）。
- 拖动中钉住走独立事件 `quota-float-dock-preview { edge }`（只发给浮窗窗口）：`edge` 为 `left` / `right` = 页面把贴边小条画在窗口左上角、其余透明（窗口仍完整大小、左上角已被钉到小条位置）；页面收到 `quota-float-mode` 时丢弃预览、以形态为准。离开贴边范围不会发预览（停留没到就取消，页面没变过）。
- `quota_float_resize(rows)` 不变：后端按当前形态选尺寸（贴边且未展开 → `strip_size(rows)`；否则 `window_size(rows)`）并保持在工作区内；**返回值是当前形态**（同 `quota-float-mode` 的载荷），页面首帧靠它初始化布局，不另设查询命令。
- 贴边态下 `Moved` 只更新 `quota_float_dock.y`（同样 500 ms 防抖、关闭/退出前 flush，§5）；`quota_float_pos` 不动。
- 拖到另一块屏的左右边缘松手 → 贴那块屏的边缘（`edge`/`y` 随之更新）。重启恢复贴边时，按 `y` 落在纵向包含它的显示器的工作区（找不到则主显示器）。

**画法**（已确认）

- 每根竖线 = 一个套餐，顺序同完整态（`floatRows` 的结果）。四周留白 6，竖线 8 宽 × 40 高，线间距 4；n 根时小条宽 8 + 12n（1 根 20、4 根 56、16 根 200），高 52。
- 竖线是一个有外框的竖直长方形（高 40 = 100%）：
  - 下段 = **剩余**，从底往上填充，填**服务商色**；长度 = 剩余比例 × 40。套餐 = 剩余 %；按量付费 = `clamp(remaining / 100, 0, 1)`，常量 `BALANCE_FULL_CNY = 100.0`。
  - 上段 = **已用**，灰色（`--sl-line`）。
  - 外框 1 像素，与服务商色同色（把整条罩起来）。
  - 低额度**不改色**：剩余越少就是彩色段越短。
- 厂商色板（新增 5 个 token 到 `tokens.css`，深浅两套；只用于 CSS，不进 Naive UI 主题覆盖）：

| 厂商 | token | 浅色 | 深色 |
|---|---|---|---|
| 智谱 `zhipu` | `--sl-vendor-zhipu` | `#3b5bdb` | `#5b7cfa` |
| 火山 `volcengine-agent` / `volcengine-coding`（同色） | `--sl-vendor-volcengine` | `#d97706` | `#f0b429` |
| DeepSeek `deepseek` | `--sl-vendor-deepseek` | `#7c3aed` | `#a78bfa` |
| 千问 `qianwen-token` | `--sl-vendor-qianwen` | `#0d9488` | `#2dd4bf` |
| OpenCode `opencodego` | `--sl-vendor-opencode` | `#1f9d63` | `#3fd17f` |

- 占位行（查询失败 / 无数据 / 不支持）：画一根**灰色空框**竖线（只有灰框，不填色、不用厂商色）。
- 小条外观：底色 `--sl-panel`，圆角 4；无标题栏、无文字。每根线的悬停提示与该行在完整态的提示相同（原生 tooltip）。
- 一行都没有时（没有任何可显示的套餐）：画 1 根灰色空框。

## 8. 开关与入口

- 设置项 `Settings.quota_float_enabled: bool`，`#[serde(default)]`，默认关。旧配置缺字段按关读。
- **托盘菜单**：`TrayMenuSpec` 加 `quota_float_enabled: bool`；菜单在「套餐用量」之后加 `CheckMenuItem::with_id(app, "quota_float", "套餐浮窗", true, spec.quota_float_enabled, None::<&str>)`，之后是分隔符和「退出」。`on_menu_event` 加 `"quota_float"` 分支 → 异步 `set_enabled(!当前值)`。`set_enabled` 每次变更都立刻重建托盘菜单，不等 15 秒的定时刷新。
- **设置页**：在「用量刷新间隔」之后加一张 `NCard`「套餐浮窗」，一个 `NSwitch`（`system.settings?.quota_float_enabled ?? false`）加一句说明：
  > 在桌面显示一个置顶小窗，常驻显示各套餐剩余额度，刷新跟随用量刷新间隔。浮窗开着时界面进程常驻，约多占 150 MB 内存。
- **一致性**：`set_enabled` 每次改变状态都 `app.emit("quota-float-changed", enabled)`；`Settings.vue` 挂载时 `listen("quota-float-changed", () => system.loadSettings())`，卸载时取消监听。这样在浮窗上点 ✕ 或按 Alt+F4 时，正开着的设置页开关会同步变为关。托盘菜单的重建调用的是 15 秒定时刷新用的同一个 `refresh_tray_menu`（从当前状态整份重算规格），多调一次无副作用；设置页开关的值只来自 `system.settings`（`loadSettings()` 取得），不做乐观更新，事件触发的重读与手动操作后的重读互相幂等覆盖。
- `stores/system.ts` 加 `saveQuotaFloat(enabled)`（沿用「改完重新读设置」的既有模式）；`lib/commands.ts` 加 `setQuotaFloat`、`resizeQuotaFloat`、`closeQuotaFloat`、`showMainWindow`、`hoverQuotaFloat`；`lib/types.ts` 的 `SettingsView` 加 `quota_float_enabled: boolean`。

## 9. 平台差异

| 能力 | Windows | X11 | Wayland |
|---|---|---|---|
| 置顶 | 实测 | 待实测 | 取决于合成器 |
| 不进任务栏 | 实测（任务栏只有主窗口 1 个按钮） | 待实测 | 待实测 |
| 创建时不抢焦点 | 实测 | 待实测（tao 在 GTK 层开启时不接受焦点） | 待实测 |
| 透明背景 | 实测 | 需要合成器，待实测 | 需要合成器，待实测 |
| 指定 / 记忆位置 | 实测 | 待实测 | 不支持（系统摆放，不记忆） |
| 工作区回屏 | 实测（Tauri 给出工作区） | 待实测 | 不适用 |
| 贴边收缩 / 悬停展开（§7） | 待实测（实现后冒烟） | 待实测 | 待实测（位置不支持，大概率不可用） |

本机只装了 Windows 编译目标，Linux 相关结论必须到 Linux 上实测。

## 10. 边界情况

- 没有任何用量数据 → 一行 `暂无用量数据`。
- 行数很多 → 最多 16 行，其余滚动。
- 拖动后 500 毫秒内关闭 → 关闭时立即保存。
- 拖动后 500 毫秒内进程被强制结束（或系统会话结束）→ 丢最后一次位置，下次出现在上一次保存的位置（显式退出会先 flush，见 §5）。
- 拔掉浮窗所在的显示器 → 下次创建时夹回主显示器。
- 快速反复开关 → 创建失败按 §3 重试。
- 页面 2 秒内没上报行数 → 按 1 行尺寸显示（兜底）。
- 悬停 200 毫秒内移开 → 不展开；移开 300 毫秒内移回 → 不收回。
- 拖到边缘松手后鼠标仍压在小条所在位置 → 不展开，等鼠标离开小条一次。
- 拖动经过两块显示器的交界 → 不闪贴边（要在 8 像素范围内停留 100 毫秒才钉住）。
- 贴边钉住后还按着鼠标继续移动 → 小条不动、不被带出屏幕、不触发悬停；松开才缩成小条尺寸并定在钉住的位置。
- 拖动中按住不动（鼠标没松）→ 不落位、不收缩、不收回；真正松开才判定（Windows 查真实按键；Linux 仍按静止 200 毫秒）。
- 钉住期间窗口仍是完整大小（其余透明）：透明部分只在按住鼠标拖动的那段时间覆盖桌面，松手立刻缩成小条。
- 小条拖离边缘一点点（超过 8 像素）松手 → 就在原处展开成浮窗，不弹回。
- 悬停展开的完整浮窗被拖离边缘 → 拖动中立刻退出贴边（普通浮窗）；拖回边缘重新钉住、松手收缩成小条。
- 贴边展开中行数变化 → 按展开尺寸 `window_size(rows)` 重设并保持在工作区内；收回后按新行数算 `strip_size(rows)`。
- 贴边态下没有任何可显示的套餐 → 小条画 1 根灰色空框（按 1 行算）。
- 开机自启且开关开着 → 浮窗随启动出现、不抢焦点（后台启动进程已实测；真开机自启待验证）。
- 按 Win+D（显示桌面）/ Win+M（全部最小化）→ 浮窗会被一起收起；再按一次 Win+D 会恢复所有窗口，所以能找回。待实测；若实测找不回，再加自动还原。
- X11 上拔掉浮窗所在的显示器 → 可能出现在屏幕外，且没有任务栏入口；取消勾选再勾选可重新按默认位置出现。已知限制，先不处理。

## 11. 测试

**Rust 单元测试**（与 `quota_float.rs` 同文件）

| 被测函数 | 用例 |
|---|---|
| `window_size` | 0 行、1 行、16 行、20 行封顶 |
| 选显示器与拉回屏内 | 区内不动；部分出界拉回；完全出界回退主显示器；负坐标副屏；窗口比工作区大贴左上角；选重叠面积最大的显示器；跨不同缩放比例的两屏边界（例如 1.0 + 2.0，各类按自己的缩放算重叠） |
| `default_position` | 右下角，留边距，按缩放换算 |
| `strip_size` | 0 行（按 1 根算）、1 行（宽 20）、4 行（56）、16 行（200）封顶；高恒 52 |
| 贴边判定 `dock_edge` | 外框距左边缘 ≤ 8 → 左边；距右 ≤ 8 → 右边；都不靠 → 不贴边；两侧同时满足（窄屏）取更近的一侧 |
| 展开位置 `expanded_rect` | 外缘对齐工作区边；纵向包住小条矩形；靠屏边时夹回工作区 |
| 拖动中贴边预备 `dock_arm_step` | 进范围 → 开始停留计时；同一边不重置；换边重新计时；离开 → 取消；不在范围无事 |
| 鼠标按键查询 `pointer_left_down` | Windows 返回 Some（能查真实左键状态）；其它平台 None（退回「静止 200 毫秒 = 松手」） |
| 退出贴边落位 `undock_position` | 贴右边展开后右缘与小条右缘对齐，贴左边左缘对齐；纵向超出工作区时夹回；落位后 `dock_edge` 必须为空（不再被判成贴边） |
| 鼠标是否在窗口内 `rect_contains` | 内部、压在边上、外部 |
| 设置读写 | 旧配置缺字段可读；默认关；位置/贴边状态为空时不写入文件；`WindowPos`、`QuotaFloatDockState` 读写往返；两项互不覆盖 |
| `tray_menu_spec` | 勾选状态与设置一致（开、关两种） |

**前端单元测试**（新增 `vitest` 开发依赖，`pnpm test` 跑 `vitest run`，node 环境、不引 DOM）：

| 被测 | 用例 |
|---|---|
| `floatRows`（`src/quota-float/rows.ts`） | 套餐行取裸数值（去掉「剩 」）；按量付费保留 `CNY 48.77`；`无数据` / `不支持` 占位；空列表返回空数组（页面显示 `暂无用量数据`）；顺序沿用入参顺序 |
| 失败短词映射 | `auth` / `not_configured`（`qianwen-token` 得「未登录」，其它厂商得「未配置」）/ `not_subscribed` / `network` / `parse` / `unsupported` / 未知 kind（得「查询失败」） |
| `stripFill`（`rows.ts`，贴边竖线） | 套餐：剩余比例 = max(0, 100 − 已用) / 100；按量付费 = `clamp(remaining / 100, 0, 1)`（48.77 → 0.4877，100 → 1，负数 → 0）；厂商色键（火山 agent/coding 同一键，未知厂商 → null） |

行派生本身来自现有的 `deriveQuotaChips`，不新增口径；轮询间隔等挂载期行为走下面的冒烟。

**手工冒烟（Windows）**

1. 托盘勾选 → 浮窗出现；取消勾选、✕、Alt+F4 → 消失，且托盘勾选和设置页开关同步。
2. 拖动后重启，位置不变。
3. 三档套餐只显示 5 小时档；按量付费显示余额；颜色阈值；行顺序与「套餐用量」页一致；悬停提示能超出浮窗边界。
4. 主窗口收进托盘 5 分钟后被销毁，浮窗仍在并继续刷新；点行 → 主窗口出现并置前。
5. 开机自启且开关开着 → 浮窗出现，不抢焦点。
6. 多显示器：拖到副屏重启仍在原处；拔掉副屏后回到主屏内；两块屏缩放比例不同时窗口在屏内。
7. 浮窗开着时任务栏只有主窗口一个按钮；看一眼 Alt+Tab 是否出现浮窗。
8. 拖到左/右边缘松手 → 收成小条；悬停 200 毫秒展开、移开 300 毫秒收回；展开态把浮窗拖离边缘松手 → 变回普通浮窗；拖小条沿边上下；重启后贴边态、贴边位置不变。竖线颜色按厂商、彩色段长度与数值一致、占位行为灰色空框、悬停提示正确。
9. 贴边即钉住、松手才定：按住浮窗拖到边缘，边缘碰边约 0.1 秒就变成贴边小条；手还按着继续移动鼠标，小条不动、不被带出屏幕、不弹出悬停；松开鼠标位置定住，之后拖小条、悬停照常。往回拖出边缘范围不会误钉、跨两块显示器拖动不在交界处闪贴边；松手后鼠标压在小条上不自动展开，移开再进入才展开；小条拖离边缘一点点松手在原处展开、不弹回。

**Linux**（X11、Wayland 各一遍）：§9 里标「待实测」的各项；Wayland 下确认 `quota_float_pos` 没有被写入（或没被写成 `(0,0)` 之类的垃圾值）。

## 12. 待验证

1. Linux X11 / Wayland：§9 标「待实测」的各项。
2. 真开机自启：浮窗不抢焦点。
3. 多显示器与缩放：跨不同缩放比例的显示器后重启能否回原处。
4. Win+D / Win+M 后能否找回；Alt+Tab 列表里是否出现浮窗。
5. 真实应用里浮窗开着时的内存：预期 150–200 MB（原型 148–158 MB；主程序另占 17 MB）。
6. 开发模式与打包：`pnpm tauri dev` 下 `quota-float.html` 从开发服务器加载（`WebviewUrl::App` 在开发模式拼到 `devUrl`，源码已核实）；`pnpm build` 产出 `dist/quota-float.html` 与 `dist/index.html` 并列（`rollupOptions.input` 多入口），`tauri build` 把整个 `frontendDist` 一起嵌入。
7. 贴边与悬停展开：200 / 300 毫秒延迟与 8 像素边缘阈值的手感；Windows 上无边框不可缩放窗口拖到屏幕边缘是否触发系统 Aero Snap（若触发看是否干扰贴边判定）；多屏边缘贴边与跨屏；Linux 贴边待实测。
8. 拖动中钉住不改窗口尺寸（系统模态移动循环里改尺寸会被挡住，已按 2026-12-24 真机反馈改成"钉位置、松手才缩尺寸"）；需真机确认松开一瞬间缩尺寸 + 换布局是否无缝（左上角不动、画面应无跳动）。Linux 上「松手才定」不可用（查不到按键状态，退回静止 200 毫秒）。

## 13. 代价（内存实测）

浮窗开着期间 WebView2 进程常驻。2026-12-24 一次性原型实测（私有内存，每 10 秒采样，方法见附录 A）：

| 状态 | 共用数据目录（本设计） | 浮窗独立数据目录（已否决） |
|---|---|---|
| 只有主窗口 | 181–185 MB | — |
| 主窗口 + 浮窗 | 196–207 MB | 312–315 MB |
| 主窗口销毁、只剩浮窗 | 148–158 MB | 139–162 MB |
| 两个都销毁 | 0（整组进程退出） | 0 |

- **不拆数据目录**：独立数据目录（`data_directory`）不会降低只剩浮窗时的常驻（同量级），两窗同开时反而多约 110 MB。主页面那份内存不拆也会随主窗口销毁释放：共用目录时两个页面在各自的渲染进程里，主窗口销毁后 1 秒内它的渲染进程消失。
- **常驻的大头是 GPU 进程和浏览器进程**（原型里 GPU 67–95 MB、浏览器约 30 MB，辅助约 22 MB），浮窗页面本身只有约 20 MB。真实应用长期运行后 GPU 进程会更大：2026-12-24 实测正式版（主窗口最小化、网页存活约 42 分钟）为 GPU 142.3、主页面渲染 76.6、浏览器 36.0、辅助 21.9、主程序 17.2 MB，合计 294 MB。
- 因此真实应用中「只剩浮窗」预计 150–200 MB、「主窗口 + 浮窗」预计约 300 MB（原型主窗口是刚加载的空壳，比真实应用轻，这两项是外推）。
- 浮窗关掉后 WebView2 整组退出，回到主程序自身约 17 MB —— 现有的后台内存优化行为不变。
- 这是网页内核的固定成本，设计上绕不开。要常驻回到主程序本身的大小，浮窗就不能用网页内核。
- 贴边收缩条与悬停展开用的是同一个窗口和同一份页面，不新增进程，内存数字不变。

## 14. 范围外

- 周 / 月档、重置倒计时、进度条（每行只有一个数；这些信息在悬停提示和「套餐用量」页）。
- 鼠标穿透、透明度调节、手动缩放、全局快捷键。
- 点行跳转到「套餐用量」页（当前只唤起主窗口）。
- 全屏应用（游戏、视频）时自动隐藏。
- X11 / Wayland 上的位置回屏与位置记忆。
- Alt+Tab 中隐藏浮窗（需要把浮窗设成主窗口的 owned 窗口；系统会在 owner 被销毁时一并销毁 owned 窗口，而主窗口会被后台内存优化销毁，浮窗会跟着没了）。
- 浮窗独立数据目录（实测否决，见 §13）。
- 贴上/下边缘的横向线条；点击小条展开（只悬停展开）；小条上直接显示文字或数字。

## 附录 A：一次性原型实测记录

2026-12-24，仓库外临时 Tauri 程序（tauri 2.11.5，debug 构建），不改 SwitchLM。Windows 11，显示器 3120×2080、缩放 200%、工作区 3120×1984。

- 主窗口：960×680 逻辑像素，加载 SwitchLM 当时构建的 `dist/`（后端命令不通，页面是空壳）。
- 浮窗：222×138 逻辑像素（对应 4 行），页面为纯 HTML/CSS（与真实浮窗的差异：少一个 Vue 运行时，渲染进程会再大几 MB），带 `data-tauri-drag-region` 和长文案 `title`。
- 采样：每 10 秒用 WMI 读 `Win32_Process.PrivatePageCount`，按浏览器进程（= 用户数据目录分组）归类 WebView2 子进程。
- 驱动：程序内定时器切换状态（建/毁主窗口、建/毁浮窗），外部脚本在固定时间点操作窗口。

**时序**（启动后秒）：2 建主窗口 · 45 建浮窗（共用目录）· 80 毁主窗口 · 101 注入拖动（120×84 像素）、双击标题栏 · 135 毁浮窗 · 170 建浮窗（独立数据目录）· 205 建主窗口 · 240 毁主窗口 · 275 毁浮窗 · 310 退出。

**结果**：见 §13 表。补充：主窗口销毁后 1 秒内的采样里只剩浮窗的渲染进程（约 20 MB）；拖到 (380, 284) 后双击标题栏，位置、尺寸均未变；两次「浮窗关闭」后的采样里 WebView2 进程全无。

**第二轮**（30 秒）：同时建主窗口与浮窗；UI Automation 读系统任务栏按钮，含 `probe` 的按钮 1 个（主窗口；分组名显示「1 个运行窗口」）；鼠标停在带长 `title` 的数值上 2.5 秒，顶部多出一个属于 `msedgewebview2` 的可见窗口（类名 `Chrome_WidgetWin_1`，740×52 物理像素），其右边界超出浮窗右边界 700 像素。

**窗口标志回读**（创建并显示后）：`focused=false`、`visible=true`、`always_on_top=true`、`resizable=false`、`outer_position=(260, 200)`（与设定一致）、`outer_size=inner_size=444×276`（逻辑 222×138 × 2）、`current_monitor.work_area=3120×1984@0,0`。原型自带的就绪标记命令（仅测量用，不属于设计）在创建后约 0.4 秒内到达。

## 附录 B：源码核实（tauri 2.11.5 / tao 0.35.3 / tauri-runtime-wry 2.11.4）

| 事实 | 出处 |
|---|---|
| `WebviewWindowBuilder` 有 `decorations / transparent / shadow / always_on_top / skip_taskbar / resizable / maximizable / minimizable / focused / visible / position / inner_size / disable_drag_drop_handler / data_directory / on_page_load` | `tauri-2.11.5/src/webview/webview_window.rs` |
| `transparent(true)` 同时设置窗口与网页透明 | 同上 `:1081-1088`；`tauri-runtime-wry/src/lib.rs` 调 `with_transparent` |
| `shadow(false)` → `with_undecorated_shadow(false)`；文档注明 Windows 上 `true` 会给无边框窗口加 1px 边框和 Win11 圆角 | `tauri-runtime-wry/src/lib.rs:1151-1160`；`view_window.rs:602-615` |
| `focused(false)` → Windows 首次显示用 `SW_SHOWNOACTIVATE`（`MARKER_DONT_FOCUS` 显示后清除）；Linux `accept_focus(false)`，首次绘制后恢复 | `tao/.../windows/window_state.rs:325-337`、`window.rs:1147`；`tao/.../linux/window.rs:83, 216-227` |
| `skip_taskbar(true)` → 创建后调 `ITaskbarList::DeleteTab`；Linux 为 GTK `set_skip_taskbar_hint` | `tao/.../windows/window.rs:1334, 1529-1533`；`tao/.../linux/window.rs:982` |
| `Monitor::work_area()`（Windows `GetMonitorInfo` 的 `rcWork`；Linux GDK workarea） | `tauri-2.11.5/src/window/mod.rs:56-98`；`tauri-runtime-wry/src/monitor/*.rs` |
| 拖动脚本注册为窗口插件的全局初始化脚本，注入所有 webview：`[data-tauri-drag-region]` 按下发 `start_dragging`；`detail==2` 发 `internal_toggle_maximize`，该命令先判断 `is_resizable()` | `tauri-2.11.5/src/window/plugin.rs:237-258`；`src/window/scripts/drag.js`；`plugin.rs:220-232` |
| `CheckMenuItem::with_id(manager, id, text, enabled, checked, accelerator)` 存在；`set_checked` 存在 | `tauri-2.11.5/src/menu/check.rs:49, 126` |
| `WebviewUrl::App(path)` 在开发模式拼到 `devUrl`，正式构建走 `tauri://localhost` | `tauri-2.11.5/src/manager/mod.rs:348-361` |
| `WebContext` 按 `data_directory` 分组；非 Linux 上该组最后一个 webview 销毁时分组从存储移除（Linux 为 WebKit 网络进程保留到进程结束） | `tauri-runtime-wry/src/lib.rs:2568-2593, 4776-4814` |
| 权限标识 `core:window:allow-start-dragging`、`core:window:allow-internal-toggle-maximize` | `tauri-2.11.5/permissions/window/autogenerated/reference.md` |
| 销毁最后一个窗口会触发 `ExitRequested { code: None }`，现有 `lib.rs` 已 `prevent_exit` | 现有代码；`2026-08-14-background-webview-destroy-design.md` §6.3 |

WebView2 进程模型（微软文档《Process model for WebView2 apps》）：每个用户数据目录对应一组进程（一个浏览器进程 + 渲染进程 + GPU 等辅助进程）；关闭最后一个 webview 后该组进程退出。

## 附录 C：口径来源

- `src/lib/quotaUtils.ts`：`deriveQuotaChips`（可见性、排序、占位、提示）、`deriveNodeQuota`（裸数值）、`statusFor`（阈值）、`LOW_BALANCE_THRESHOLD = 10.0`。
- `src/lib/usageError.ts`：`errorMeta`（kind → 文案）。
- `src/lib/selectLabel.ts`：`isUsageSupportedVendor` / `hasUsageAdapter` 的厂商名单（将挪到 `vendors.ts`）。
- `src/lib/types.ts`：`MIN_USAGE_REFRESH_SECS` / `MAX_USAGE_REFRESH_SECS` / `DEFAULT_USAGE_REFRESH_SECS`。
- `src-tauri/src/tray.rs`：`tray_menu_spec`。
- `src-tauri/src/usage/mod.rs`：`primary_used`（5 小时 → 周 → 月）。
- `src/styles/tokens.css`：配色与字体变量；§7 新增 5 个厂商色 token（`--sl-vendor-zhipu / volcengine / deepseek / qianwen / opencode`）。
- `src/quota-float/rows.ts`：`BALANCE_FULL_CNY = 100.0`（按量付费竖线满格金额，§7）。
