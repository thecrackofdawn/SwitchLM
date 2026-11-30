# 5h 窗口保活每日时段限定（keeper schedule）实现计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 给已落地的 5h 窗口保活（commits 5ef73e6..430c1b4）加每账号「每日生效时段」配置——时段外 keeper 完全静止（不检测、不触发），None = 不限（默认，与现状一致）。

**Architecture:** `Provider.keeper_schedule: Option<KeeperSchedule>`（当日分钟数对，start>end 表达跨午夜）+ `keeper_round` 在 `keeper_enabled()` 之后、`query_usage` 之前的单点门控 `schedule_allows`（时间源 `Clock::now_local()`，与时段策略同源）。前端沿用 StrategyEditor 的 NTimePicker 分钟换算模式。托盘/前端展示查询不经过 keeper 循环，天然不受影响。

**Tech Stack:** Rust（serde + FakeClock + wiremock）、Vue 3 + naive-ui（NCheckbox/NTimePicker）+ TS 手维护镜像。

**Spec:** `docs/superpowers/specs/2026-12-01-keeper-schedule-design.md`

## Global Constraints

- 前端包管理器 **pnpm**（禁 npm/npx）；类型检查 `pnpm exec vue-tsc --noEmit`。
- 后端测试 `cargo test --manifest-path src-tauri/Cargo.toml`；**禁 cargo fmt**；`cargo clippy --manifest-path src-tauri/Cargo.toml` 警告数 ≤ 37。
- **提交信息不得含 Co-Authored-By / AI 署名**。
- 日志带 vendor + 上游模型名，不带 opaque id。
- `src/lib/types.ts` 手维护镜像，snake_case 保持。
- 本功能语义常量（照抄 spec）：分钟域 0–1439；**end 含端点**（end=1439 时 23:59 生效）；start>end = 跨午夜（`m >= start || m <= end`）；None = 全天；时段外在**查询前**静止。
- wiremock 0.6 first-mounted-wins（顺序响应用 `up_to_n_times` + 兜底）；零请求断言用 `received_requests()` 过滤计数，不用 `expect(0)`（expect 挂上后请求仍会被服务，verify 语义是"匹配次数"，两阶段测试会误伤）。

---

### Task 1: `KeeperSchedule` 配置 + keeper 时段门控（后端）

**Files:**
- Modify: `src-tauri/src/config/types.rs`（`KeeperSchedule` 结构体 + `Provider.keeper_schedule` 字段 + serde 测试）
- Modify: 全仓 `Provider {` 字面量补字段（~42 处、12 文件：前次 sweep 的 11 文件 + `usage/keeper.rs` 测试 helper；编译器逐个指出）
- Modify: `src-tauri/src/usage/keeper.rs`（`schedule_allows` 纯函数 + `keeper_round` 门控 + 测试）

**Interfaces:**
- Consumes: 既有 `Provider.keeper_enabled()`、`UsageSnapshot.window_inactive`、`crate::commands::query_usage`、`Clock::now_local() -> LocalNow { weekday: u8, minute: u16 }`、`FakeClock::set_local(weekday, minute)`。
- Produces: `config/types.rs::KeeperSchedule { start_minute: u16, end_minute: u16 }`；`Provider.keeper_schedule: Option<KeeperSchedule>`（serde default + None 不落盘）；`usage/keeper.rs` 私有 `fn schedule_allows(now: &LocalNow, schedule: &Option<KeeperSchedule>) -> bool`。Task 2 镜像消费 serde 形状。

- [ ] **Step 1: 写失败测试**

`config/types.rs` 的 `mod tests` 追加：

```rust
#[test]
fn keeper_schedule_serde_roundtrip_and_legacy_default() {
    // 旧配置无字段 → None（不限时段，行为与主 spec 落地时一致，spec 2026-12-01 §3）。
    let legacy: Provider =
        serde_json::from_str(r#"{"id":"p","vendor":"zhipu","display_name":"智谱"}"#).unwrap();
    assert_eq!(legacy.keeper_schedule, None);
    // Some 往返（跨午夜形态 22:00-06:00 = 1320/360）；None 不落盘。
    let mut p = legacy.clone();
    p.keeper_schedule = Some(KeeperSchedule { start_minute: 1320, end_minute: 360 });
    let j = serde_json::to_string(&p).unwrap();
    assert!(j.contains("\"keeper_schedule\":"));
    let back: Provider = serde_json::from_str(&j).unwrap();
    assert_eq!(back.keeper_schedule, Some(KeeperSchedule { start_minute: 1320, end_minute: 360 }));
    assert!(!serde_json::to_string(&legacy).unwrap().contains("keeper_schedule"));
}
```

`usage/keeper.rs` 测试模块改造 + 新测试（先做，编译失败即 RED）：

(a) 既有 helper `zhipu_provider` 加第 4 参，5 个调用点同步补 `None`：

```rust
fn zhipu_provider(id: &str, base: &str, keeper: Option<bool>, schedule: Option<KeeperSchedule>) -> Provider {
    Provider {
        id: id.into(),
        vendor: "zhipu".into(),
        display_name: "智谱".into(),
        openai_base_url: Some(base.into()),
        anthropic_base_url: None,
        usage_creds: None,
        quota_window_keeper: keeper,
        keeper_schedule: schedule,
    }
}
```

（既有 5 个调用点把 `None)` 尾参改为 `None, None)`；`Some(false))` → `Some(false), None)`。）

(b) 追加 `LocalNow` 构造 helper 与两个新测试：

```rust
use crate::proxy::health::LocalNow;   // 追加到 tests 的 use 区（与 FakeClock 同行模块）

fn at(minute: u16) -> LocalNow {
    LocalNow { weekday: 1, minute }
}

#[test]
fn keeper_schedule_allows_table() {
    // None → 全天（spec §4）。
    assert!(schedule_allows(&at(0), &None));
    assert!(schedule_allows(&at(720), &None));
    // 常规段 09:00-23:00 = (540, 1380)，两端含端点。
    let day = Some(KeeperSchedule { start_minute: 540, end_minute: 1380 });
    assert!(schedule_allows(&at(720), &day));
    assert!(schedule_allows(&at(540), &day));
    assert!(schedule_allows(&at(1380), &day));
    assert!(!schedule_allows(&at(0), &day));
    assert!(!schedule_allows(&at(539), &day));
    // 跨午夜 22:00-06:00 = (1320, 360)。
    let night = Some(KeeperSchedule { start_minute: 1320, end_minute: 360 });
    assert!(schedule_allows(&at(30), &night));   // 00:30 ✓
    assert!(schedule_allows(&at(1380), &night)); // 23:00 ✓
    assert!(schedule_allows(&at(360), &night));  // 06:00 端点 ✓
    assert!(!schedule_allows(&at(720), &night)); // 12:00 ✗
    // 边界：单点 (1439,1439)、全天 (0,1439)、单分钟 (720,720)。
    let pt = Some(KeeperSchedule { start_minute: 1439, end_minute: 1439 });
    assert!(schedule_allows(&at(1439), &pt));
    assert!(!schedule_allows(&at(1438), &pt));
    let all = Some(KeeperSchedule { start_minute: 0, end_minute: 1439 });
    assert!(schedule_allows(&at(0), &all));
    assert!(schedule_allows(&at(1439), &all));
    let noon = Some(KeeperSchedule { start_minute: 720, end_minute: 720 });
    assert!(schedule_allows(&at(720), &noon));
    assert!(!schedule_allows(&at(721), &noon));
}

#[tokio::test]
async fn keeper_respects_schedule_window() {
    // 时段外（00:00，不在 09:00-23:00）完全静止：无检测查询、无激活请求
    // （spec 2026-12-01 §4——门控在 query_usage 之前）。进入时段后正常触发。
    let mock = wiremock::MockServer::start().await;
    wiremock::Mock::given(wiremock::matchers::method("GET"))
        .and(wiremock::matchers::path("/api/monitor/usage/quota/limit"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"data":{"limits":[{"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":0}]}}),
        ))
        .mount(&mock)
        .await;
    wiremock::Mock::given(wiremock::matchers::method("POST"))
        .and(wiremock::matchers::path("/chat/completions"))
        .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
            serde_json::json!({"id":"x","choices":[]}),
        ))
        .mount(&mock)
        .await;

    let clock = Arc::new(FakeClock::new(1000));
    clock.set_local(1, 0); // 周一 00:00 —— 时段外
    let mut cfg = AppConfig::default();
    cfg.providers.push(zhipu_provider(
        "p1", &mock.uri(), None,
        Some(KeeperSchedule { start_minute: 540, end_minute: 1380 }),
    ));
    cfg.models.push(Model { id: "m1".into(), provider_id: "p1".into(), upstream_model_id: "glm-4.6".into(), ..Default::default() });
    let state = mk_state(clock.clone(), cfg);
    state.secrets.set_key("p1", "sk").unwrap();

    let mut ks = KeeperState::default();
    keeper_round(&state, &mut ks, Duration::ZERO).await;
    assert_eq!(quota_hits(&mock).await, 0); // 连检测查询都没发
    assert_eq!(chat_hits(&mock).await, 0);

    clock.set_local(1, 720); // 12:00 —— 时段内 → 正常触发（回查仍 inactive 只影响日志分支）
    keeper_round(&state, &mut ks, Duration::ZERO).await;
    assert_eq!(chat_hits(&mock).await, 1);
    assert!(quota_hits(&mock).await >= 1);
}
```

(c) 追加 `quota_hits` helper（紧挨既有 `chat_hits`）：

```rust
/// 统计打到额度端点的请求数（keeper 检测/回查查询计数）。
async fn quota_hits(mock: &wiremock::MockServer) -> usize {
    mock.received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/api/monitor/usage/quota/limit")
        .count()
}
```

(d) tests 模块的 use 区补 `use crate::config::KeeperSchedule;`（若 `use crate::config::*` 已覆盖则免）与 `use crate::proxy::health::LocalNow;`。

- [ ] **Step 2: 跑测试确认失败**

Run: `cargo test --manifest-path src-tauri/Cargo.toml keeper`
Expected: 编译失败（`KeeperSchedule` 未定义 / `Provider` 无 `keeper_schedule` 字段 / `schedule_allows` 未定义）。

- [ ] **Step 3: 实现**

`config/types.rs` — `Provider` 的 `quota_window_keeper` 字段之后加：

```rust
    /// 5h 窗口保活的每日生效时段（本地时间）。None = 不限时段（默认，全天保活）。
    /// start > end 表示跨午夜区间（如 22:00-06:00）。见 spec 2026-12-01 §3。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keeper_schedule: Option<KeeperSchedule>,
```

`Provider` 结构体之后（`UsageCreds` 之前）加：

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

字面量 sweep：`cargo check --manifest-path src-tauri/Cargo.toml` 逐个指出全部 `Provider {` 字面量（计划时点 grep 计 42 处 / 12 文件——agent_sync 2、commands 5、config/store 4、config/types 1、anthropic_edge 1、dispatch 23、openai_edge 1、state 1、tray 1、tests/e2e_zhipu 1、tests/request_recording 1、usage/keeper 1；编译器是权威），每处字段列表末尾追加一行 `keeper_schedule: None,`（keeper.rs 的 helper 除外——它在 Step 1 已带真实参数）。

`usage/keeper.rs` — 文件 use 区改两行：

```rust
use crate::config::{KeeperSchedule, Provider, SecretStore};
use crate::proxy::{AppState, LocalNow};
```

`KeeperState` 定义之后、`keeper_round` 之前加纯函数：

```rust
/// 时段判定（spec 2026-12-01 §4）：None → 全天；否则 now 落在 [start, end]
/// （跨午夜 start > end 时：now >= start || now <= end）。分钟粒度，两端含端点。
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

`keeper_round` 的 `keeper_enabled()` 检查之后、`query_usage` 之前插入门控：

```rust
        if !p.keeper_enabled() {
            continue; // 开关关（显式 false 或非默认 vendor）
        }
        // 时段门控（spec 2026-12-01 §4）：时段外完全静止——连检测用的用量查询都不发。
        // 托盘/前端的展示查询不经过这里，不受影响。
        if !schedule_allows(&state.clock.now_local(), &p.keeper_schedule) {
            continue;
        }
```

- [ ] **Step 4: 跑测试确认通过**

Run: `cargo test --manifest-path src-tauri/Cargo.toml keeper`
Expected: 10 passed（旧 7：types 2 + keeper.rs 5；新 3：serde 1 + allows 表 1 + round 集成 1——测试名均含 "keeper"）。
Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: 全套通过（sweep 无遗漏）。

- [ ] **Step 5: clippy + 提交**

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "warning"` → ≤ 37。

```bash
git add src-tauri/src/ src-tauri/tests/e2e_zhipu.rs src-tauri/tests/request_recording.rs
git commit -m "feat(keeper): 每账号每日保活时段（跨午夜支持，时段外完全静止）"
```

---

### Task 2: 前端镜像 + Provider 表单时段输入

**Files:**
- Modify: `src/lib/types.ts`（`KeeperSchedule` 镜像 + `Provider.keeper_schedule`）
- Modify: `src/views/Provider.vue`（imports、FormState、blank、换算 helper、onVendorChange、openEdit、save、模板）

**Interfaces:**
- Consumes: Task 1 的 serde 形状：`keeper_schedule?: { start_minute: number; end_minute: number } | null`（snake_case）。
- Produces: 无（终端 UI；走既有 `upsert_provider`，无新 command）。

- [ ] **Step 1: types.ts 镜像**

`UsageCreds` 接口之前加：

```ts
/** 5h 窗口保活的每日生效时段（当日分钟数）；两端含端点，start > end 表示跨午夜。 */
export interface KeeperSchedule {
  start_minute: number;
  end_minute: number;
}
```

`Provider` 接口的 `quota_window_keeper` 之后加：

```ts
  /** 5h 窗口保活每日时段；null = 不限（全天）。 */
  keeper_schedule?: KeeperSchedule | null;
```

- [ ] **Step 2: Provider.vue 脚本**

(a) import 区：naive-ui 列表加 `NCheckbox`（NCard 之后）与 `NTimePicker`（NTag 之后，保持字母序）；类型导入改为：

```ts
import type { KeeperSchedule, QianwenLoginStatus, Provider, UsageCreds } from "../lib/types";
```

（若 vue-tsc 报 `KeeperSchedule` 未使用于值位置——它只进类型注释/FormState，纯类型导入即可。）

(b) `FormState` 在 `quotaKeeper` 之后加三项，`blank()` 同步：

```ts
  keeperScheduleEnabled: boolean; // 「限制时段」勾选
  keeperStartMin: number;          // 当日分钟数（0:00=0）
  keeperEndMin: number;
```

```ts
  quotaKeeper: false,
  keeperScheduleEnabled: false,
  keeperStartMin: 540,  // 09:00 —— 勾选时的 UI 参考初值（spec §5）
  keeperEndMin: 1380,   // 23:00
```

(c) `defaultKeeper` 之后加换算 helper（`StrategyEditor.vue:95-104` 同款，组件内复制两份 4 行 helper 优于跨组件 import）：

```ts
// NTimePicker value is a ms timestamp; we store minutes-of-day（StrategyEditor 同款换算）。
function minToTs(min: number): number {
  const d = new Date();
  d.setHours(Math.floor(min / 60), min % 60, 0, 0);
  return d.getTime();
}
function tsToMin(ts: number | null): number {
  if (ts == null) return 0;
  const d = new Date(ts);
  return d.getHours() * 60 + d.getMinutes();
}
```

(d) `onVendorChange`：OTHER_VENDOR 分支 `if (!editing.value) form.quotaKeeper = false;` 之后加一行；已知 vendor 分支的 `if (!editing.value) { ... }` 块内加一行——新建切 vendor 时段复位为「不限」：

```ts
    if (!editing.value) form.keeperScheduleEnabled = false; // 时段复位为不限
```

```ts
    form.keeperScheduleEnabled = false; // 新建切 vendor：时段复位为不限（spec §5）
```

(e) `openEdit` 的 `form.quotaKeeper = ...` 行之后加：

```ts
  form.keeperScheduleEnabled = p.keeper_schedule != null;
  form.keeperStartMin = p.keeper_schedule?.start_minute ?? 540;
  form.keeperEndMin = p.keeper_schedule?.end_minute ?? 1380;
```

(f) `save()` 的 provider 字面量 `quota_window_keeper: form.quotaKeeper,` 之后加：

```ts
    keeper_schedule: form.keeperScheduleEnabled
      ? { start_minute: form.keeperStartMin, end_minute: form.keeperEndMin }
      : null,
```

- [ ] **Step 3: Provider.vue 模板**

「5h 窗口保活」NFormItem 内、muted 说明 span 之后（外层 NSpace vertical 的第三个子元素起）追加：

```vue
            <NSpace :size="8" align="center" style="width: 100%" :wrap="true">
              <NCheckbox
                :checked="form.keeperScheduleEnabled"
                size="small"
                @update:checked="(v: boolean) => (form.keeperScheduleEnabled = v)"
              >限制时段</NCheckbox>
              <template v-if="form.keeperScheduleEnabled">
                <NTimePicker
                  :value="minToTs(form.keeperStartMin)"
                  format="HH:mm"
                  size="small"
                  style="width: 110px"
                  @update:value="(v: number | null) => (form.keeperStartMin = tsToMin(v))"
                />
                <span class="muted">到</span>
                <NTimePicker
                  :value="minToTs(form.keeperEndMin)"
                  format="HH:mm"
                  size="small"
                  style="width: 110px"
                  @update:value="(v: number | null) => (form.keeperEndMin = tsToMin(v))"
                />
                <NTag v-if="form.keeperStartMin > form.keeperEndMin" type="warning" size="small" round>跨午夜</NTag>
              </template>
            </NSpace>
            <span v-if="form.keeperScheduleEnabled" class="muted">时段外不检测、不触发，窗口自然过期；结束时间早于开始时间表示跨午夜（如 22:00 到 06:00）。</span>
```

- [ ] **Step 4: 类型检查 + 构建**

Run: `pnpm exec vue-tsc --noEmit`
Expected: 无错误。
Run: `pnpm build`
Expected: 构建成功。

- [ ] **Step 5: 提交**

```bash
git add src/lib/types.ts src/views/Provider.vue
git commit -m "feat(keeper): 服务商表单保活时段输入（限制时段 + 跨午夜提示）"
```

---

## 验收对照（spec §6 测试清单 → 任务）

| spec 测试项 | 落点 |
|---|---|
| `schedule_allows`：None / 常规段含端点 / 跨午夜 / 单点 (1439,1439) / 全天 (0,1439) / 单分钟 (720,720) | Task 1 `keeper_schedule_allows_table` |
| `keeper_round` 时段外无 POST 无查询、段内触发 | Task 1 `keeper_respects_schedule_window` |
| serde：旧配置 → None / Some 往返 / None 不落盘 | Task 1 `keeper_schedule_serde_roundtrip_and_legacy_default` |
| 前端 vue-tsc + build | Task 2 |
