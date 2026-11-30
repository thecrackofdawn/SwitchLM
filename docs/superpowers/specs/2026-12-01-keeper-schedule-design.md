# 5h 配额窗口保活 — 每日时段限定（keeper schedule）— 设计

- 日期：2026-12-01
- 状态：已通过 brainstorming，待实现计划
- 关联：`2026-11-30-quota-window-keeper-design.md`（本特性主 spec，其 §5/§6/§7 的信号、限速、架构延续不变）；参考实现 `zai_refresh/quota_refresher.py` 的「自定义刷新时间段」配置

## 1. 问题

主 spec 落地后，keeper 全天 24h 保活：窗口一失效就立即激活新窗口。某些使用模式（如仅工作时段使用、夜间不跑 agent）下，夜间激活的窗口会被整段浪费（5h 窗口在无人使用时白白开启并流逝）；用户希望保活只在每日的指定时段内发生。

对应 zai_refresh 的「自定义刷新时间段」能力（cron + 时间段配置），SwitchLM 以应用内每账号配置提供同等能力。

## 2. 决策（brainstorming 锁定）

| 决策 | 选择 |
|---|---|
| 配置粒度 | 每账号（`Provider.keeper_schedule`），与保活开关同级 |
| 时段外行为 | keeper 完全静止——不检测（不调 `query_usage`）、不触发（不发激活请求） |
| 跨午夜 | 支持（start > end 表达如 22:00-06:00） |
| 默认 | None = 不限时段（全天保活，与现状一致；老配置零变化） |
| 用量展示 | 完全不受影响（托盘 15s 循环、前端轮询照旧）——时段门控只作用于 keeper 自身 |

时段语义推论（非新逻辑，记录预期）：时段外窗口自然过期；时段开始后 keeper 首轮检测到未激活 → 触发激活。窗口重置时间会随时间漂移对齐到时段开始点附近。

## 3. 配置形状（`config/types.rs`）

`Provider` 新增字段（`quota_window_keeper` 之后）：

```rust
/// 5h 窗口保活的每日生效时段（本地时间）。None = 不限时段（默认，全天保活）。
/// start > end 表示跨午夜区间（如 22:00-06:00）。见 spec 2026-12-01 §3。
#[serde(default, skip_serializing_if = "Option::is_none")]
pub keeper_schedule: Option<KeeperSchedule>,
```

新结构体（与 `Provider` 同文件）：

```rust
/// 保活时段，两端为当日分钟数（0:00=0 … 23:59=1439）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KeeperSchedule {
    /// 起始分钟（含）。
    pub start_minute: u16,
    /// 结束分钟（含）；时间点本身生效（end=1439 时 23:59 仍在时段内）。
    pub end_minute: u16,
}
```

- 无 serde 默认值魔法：旧配置无字段 → `None`（`#[serde(default)]`）；`skip_serializing_if` 保证 None 不落盘——与 `quota_window_keeper` 同款模式，无迁移。
- 校验：`upsert_provider` 不做专门校验（分钟数在 `u16` 类型约束内天然 0-1439；跨午夜由判定逻辑天然支持，无需拒绝 start>end）。
- 星期维度**不做**（zai_refresh 亦无；YAGNI）。

## 4. 门控逻辑（`usage/keeper.rs`）

判定纯函数（与信号判定 `five_hour_inactive` 同层，不进任何 trait）：

```rust
/// 时段判定：None → 全天；否则 now 落在 [start, end]（跨午夜：now >= start || now <= end）。
fn schedule_allows(now: &LocalNow, schedule: &Option<KeeperSchedule>) -> bool {
    let Some(s) = schedule else { return true; };
    let m = now.minute;
    if s.start_minute <= s.end_minute {
        s.start_minute <= m && m <= s.end_minute
    } else {
        m >= s.start_minute || m <= s.end_minute
    }
}
```

位置与数据流：

- `keeper_round` 中放在 `keeper_enabled()` 之后、`query_usage` 之前——时段外**在查询前就静止**（不发任何上游请求，包括检测用的用量查询）。
- 时间源：`state.clock.now_local()`（现有 `LocalNow { weekday, minute }`，`FakeClock::set_local` 注入，与时段策略 `strategies.rs` 同源；跨平台一致，无时区换算——分钟数即本地钟面）。
- 不持久化任何调度状态；限速表（`KeeperState.next_allowed`）语义不变（300s 窗口与时段门控正交：时段内触发失败后进入限速，时段边界穿越不重置限速）。

边界语义：

- 结束分钟**含端点**：end=1439 时 23:59（minute=1439）仍生效；分钟粒度下不存在 1440，次日 0:00 起为 minute=0。
- `start == end`：该分钟单点时段（合法但基本无用；不特殊处理）。

## 5. 前端（`types.ts` + `Provider.vue`）

- 镜像（snake_case 保持）：`Provider.keeper_schedule?: KeeperSchedule | null`；`export interface KeeperSchedule { start_minute: number; end_minute: number }`。
- `FormState` 加 `keeperSchedule: KeeperSchedule | null`；`blank()` 填 `null`。
- `openEdit`：`form.keeperSchedule = p.keeper_schedule ?? null`；`onVendorChange`（新建智谱）保持 `null`。
- 模板：「5h 窗口保活」`NFormItem` 内、开关下方新增时段配置行——「限制时段」`NCheckbox` + 勾选时显示两个 `NTimePicker`（`format: "HH:mm"`）。分钟 ↔ HH:mm 换算在组件内（`Math.floor(m/60)`、`m%60`；反向 `h*60+min`）。默认勾选态给 09:00–23:00 作为起始参考值（仅 UI 初值，未保存不落库）。
- `save()`：勾选 → `{ start_minute, end_minute }`；未勾 → `null`。
- 时间段输入仅在 vendor=zhipu（保活开关可见）时有意义；随保活开关同一 `v-if` 渲染。

## 6. 测试

全部 `cargo test`（FakeClock + wiremock，无新依赖）：

1. `schedule_allows` 纯函数：None → true 全天；`Some((540,1380))` 段内 12:00 → true、段外 00:00 → false；`Some((1320,360))`（22:00-06:00）跨午夜 00:30 → true、23:00 → true、12:00 → false；边界：`Some((1439,1439))` 于 23:59 → true、于 23:58 → false；`Some((0,1439))` 任意时刻 → true；`Some((720,720))` 于 12:00 → true、12:01 → false。
2. `keeper_round` 集成（复用主 spec 的 wiremock 布局）：provider 配 `Some((540,1380))`、窗口未激活、`FakeClock::set_local(1, 0)`（00:00）→ **无 POST、无用量查询**（wiremock `expect(0)`）；`set_local(1, 720)`（12:00）→ 正常触发与回查。
3. serde：旧 Provider JSON 无字段 → None；`Some((540,1380))` 往返；None 序列化不含该键。
4. 前端 `vue-tsc --noEmit` + `pnpm build`。

## 7. 范围外（v1）

- 星期维度（工作日/周末差异）。
- 每账号多个时段段（一天多窗口）。
- keeper 因时段静止的 UI 状态提示（日志为准：时段外不产生任何日志——它根本不跑）。
- 主 spec 的 deferred minors（不变，另行处理）。
