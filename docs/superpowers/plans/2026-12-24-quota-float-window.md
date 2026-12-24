# 套餐浮窗（quota-float）实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 在 Tauri 现有界面体系里加一个置顶的「套餐余量」小窗：独立小页面、后端 `quota_float` 模块全权管窗口，支持贴边收缩成竖线和悬停展开。

**Architecture:** 新增 `src-tauri/src/quota_float.rs`（纯几何函数可单测 + 运行时状态机：统一开关入口 `set_enabled` 串行化、创建/销毁、位置与贴边防抖写盘、悬停展开）与独立前端入口 `quota-float.html` + `src/quota-float/`。行数据复用 `deriveQuotaChips`；设置页与托盘勾选项写同一设置，靠 `quota-float-changed` 事件保持一致。

**Tech Stack:** Tauri 2.11.5、Vue 3.5 + Vite 6、TypeScript、Rust（tokio）、vitest（新增）。

**Spec:** `docs/superpowers/specs/2026-12-23-quota-float-window-design.md`（下称 §N 指该文档章节；附录 A 是一次性原型的实测记录，附录 B 是已核实的 Tauri 源码事实）。

## Global Constraints

- **不逐任务提交**：本仓库 SDD 在 main 工作区不 commit。每个任务末尾只做验证（测试 / 类型检查），**不要 `git add` / `git commit`**；`git add -A` 绝对禁止。提交由用户统一做。
- **工作区已有别人的未提交改动**（`CLAUDE.md`、主 spec、`dispatch.rs`、`dev-reference/*` 等）：不要回退或顺手改；只动本计划列出的文件。
- **不要跑 `cargo fmt`**（也不要 `cargo fmt --check` 后顺手 format）：后端是手工紧凑风格，fmt 会重排 30+ 文件。写代码时匹配所在文件的紧凑风格。
- **clippy 对账**：`cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "` 基线 26（含 1 行汇总；不加 `--all-targets`）。新增警告必须为 0。
- **前端用 pnpm**（`pnpm exec`、`pnpm add -D`），不用 npm/npx。构建验证 `pnpm build`（= `vue-tsc --noEmit && vite build`）；单测 `pnpm test`（本计划新增 vitest）。
- **不引入假对象测试**：窗口/菜单行为测不了就靠纯函数单测 + 手工冒烟，不要为了覆盖率造 mock。
- **日志不能带内部 id**（`pid_…` / `m_…`）；用 `provider.display_name` 或窗口 label。
- 前端 TS 类型镜像 Rust 结构体时**保持 snake_case 字段名**（serde 没有 rename_all）。注释与文案用中文。
- 每完成一个后端任务至少跑一次 `cargo test --manifest-path src-tauri/Cargo.toml` 全量；前端改动跑 `pnpm exec vue-tsc --noEmit`。
- 本机只装 Windows 编译目标；Linux 行为列在 §12「待验证」，不在计划里写 Linux 专门的代码。

---

## Task 1：配置字段与类型

**Files:**
- Modify: `src-tauri/src/config/types.rs`（`Settings` 加 3 个字段、`WindowPos` / `DockEdge` / `QuotaFloatDockState` 类型、`impl Default`、测试里的 `Settings` 字面量、新测试）
- Modify: `src-tauri/src/config/store.rs`（测试里的 `Settings` 字面量）

**Interfaces:**
- Produces: `config::WindowPos { x: i32, y: i32 }`、`config::DockEdge::{Left, Right}`（serde 小写）、`config::QuotaFloatDockState { edge: DockEdge, y: i32 }`、`Settings.quota_float_enabled: bool`（默认 false）、`Settings.quota_float_pos: Option<WindowPos>`（空不写盘）、`Settings.quota_float_dock: Option<QuotaFloatDockState>`（空不写盘）。

- [ ] **Step 1：在 `Settings` 结构体末尾（`safeguards_judge_model_id` 之后）加字段**

`src-tauri/src/config/types.rs`，`pub struct Settings { … }` 内追加：

```rust
    /// 套餐浮窗开关（默认关）。见 docs/superpowers/specs/2026-12-23-quota-float-window-design.md §8。
    #[serde(default)]
    pub quota_float_enabled: bool,
    /// 浮窗普通态左上角（物理像素）。None 不落盘。§5。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_float_pos: Option<WindowPos>,
    /// 浮窗贴边收缩态（贴靠的边 + 小条顶边物理像素）。None 不落盘。§7。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_float_dock: Option<QuotaFloatDockState>,
```

紧接 `impl Default for Settings` 之前（`pub struct Settings` 块之后）加类型：

```rust
/// 浮窗普通态的窗口左上角（物理像素）。§5。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowPos {
    pub x: i32,
    pub y: i32,
}

/// 贴边收缩条贴靠的竖直屏幕边。§7。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DockEdge {
    Left,
    Right,
}

/// 浮窗贴边收缩态：贴靠的边 + 小条顶边（物理像素）。§7。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuotaFloatDockState {
    pub edge: DockEdge,
    pub y: i32,
}
```

- [ ] **Step 2：`impl Default for Settings` 里补三个默认值**

在 `safeguards_judge_model_id: None,` 之后加：

```rust
            quota_float_enabled: false,
            quota_float_pos: None,
            quota_float_dock: None,
```

- [ ] **Step 3：修两处 `Settings { … }` 完整字面量**

`src-tauri/src/config/types.rs:420` 附近的测试字面量末尾（`safeguards_judge_model_id: None` 之后、`}` 之前）加：
`quota_float_enabled: false, quota_float_pos: None, quota_float_dock: None,`

`src-tauri/src/config/store.rs:129` 的 `save_then_load_roundtrips` 字面量同样在末尾加：
`quota_float_enabled: false, quota_float_pos: None, quota_float_dock: None,`

（`src-tauri/src/proxy/state.rs:214` 用的是 `..Default::default()`，不用改。）

- [ ] **Step 4：`types.rs` 的 `mod tests` 里加三个测试**

```rust
    #[test]
    fn quota_float_settings_default_off_and_omitted_from_json() {
        let s = Settings::default();
        assert!(!s.quota_float_enabled);
        assert_eq!(s.quota_float_pos, None);
        assert_eq!(s.quota_float_dock, None);
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"quota_float_enabled\":false"));
        assert!(!json.contains("quota_float_pos"));
        assert!(!json.contains("quota_float_dock"));
    }

    #[test]
    fn old_config_without_quota_float_fields_still_reads() {
        let old = r#"{"port":6950,"autostart":false,"usage_refresh_interval_secs":60,"log_level":"info"}"#;
        let s: Settings = serde_json::from_str(old).unwrap();
        assert!(!s.quota_float_enabled);
        assert_eq!(s.quota_float_pos, None);
        assert_eq!(s.quota_float_dock, None);
    }

    #[test]
    fn quota_float_pos_and_dock_roundtrip() {
        let s = Settings {
            quota_float_enabled: true,
            quota_float_pos: Some(WindowPos { x: -320, y: 48 }),
            quota_float_dock: Some(QuotaFloatDockState { edge: DockEdge::Right, y: 300 }),
            ..Settings::default()
        };
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"edge\":\"right\""));
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
    }
```

- [ ] **Step 5：跑测试**

Run: `cargo test --manifest-path src-tauri/Cargo.toml config::types config::store`
Expected: 全绿（含新 3 个测试）。

---

## Task 2：`quota_float.rs` 纯几何函数

**Files:**
- Create: `src-tauri/src/quota_float.rs`（本节只写常量 + 纯函数 + 测试；运行时代码在 Task 3 接着加）
- Modify: `src-tauri/src/lib.rs`（模块声明 `pub mod quota_float;`）

**Interfaces:**
- Produces（全部 `pub`，供 Task 3 与测试使用）：
  - `const FLOAT_LABEL: &str = "quota-float"`, `EVENT_CHANGED`, `EVENT_MODE`
  - `window_size(rows: usize) -> (f64, f64)`、`strip_size(rows: usize) -> (f64, f64)`
  - `MonitorGeom { work_pos: (i32, i32), work_size: (u32, u32), scale: f64 }`、`Rect { x, y, w, h }`
  - `monitor_geom(&tauri::Monitor) -> MonitorGeom`、`monitor_geoms(&WebviewWindow) -> (Vec<MonitorGeom>, usize)`
  - `clamp_to_work_area(pos: WindowPos, logical_size: (f64, f64), monitors: &[MonitorGeom], primary: usize) -> WindowPos`
  - `default_position(logical_size: (f64, f64), primary: &MonitorGeom) -> WindowPos`
  - `dock_edge(win: Rect, work: Rect, threshold: i32) -> Option<DockEdge>`
  - `clamp_strip_y(y: i32, strip_h_phys: i32, work: Rect) -> i32`、`strip_position(edge: DockEdge, y: i32, strip_logical: (f64, f64), work: Rect, scale: f64) -> WindowPos`
  - `expanded_position(edge: DockEdge, strip: Rect, full_logical: (f64, f64), work: Rect, scale: f64) -> WindowPos`

- [ ] **Step 1：在 `lib.rs` 加模块声明**

`src-tauri/src/lib.rs` 的 `pub mod ...` 列表里（如 `pub mod tray;` 旁）加一行：

```rust
pub mod quota_float;
```

- [ ] **Step 2：创建 `src-tauri/src/quota_float.rs`（纯函数部分）**

```rust
//! 套餐浮窗：置顶额度小窗（Tauri 第二个网页窗口）。见
//! docs/superpowers/specs/2026-12-23-quota-float-window-design.md。
//! 本文件前半是纯几何（可单测），后半是窗口运行时（Task 3）。

use tauri::{Manager, WebviewWindow};

use crate::config::{DockEdge, WindowPos};

pub const FLOAT_LABEL: &str = "quota-float";
pub const EVENT_CHANGED: &str = "quota-float-changed";
pub const EVENT_MODE: &str = "quota-float-mode";

// 普通浮窗尺寸（逻辑像素），§5
pub const FULL_WIDTH: f64 = 222.0;
pub const FULL_CHROME_H: f64 = 50.0;
pub const ROW_H: f64 = 22.0;
// 贴边小条尺寸（逻辑像素），§7：竖线 8×40，间距 4，四周留白 6
pub const STRIP_HEIGHT: f64 = 52.0;
pub const STRIP_BAR_W: f64 = 8.0;
pub const STRIP_BAR_H: f64 = 40.0;
pub const STRIP_GAP: f64 = 4.0;
pub const STRIP_PAD: f64 = 6.0;
pub const MAX_ROWS: usize = 16;
// 默认位置留边（逻辑像素）；贴边阈值（逻辑像素）；拖动停判定与写盘防抖（毫秒）
pub const DEFAULT_MARGIN: f64 = 16.0;
pub const DOCK_THRESHOLD: f64 = 8.0;
pub const DRAG_IDLE_MS: u64 = 200;
pub const SAVE_DEBOUNCE_MS: u64 = 500;
/// 页面首帧未上报时的兜底显示延时（§3 第 4 条）
pub const FALLBACK_SHOW_MS: u64 = 2000;
/// 创建失败重试（标签尚未释放，§3）
pub const CREATE_RETRIES: u32 = 10;
pub const CREATE_RETRY_MS: u64 = 50;

/// 普通浮窗的逻辑尺寸（行数夹 1..=16）。§5。
pub fn window_size(rows: usize) -> (f64, f64) {
    let n = rows.clamp(1, MAX_ROWS) as f64;
    (FULL_WIDTH, FULL_CHROME_H + n * ROW_H)
}

/// 贴边小条的逻辑尺寸：宽 = 12 + 8n + 4(n−1) = 8 + 12n，高 52。§7。
pub fn strip_size(rows: usize) -> (f64, f64) {
    let n = rows.clamp(1, MAX_ROWS) as f64;
    (STRIP_PAD * 2.0 + n * STRIP_BAR_W + (n - 1.0) * STRIP_GAP, STRIP_HEIGHT)
}

/// 一台显示器的工作区与缩放（物理像素），从 `tauri::Monitor` 抽出以便纯函数测试。§5。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorGeom {
    pub work_pos: (i32, i32),
    pub work_size: (u32, u32),
    pub scale: f64,
}

impl MonitorGeom {
    pub fn work_rect(&self) -> Rect {
        Rect { x: self.work_pos.0, y: self.work_pos.1, w: self.work_size.0 as i32, h: self.work_size.1 as i32 }
    }
}

/// 物理像素矩形。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// 逻辑尺寸按缩放换算成物理尺寸（四舍五入）。§5。
pub fn physical_size(logical: (f64, f64), scale: f64) -> (i32, i32) {
    ((logical.0 * scale).round() as i32, (logical.1 * scale).round() as i32)
}

fn overlap_area(a: Rect, b: Rect) -> i64 {
    let x = (a.x + a.w).min(b.x + b.w) as i64 - a.x.max(b.x) as i64;
    let y = (a.y + a.h).min(b.y + b.h) as i64 - a.y.max(b.y) as i64;
    if x > 0 && y > 0 { x * y } else { 0 }
}

fn clamp_axis(v: i32, lo: i32, hi: i32) -> i32 {
    v.min(hi).max(lo)
}

/// 把窗口夹进一块工作区：放得下就夹进边界，放不下就贴左上角（用 i64 兼容副屏负坐标前的加法）。§5。
fn clamp_into(pos: WindowPos, size_phys: (i32, i32), work: Rect) -> WindowPos {
    let x = if size_phys.0 >= work.w { work.x } else { clamp_axis(pos.x, work.x, work.x + work.w - size_phys.0) };
    let y = if size_phys.1 >= work.h { work.y } else { clamp_axis(pos.y, work.y, work.y + work.h - size_phys.1) };
    WindowPos { x, y }
}

/// §5：把窗口拉回工作区。每台显示器用自己的缩放把逻辑尺寸换成物理尺寸求重叠，
/// 选重叠最大的；都不重叠（显示器拔了）回退主显示器。
pub fn clamp_to_work_area(pos: WindowPos, logical_size: (f64, f64), monitors: &[MonitorGeom], primary: usize) -> WindowPos {
    if monitors.is_empty() {
        return pos;
    }
    let mut best: Option<(usize, i64)> = None;
    for (i, m) in monitors.iter().enumerate() {
        let (w, h) = physical_size(logical_size, m.scale);
        let area = overlap_area(Rect { x: pos.x, y: pos.y, w, h }, m.work_rect());
        if area > 0 && best.map_or(true, |(_, a)| area > a) {
            best = Some((i, area));
        }
    }
    let i = best.map(|(i, _)| i).unwrap_or(primary.min(monitors.len() - 1));
    let m = monitors[i];
    clamp_into(pos, physical_size(logical_size, m.scale), m.work_rect())
}

/// §5：没有记忆位置时，主显示器工作区右下角留 16 逻辑像素边距。
pub fn default_position(logical_size: (f64, f64), primary: &MonitorGeom) -> WindowPos {
    let (w, h) = physical_size(logical_size, primary.scale);
    let margin = (DEFAULT_MARGIN * primary.scale).round() as i32;
    let wr = primary.work_rect();
    WindowPos { x: wr.x + wr.w - w - margin, y: wr.y + wr.h - h - margin }
}

/// §7：拖动停止后判定贴边。窗口须与该工作区有重叠；距左/右边缘 ≤ threshold 边界内算贴边，
/// 两侧都满足取更近的一侧。
pub fn dock_edge(win: Rect, work: Rect, threshold: i32) -> Option<DockEdge> {
    if overlap_area(win, work) == 0 {
        return None;
    }
    let dl = win.x - work.x;
    let dr = (work.x + work.w) - (win.x + win.w);
    let near_l = dl <= threshold;
    let near_r = dr <= threshold;
    match (near_l, near_r) {
        (true, false) => Some(DockEdge::Left),
        (false, true) => Some(DockEdge::Right),
        (true, true) => Some(if dl <= dr { DockEdge::Left } else { DockEdge::Right }),
        _ => None,
    }
}

/// §7：小条纵向位置夹进工作区。
pub fn clamp_strip_y(y: i32, strip_h_phys: i32, work: Rect) -> i32 {
    if strip_h_phys >= work.h {
        return work.y;
    }
    clamp_axis(y, work.y, work.y + work.h - strip_h_phys)
}

/// §7：小条贴边位置。贴左边 x = 工作区左缘；贴右边 x = 右缘 − 小条宽。
pub fn strip_position(edge: DockEdge, y: i32, strip_logical: (f64, f64), work: Rect, scale: f64) -> WindowPos {
    let (w, h) = physical_size(strip_logical, scale);
    let x = match edge {
        DockEdge::Left => work.x,
        DockEdge::Right => work.x + work.w - w,
    };
    WindowPos { x, y: clamp_strip_y(y, h, work) }
}

/// §7：悬停展开后完整浮窗的位置。外缘对齐工作区边；纵向以当前小条矩形为中心并夹进工作区。
pub fn expanded_position(edge: DockEdge, strip: Rect, full_logical: (f64, f64), work: Rect, scale: f64) -> WindowPos {
    let (w, h) = physical_size(full_logical, scale);
    let x = match edge {
        DockEdge::Left => work.x,
        DockEdge::Right => work.x + work.w - w,
    };
    let centered = strip.y + strip.h / 2 - h / 2;
    let max_y = work.y + work.h - h;
    let y = if max_y < work.y { work.y } else { clamp_axis(centered, work.y, max_y) };
    WindowPos { x, y }
}

/// 从 `tauri::Monitor` 取出纯数据。
pub fn monitor_geom(m: &tauri::Monitor) -> MonitorGeom {
    let wa = m.work_area();
    MonitorGeom {
        work_pos: (wa.position.x, wa.position.y),
        work_size: (wa.size.width, wa.size.height),
        scale: m.scale_factor(),
    }
}

/// 贯穿所用的显示器几何与主显示器下标。
pub fn monitor_geoms(win: &WebviewWindow) -> (Vec<MonitorGeom>, usize) {
    let geoms: Vec<MonitorGeom> = win.available_monitors().map(|v| v.iter().map(monitor_geom).collect()).unwrap_or_default();
    let primary_geom = win.primary_monitor().ok().flatten().map(|m| monitor_geom(&m));
    let primary = primary_geom.and_then(|pg| geoms.iter().position(|g| *g == pg)).unwrap_or(0);
    (geoms, primary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work(pos: (i32, i32), size: (u32, u32), scale: f64) -> MonitorGeom {
        MonitorGeom { work_pos: pos, work_size: size, scale }
    }

    #[test]
    fn window_size_clamps_rows() {
        assert_eq!(window_size(0), (222.0, 72.0)); // 0 行按 1 行
        assert_eq!(window_size(1), (222.0, 72.0));
        assert_eq!(window_size(4), (222.0, 138.0));
        assert_eq!(window_size(16), (222.0, 402.0));
        assert_eq!(window_size(20), window_size(16)); // 封顶
    }

    #[test]
    fn strip_size_values() {
        assert_eq!(strip_size(0), (20.0, 52.0));
        assert_eq!(strip_size(1), (20.0, 52.0));
        assert_eq!(strip_size(4), (56.0, 52.0));
        assert_eq!(strip_size(16), (200.0, 52.0));
        assert_eq!(strip_size(99), strip_size(16));
    }

    #[test]
    fn default_position_is_bottom_right_with_margin() {
        let m = work((0, 0), (1920, 1040), 1.0);
        assert_eq!(default_position((222.0, 72.0), &m), WindowPos { x: 1920 - 222 - 16, y: 1040 - 72 - 16 });
        let m2 = work((0, 0), (3120, 1984), 2.0);
        // 逻辑 222×72 @2x = 444×144；边距 16 逻辑 = 32 物理
        assert_eq!(default_position((222.0, 72.0), &m2), WindowPos { x: 3120 - 444 - 32, y: 1984 - 144 - 32 });
    }

    #[test]
    fn clamp_keeps_inside_window_untouched() {
        let m = [work((0, 0), (1920, 1040), 1.0)];
        let p = WindowPos { x: 100, y: 100 };
        assert_eq!(clamp_to_work_area(p, (222.0, 72.0), &m, 0), p);
    }

    #[test]
    fn clamp_pulls_partially_offscreen_back() {
        let m = [work((0, 0), (1920, 1040), 1.0)];
        assert_eq!(clamp_to_work_area(WindowPos { x: 1900, y: 1030 }, (222.0, 72.0), &m, 0), WindowPos { x: 1920 - 222, y: 1040 - 72 });
        assert_eq!(clamp_to_work_area(WindowPos { x: -50, y: -10 }, (222.0, 72.0), &m, 0), WindowPos { x: 0, y: 0 });
    }

    #[test]
    fn clamp_falls_back_to_primary_when_no_overlap() {
        let monitors = [work((0, 0), (1920, 1040), 1.0), work((1920, 0), (1920, 1040), 1.0)];
        // 位置在已被拔掉的第三块屏上 → 回主显示器
        let p = clamp_to_work_area(WindowPos { x: 5000, y: 500 }, (222.0, 72.0), &monitors, 0);
        assert_eq!(p, WindowPos { x: 1920 - 222, y: 1040 - 72 });
    }

    #[test]
    fn clamp_handles_negative_secondary_monitor_and_picks_largest_overlap() {
        // 左副屏：x 负坐标
        let monitors = [work((0, 0), (1920, 1040), 1.0), work((-1920, 0), (1920, 1040), 1.0)];
        // 全在左副屏内 → 不动
        assert_eq!(clamp_to_work_area(WindowPos { x: -500, y: 100 }, (222.0, 72.0), &monitors, 0), WindowPos { x: -500, y: 100 });
        // 跨两块屏但主要在东屏 → 夹到主屏右缘
        assert_eq!(clamp_to_work_area(WindowPos { x: 1850, y: 100 }, (222.0, 72.0), &monitors, 0), WindowPos { x: 1920 - 222, y: 100 });
    }

    #[test]
    fn clamp_cross_dpi_boundary_uses_each_monitor_scale() {
        // 主屏 1.0 @ (0,0) 1920 宽；副屏 2.0 @ (1920,0)。逻辑 222×72 在 2x 屏上是 444 宽。
        let monitors = [work((0, 0), (1920, 1040), 1.0), work((1920, 0), (3840, 2080), 2.0)];
        // 放在 2x 副屏最右：右边界 = 1920+3840 = 5760，应夹到 5760−444 = 5316
        let p = clamp_to_work_area(WindowPos { x: 5700, y: 100 }, (222.0, 72.0), &monitors, 0);
        assert_eq!(p, WindowPos { x: 5760 - 444, y: 100 });
        // 主屏右缘越过边界但重叠面积最大的是左边的 1x 屏
        let p2 = clamp_to_work_area(WindowPos { x: 1800, y: 10 }, (222.0, 72.0), &monitors, 0);
        // 在 1x 屏上矩形 1800..2022 与主屏重叠 120×72；在 2x 屏上矩形 1800..2244 与副屏重叠 324×144 → 用副屏的 2x 尺寸夹
        // 1x 屏重叠面积 120×72=8640；2x 屏重叠：x 1920..2244=324、y 10..154=144 → 46656 → 选副屏，宽 444
        assert_eq!(p2, WindowPos { x: 1920, y: 10 });
    }

    #[test]
    fn clamp_shrinks_to_top_left_when_window_bigger_than_work_area() {
        let m = [work((10, 20), (100, 60), 1.0)];
        assert_eq!(clamp_to_work_area(WindowPos { x: 50, y: 50 }, (222.0, 72.0), &m, 0), WindowPos { x: 10, y: 20 });
    }

    #[test]
    fn clamp_empty_monitors_returns_input() {
        let p = WindowPos { x: 5, y: 6 };
        assert_eq!(clamp_to_work_area(p, (222.0, 72.0), &[], 0), p);
    }

    #[test]
    fn dock_edge_left_right_and_nearest() {
        let w = Rect { x: 0, y: 0, w: 1920, h: 1040 };
        // 距左 8 以内（逻辑阈值由调用方换算）
        assert_eq!(dock_edge(Rect { x: 8, y: 100, w: 222, h: 72 }, w, 8), Some(DockEdge::Left));
        // 距右 8 以内
        assert_eq!(dock_edge(Rect { x: 1920 - 222 - 5, y: 100, w: 222, h: 72 }, w, 8), Some(DockEdge::Right));
        // 中间不贴边
        assert_eq!(dock_edge(Rect { x: 800, y: 100, w: 222, h: 72 }, w, 8), None);
        // 窄屏两侧都满足：取更近的左（dl=2 < dr=6）
        let narrow = Rect { x: 0, y: 0, w: 230, h: 600 };
        assert_eq!(dock_edge(Rect { x: 2, y: 0, w: 222, h: 72 }, narrow, 8), Some(DockEdge::Left));
        // 拖出边外（overshoot）仍算贴边
        assert_eq!(dock_edge(Rect { x: -30, y: 0, w: 222, h: 72 }, w, 8), Some(DockEdge::Left));
        // 完全不重叠 → None
        assert_eq!(dock_edge(Rect { x: 5000, y: 0, w: 222, h: 72 }, w, 8), None);
    }

    #[test]
    fn strip_position_flush_to_edge_and_clamped_vertically() {
        let m = work((0, 0), (1920, 1040), 1.0);
        // 左边，顶边以上 → 夹到 0
        assert_eq!(strip_position(DockEdge::Left, -40, strip_size(1), m.work_rect(), m.scale), WindowPos { x: 0, y: 0 });
        // 右边 x = 1920 − 20；底边超出 → y = 1040 − 52
        assert_eq!(strip_position(DockEdge::Right, 1020, strip_size(1), m.work_rect(), m.scale), WindowPos { x: 1920 - 20, y: 1040 - 52 });
        // 2x：宽 20 逻辑 = 40 物理
        let m2 = work((0, 0), (3120, 1984), 2.0);
        assert_eq!(strip_position(DockEdge::Right, 300, strip_size(4), m2.work_rect(), 2.0), WindowPos { x: 3120 - 112, y: 300 });
    }

    #[test]
    fn expanded_position_aligns_edge_centers_on_strip_and_contains_strip() {
        let m = work((0, 0), (1920, 1040), 1.0);
        let w = m.work_rect();
        let strip = Rect { x: 1920 - 56, y: 400, w: 56, h: 52 }; // 右边 4 根
        let full = window_size(4); // 222×138
        let p = expanded_position(DockEdge::Right, strip, full, w, 1.0);
        assert_eq!(p.x, 1920 - 222);
        assert_eq!(p.y, 400 + 52 / 2 - 138 / 2); // 357
        // 展开窗口必须完整包住小条矩形
        assert!(p.x <= strip.x && p.x + 222 >= strip.x + strip.w);
        assert!(p.y <= strip.y && p.y + 138 >= strip.y + strip.h);
        // 靠近底部 → 夹回工作区后依然包住小条
        let strip_low = Rect { x: 0, y: 1040 - 52, w: 56, h: 52 };
        let p_low = expanded_position(DockEdge::Left, strip_low, full, w, 1.0);
        assert_eq!(p_low, WindowPos { x: 0, y: 1040 - 138 });
        assert!(p_low.y <= strip_low.y && p_low.y + 138 >= strip_low.y + strip_low.h);
    }
}
```

- [ ] **Step 3：跑测试**

Run: `cargo test --manifest-path src-tauri/Cargo.toml quota_float`
Expected: 12 个纯函数测试全绿（若某条 `clamp_cross_dpi_boundary_uses_each_monitor_scale` 的期望值与实现细节有出入，以 §5「各用自己缩放求重叠、选最大、用选中屏的缩放夹」为准修测试，不要改规则）。

---

## Task 3：`quota_float.rs` 运行时 + 命令 + `lib.rs` 接线

**Files:**
- Modify: `src-tauri/src/quota_float.rs`（顶部 `use` 扩充；`mod tests` 之前插入运行时）
- Modify: `src-tauri/src/commands.rs`（`persist` 改 `pub(crate)`；`SettingsView` 加字段；5 个新命令）
- Modify: `src-tauri/src/lib.rs`（`manage(QuotaFloatHandle)`；`setup` 末尾按开关创建；`on_window_event` 加 `quota-float` 分支；注册 5 个命令）

**Interfaces:**
- Consumes: Task 1 的 `QuotaFloatDockState` / `DockEdge` / `WindowPos` / `Settings`；Task 2 的几何函数。
- Produces（`crate::quota_float` 的公开项，Task 4 / 前端要用）：
  - `pub struct QuotaFloatHandle`（`Default`，经 `app.manage` 注入）
  - `pub async fn set_enabled(app: &AppHandle, enabled: bool) -> Result<(), String>`
  - `pub async fn toggle(app: &AppHandle) -> Result<(), String>`
  - `pub fn resize(app: &AppHandle, rows: u32) -> Result<QuotaFloatMode, String>`
  - `pub fn hover(app: &AppHandle, over: bool)`
  - `pub async fn flush_pending_position(app: &AppHandle, abort_save_timer: bool)`
  - `pub fn on_window_event(window: &tauri::Window, event: &tauri::WindowEvent)`
  - `pub struct QuotaFloatMode { docked: bool, expanded: bool, edge: Option<DockEdge> }`（Serialize）
  - 命令：`set_quota_float(enabled)`、`quota_float_resize(rows: u32) -> QuotaFloatMode`、`quota_float_close()`、`quota_float_hover(over: bool)`、`show_main_window()`；`SettingsView.quota_float_enabled: bool`。

- [ ] **Step 1：扩充 `quota_float.rs` 顶部 `use`**

把 Task 2 文件头的 `use tauri::{Manager, WebviewWindow};` 一行与 `use crate::config::{DockEdge, WindowPos};` 一行替换为：

```rust
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::config::{DockEdge, QuotaFloatDockState, Settings, WindowPos};
use crate::proxy::AppState;
```

- [ ] **Step 2：在 `quota_float.rs` 的 `#[cfg(test)] mod tests` 之前插入运行时代码**

```rust
// ---- 运行时状态 ----

/// 浮窗运行时状态（经 `app.manage` 注入，只活在进程内，不持久化）。
pub struct QuotaFloatHandle {
    enable_lock: tokio::sync::Mutex<()>,
    pending: Mutex<Pending>,
    save_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    drag_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    fallback_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    mode: Mutex<Mode>,
    rows: AtomicU32,
    shown_once: AtomicBool,
}

#[derive(Default)]
struct Pending {
    pos: Option<WindowPos>,
    dock: Option<QuotaFloatDockState>,
}

/// 贴边/展开形态（§7）。`docked=Some` = 贴边态；`expanded` 为真时是悬停临时展开。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Mode {
    docked: Option<DockEdge>,
    expanded: bool,
    strip_y: i32,
}

/// 形态载荷：`quota-float-mode` 事件与 `quota_float_resize` 的返回值同型（§7）。
#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct QuotaFloatMode {
    pub docked: bool,
    pub expanded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edge: Option<DockEdge>,
}

impl Default for QuotaFloatHandle {
    fn default() -> Self {
        Self {
            enable_lock: tokio::sync::Mutex::new(()),
            pending: Mutex::new(Pending::default()),
            save_task: Mutex::new(None),
            drag_task: Mutex::new(None),
            fallback_task: Mutex::new(None),
            mode: Mutex::new(Mode::default()),
            rows: AtomicU32::new(1),
            shown_once: AtomicBool::new(false),
        }
    }
}

fn mode_payload(m: &Mode) -> QuotaFloatMode {
    QuotaFloatMode { docked: m.docked.is_some(), expanded: m.expanded, edge: m.docked }
}

fn emit_mode(app: &AppHandle, m: &Mode) {
    let _ = app.emit(EVENT_MODE, mode_payload(m));
}

fn cancel_timer(slot: &Mutex<Option<tauri::async_runtime::JoinHandle<()>>>) {
    if let Some(h) = slot.lock().unwrap().take() {
        h.abort();
    }
}

// ---- 统一开关入口（§3） ----

/// 打开/关闭浮窗。所有入口（托盘、设置页、✕、Alt+F4、启动）只调它；
/// 全程持进程级异步锁，并发调用排队、按到达顺序生效；已满足则空操作。
pub async fn set_enabled(app: &AppHandle, enabled: bool) -> Result<(), String> {
    let handle = app.state::<QuotaFloatHandle>();
    let _guard = handle.enable_lock.lock().await;
    let state = app.state::<AppState>();
    let current = state.config.read().await.settings.quota_float_enabled;
    let has_window = app.get_webview_window(FLOAT_LABEL).is_some();
    let satisfied = if enabled { current && has_window } else { !current && !has_window };
    if satisfied {
        return Ok(());
    }

    if enabled {
        let cfg_snapshot = {
            let mut cfg = state.config.write().await;
            if !cfg.settings.quota_float_enabled {
                cfg.settings.quota_float_enabled = true;
                crate::commands::persist(app, &cfg)?;
            }
            cfg.settings.clone()
        };
        create_window(app, &cfg_snapshot).await?;
    } else {
        // 先收位置再销毁：取消写盘定时器、取出待写位置，与 enabled=false 同一次配置写落盘（§5）。
        cancel_timer(&handle.save_task);
        let (pos, dock) = {
            let mut p = handle.pending.lock().unwrap();
            (p.pos.take(), p.dock.take())
        };
        {
            let mut cfg = state.config.write().await;
            cfg.settings.quota_float_enabled = false;
            if let Some(p) = pos {
                cfg.settings.quota_float_pos = Some(p);
            }
            if let Some(d) = dock {
                cfg.settings.quota_float_dock = Some(d);
            }
            crate::commands::persist(app, &cfg)?;
        }
        if let Some(win) = app.get_webview_window(FLOAT_LABEL) {
            let _ = win.destroy();
        }
        *handle.mode.lock().unwrap() = Mode::default();
        handle.shown_once.store(false, Ordering::SeqCst);
        cancel_timer(&handle.drag_task);
        cancel_timer(&handle.fallback_task);
    }
    let _ = app.emit(EVENT_CHANGED, enabled);
    crate::tray::refresh_tray_menu(app).await;
    Ok(())
}

/// 托盘勾选项：翻转当前开关。
pub async fn toggle(app: &AppHandle) -> Result<(), String> {
    let cur = app.state::<AppState>().config.read().await.settings.quota_float_enabled;
    set_enabled(app, !cur).await
}

/// 启动时若开关开着：调 `set_enabled(true)`（设置已是 true 但窗口不在 → 会创建）。
pub async fn on_startup(app: &AppHandle) -> Result<(), String> {
    let enabled = app.state::<AppState>().config.read().await.settings.quota_float_enabled;
    if enabled {
        set_enabled(app, true).await?;
    }
    Ok(())
}

// ---- 创建 / 销毁 ----

async fn create_window(app: &AppHandle, cfg: &Settings) -> Result<(), String> {
    let handle = app.state::<QuotaFloatHandle>();
    let dock = cfg.quota_float_dock;
    let (w0, h0) = match dock {
        Some(_) => strip_size(1),
        None => window_size(1),
    };
    let mut attempt = 0u32;
    let win = loop {
        let built = WebviewWindowBuilder::new(app, FLOAT_LABEL, WebviewUrl::App("quota-float.html".into()))
            .title("SwitchLM 套餐余量")
            .inner_size(w0, h0)
            .decorations(false)
            .transparent(true)
            .shadow(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(false)
            .maximizable(false)
            .minimizable(false)
            .focused(false)
            .visible(false)
            .disable_drag_drop_handler()
            .build();
        match built {
            Ok(w) => break w,
            Err(_) if attempt < CREATE_RETRIES => {
                // 快速反复开关：销毁是异步的，标签可能尚未释放（§3）。
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(CREATE_RETRY_MS)).await;
            }
            Err(e) => return Err(format!("创建浮窗失败：{e}")),
        }
    };
    place_initial(&win, cfg, dock);
    handle.rows.store(1, Ordering::SeqCst);
    handle.shown_once.store(false, Ordering::SeqCst);
    *handle.mode.lock().unwrap() = Mode { docked: dock.map(|d| d.edge), expanded: false, strip_y: dock.map(|d| d.y).unwrap_or(0) };
    arm_fallback_show(app);
    Ok(())
}

/// 首次定位：贴边态贴住记忆的边（按 y 选显示器）；普通态回屏或默认右下角（§5、§7）。
fn place_initial(win: &WebviewWindow, cfg: &Settings, dock: Option<QuotaFloatDockState>) {
    let (monitors, primary) = monitor_geoms(win);
    if monitors.is_empty() {
        return;
    }
    let pos = match dock {
        Some(d) => {
            let mi = monitor_for_y(&monitors, d.y).unwrap_or(primary);
            let m = monitors[mi];
            strip_position(d.edge, d.y, strip_size(1), m.work_rect(), m.scale)
        }
        None => match cfg.quota_float_pos {
            Some(p) => clamp_to_work_area(p, window_size(1), &monitors, primary),
            None => default_position(window_size(1), &monitors[primary]),
        },
    };
    let _ = win.set_position(tauri::PhysicalPosition::new(pos.x, pos.y));
}

/// 纵向包含 `y` 的显示器（重启恢复贴边用，§7）。
fn monitor_for_y(monitors: &[MonitorGeom], y: i32) -> Option<usize> {
    monitors.iter().position(|m| {
        let top = m.work_pos.1;
        let bottom = top + m.work_size.1 as i32;
        y >= top && y < bottom
    })
}

/// 2 秒兜底：页面还没上报行数就按当前形态的 1 行尺寸显示（§3 第 4 条）。
fn arm_fallback_show(app: &AppHandle) {
    let handle = app.state::<QuotaFloatHandle>();
    cancel_timer(&handle.fallback_task);
    let app2 = app.clone();
    let task = tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(FALLBACK_SHOW_MS)).await;
        let handle = app2.state::<QuotaFloatHandle>();
        if handle.shown_once.load(Ordering::SeqCst) {
            return;
        }
        let Some(win) = app2.get_webview_window(FLOAT_LABEL) else { return };
        let docked = handle.mode.lock().unwrap().docked;
        let rows = handle.rows.load(Ordering::SeqCst) as usize;
        let (w, h) = if docked.is_some() { strip_size(rows) } else { window_size(rows) };
        let _ = win.set_size(tauri::LogicalSize::new(w, h));
        let _ = win.show();
        handle.shown_once.store(true, Ordering::SeqCst);
    });
    *handle.fallback_task.lock().unwrap() = Some(task);
}

// ---- 页面上报 / 悬停（§3、§7） ----

/// `quota_float_resize(rows)`：按当前形态设尺寸；第一次调用即首帧（取消兜底、显示）；返回当前形态。
pub fn resize(app: &AppHandle, rows: u32) -> Result<QuotaFloatMode, String> {
    let handle = app.state::<QuotaFloatHandle>();
    let rows = rows.clamp(1, MAX_ROWS as u32) as usize;
    handle.rows.store(rows as u32, Ordering::SeqCst);
    let mode = *handle.mode.lock().unwrap();
    let Some(win) = app.get_webview_window(FLOAT_LABEL) else {
        return Ok(mode_payload(&mode));
    };
    let docked = mode.docked.filter(|_| !mode.expanded);
    let logical = if docked.is_some() { strip_size(rows) } else { window_size(rows) };
    apply_size(&win, docked, logical)?;
    if !handle.shown_once.swap(true, Ordering::SeqCst) {
        cancel_timer(&handle.fallback_task);
        win.show().map_err(|e| e.to_string())?;
    }
    Ok(mode_payload(&mode))
}

/// 设尺寸并按形态保位置：贴边态保持贴边（右贴边时宽度变化会让左缘移动）；
/// 普通/展开态增高后底边超出工作区就整体上移（§5「行数变化」）。
fn apply_size(win: &WebviewWindow, docked: Option<DockEdge>, logical: (f64, f64)) -> Result<(), String> {
    let scale = win.scale_factor().map_err(|e| e.to_string())?;
    let need_resize = match win.inner_size() {
        Ok(inner) => {
            let cur_w = (inner.width as f64 / scale).round();
            let cur_h = (inner.height as f64 / scale).round();
            cur_w != logical.0.round() || cur_h != logical.1.round()
        }
        Err(_) => true,
    };
    if need_resize {
        win.set_size(tauri::LogicalSize::new(logical.0, logical.1)).map_err(|e| e.to_string())?;
    }
    let (Ok(pos), Ok(Some(mon))) = (win.outer_position(), win.current_monitor()) else {
        return Ok(());
    };
    let work = monitor_geom(&mon).work_rect();
    match docked {
        Some(edge) => {
            let target = strip_position(edge, pos.y, logical, work, scale);
            let _ = win.set_position(tauri::PhysicalPosition::new(target.x, target.y));
        }
        None => {
            let (_, h) = physical_size(logical, scale);
            if pos.y + h > work.y + work.h {
                let y = (work.y + work.h - h).max(work.y);
                let _ = win.set_position(tauri::PhysicalPosition::new(pos.x, y));
            }
        }
    }
    Ok(())
}

/// `quota_float_hover(over)`：贴边态悬停展开 / 收回（立即生效；200/300 ms 延迟在页面里）。
pub fn hover(app: &AppHandle, over: bool) {
    let handle = app.state::<QuotaFloatHandle>();
    let Some(win) = app.get_webview_window(FLOAT_LABEL) else { return };
    let mut mode = handle.mode.lock().unwrap();
    let Some(edge) = mode.docked else { return };
    if mode.expanded == over {
        return;
    }
    let rows = handle.rows.load(Ordering::SeqCst) as usize;
    let (Ok(Some(mon)), Ok(pos), Ok(size)) = (win.current_monitor(), win.outer_position(), win.outer_size()) else {
        return;
    };
    let work = monitor_geom(&mon).work_rect();
    let scale = mon.scale_factor();
    if over {
        let strip = Rect { x: pos.x, y: pos.y, w: size.width as i32, h: size.height as i32 };
        let full = window_size(rows);
        let target = expanded_position(edge, strip, full, work, scale);
        mode.expanded = true;
        mode.strip_y = strip.y;
        let _ = win.set_size(tauri::LogicalSize::new(full.0, full.1));
        let _ = win.set_position(tauri::PhysicalPosition::new(target.x, target.y));
    } else {
        let strip = strip_size(rows);
        let target = strip_position(edge, mode.strip_y, strip, work, scale);
        mode.expanded = false;
        let _ = win.set_size(tauri::LogicalSize::new(strip.0, strip.1));
        let _ = win.set_position(tauri::PhysicalPosition::new(target.x, target.y));
    }
    emit_mode(app, &mode);
}

// ---- 窗口事件：拖动落点 / 贴边判定 / 关闭（§3、§5、§7） ----

pub fn on_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
    let app = window.app_handle().clone();
    match event {
        tauri::WindowEvent::CloseRequested { api, .. } => {
            // Alt+F4 / 系统关闭：拦下，走统一关闭入口（销毁由 set_enabled 做）。
            api.prevent_close();
            tauri::async_runtime::spawn(async move {
                let _ = set_enabled(&app, false).await;
            });
        }
        tauri::WindowEvent::Moved(_) => handle_moved(&app),
        tauri::WindowEvent::Destroyed => {
            let handle = app.state::<QuotaFloatHandle>();
            *handle.mode.lock().unwrap() = Mode::default();
            cancel_timer(&handle.drag_task);
            cancel_timer(&handle.save_task);
            cancel_timer(&handle.fallback_task);
        }
        _ => {}
    }
}

/// 拖动中的 `Moved`：普通态记待写位置并安排 500 ms 写盘；所有形态都重置 200 ms 拖动停判定。
fn handle_moved(app: &AppHandle) {
    let Some(win) = app.get_webview_window(FLOAT_LABEL) else { return };
    // 隐藏期定位、Win+D 收起等噪声一律忽略（§5）。
    if !win.is_visible().unwrap_or(false) || win.is_minimized().unwrap_or(true) {
        return;
    }
    let handle = app.state::<QuotaFloatHandle>();
    let docked = handle.mode.lock().unwrap().docked;
    if docked.is_none() {
        if let Ok(p) = win.outer_position() {
            handle.pending.lock().unwrap().pos = Some(WindowPos { x: p.x, y: p.y });
            schedule_save(app);
        }
    }
    schedule_drag_settle(app);
}

fn schedule_save(app: &AppHandle) {
    let handle = app.state::<QuotaFloatHandle>();
    cancel_timer(&handle.save_task);
    let app2 = app.clone();
    let task = tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(SAVE_DEBOUNCE_MS)).await;
        flush_pending_position(&app2, false).await;
    });
    *handle.save_task.lock().unwrap() = Some(task);
}

fn schedule_drag_settle(app: &AppHandle) {
    let handle = app.state::<QuotaFloatHandle>();
    cancel_timer(&handle.drag_task);
    let app2 = app.clone();
    let task = tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(DRAG_IDLE_MS)).await;
        settle_drag(&app2);
    });
    *handle.drag_task.lock().unwrap() = Some(task);
}

/// 拖动停止 200 ms 后：贴住左右工作区边缘 → 贴边收缩；贴边态被拖离 → 普通浮窗（§7）。
fn settle_drag(app: &AppHandle) {
    let Some(win) = app.get_webview_window(FLOAT_LABEL) else { return };
    let (Ok(pos), Ok(size), Ok(Some(mon))) = (win.outer_position(), win.outer_size(), win.current_monitor()) else {
        return;
    };
    let m = monitor_geom(&mon);
    let work = m.work_rect();
    let scale = m.scale;
    let threshold = (DOCK_THRESHOLD * scale).round() as i32;
    let rect = Rect { x: pos.x, y: pos.y, w: size.width as i32, h: size.height as i32 };
    let edge = dock_edge(rect, work, threshold);
    let handle = app.state::<QuotaFloatHandle>();
    let rows = handle.rows.load(Ordering::SeqCst) as usize;
    let mut mode = handle.mode.lock().unwrap();
    match (mode.docked, mode.expanded, edge) {
        // 展开态贴边（含自身展开定位）不动
        (Some(_), true, Some(_)) => {}
        // 展开态被拖离边缘 → 退出贴边，保持完整浮窗
        (Some(_), true, None) => {
            mode.docked = None;
            mode.expanded = false;
            drop(mode);
            let full = window_size(rows);
            let (monitors, primary) = monitor_geoms(&win);
            let clamped = clamp_to_work_area(WindowPos { x: pos.x, y: pos.y }, full, &monitors, primary);
            let _ = win.set_size(tauri::LogicalSize::new(full.0, full.1));
            let _ = win.set_position(tauri::PhysicalPosition::new(clamped.x, clamped.y));
            handle.pending.lock().unwrap().pos = Some(clamped);
            schedule_save(app);
            emit_mode(app, &handle.mode.lock().unwrap());
        }
        // 普通态拖到边缘 / 折叠小条沿边移动 → 进入或保持贴边
        (_, _, Some(edge)) => {
            let strip = strip_size(rows);
            let y = clamp_strip_y(pos.y, physical_size(strip, scale).1, work);
            let target = strip_position(edge, y, strip, work, scale);
            let changed = mode.docked != Some(edge) || mode.expanded;
            mode.docked = Some(edge);
            mode.expanded = false;
            mode.strip_y = target.y;
            drop(mode);
            let _ = win.set_size(tauri::LogicalSize::new(strip.0, strip.1));
            let _ = win.set_position(tauri::PhysicalPosition::new(target.x, target.y));
            {
                let mut p = handle.pending.lock().unwrap();
                p.pos = None; // 贴边态不写 quota_float_pos（§7）
                p.dock = Some(QuotaFloatDockState { edge, y: target.y });
            }
            schedule_save(app);
            if changed {
                emit_mode(app, &handle.mode.lock().unwrap());
            }
        }
        // 折叠小条被拖离边缘 → 普通浮窗
        (Some(_), false, None) => {
            mode.docked = None;
            mode.expanded = false;
            drop(mode);
            let full = window_size(rows);
            let (monitors, primary) = monitor_geoms(&win);
            let clamped = clamp_to_work_area(WindowPos { x: pos.x, y: pos.y }, full, &monitors, primary);
            let _ = win.set_size(tauri::LogicalSize::new(full.0, full.1));
            let _ = win.set_position(tauri::PhysicalPosition::new(clamped.x, clamped.y));
            handle.pending.lock().unwrap().pos = Some(clamped);
            schedule_save(app);
            emit_mode(app, &handle.mode.lock().unwrap());
        }
        // 普通态远离边缘：Moved 已记录位置并安排写盘
        _ => {}
    }
}

/// 把待写的位置/贴边状态落盘（防抖定时器与显式退出共用）。
/// `abort_save_timer=true` 时先取消挂起的定时器（由 `set_enabled` / 退出路径调用）。
pub async fn flush_pending_position(app: &AppHandle, abort_save_timer: bool) {
    let Some(handle) = app.try_state::<QuotaFloatHandle>() else { return };
    if abort_save_timer {
        cancel_timer(&handle.save_task);
    }
    let (pos, dock) = {
        let mut p = handle.pending.lock().unwrap();
        (p.pos.take(), p.dock.take())
    };
    if pos.is_none() && dock.is_none() {
        return;
    }
    let state = app.state::<AppState>();
    let mut cfg = state.config.write().await;
    if let Some(p) = pos {
        cfg.settings.quota_float_pos = Some(p);
    }
    if let Some(d) = dock {
        cfg.settings.quota_float_dock = Some(d);
    }
    if let Err(e) = crate::commands::persist(app, &cfg) {
        tracing::warn!("写盘浮窗位置失败：{e}");
    }
}
```

（注意：`on_startup` 里调 `set_enabled(true)` 时设置已是 true → 走「未满足 → 创建」分支。`set_enabled(false)` 的后续在 `CloseRequested` 走同一入口。）

- [ ] **Step 3：`commands.rs`：`persist` 放行到 crate 内，加 5 个命令与 `SettingsView` 字段**

1）`src-tauri/src/commands.rs` 里 `fn persist(app: &tauri::AppHandle, cfg: &AppConfig) -> Result<(), String> {` 改为 `pub(crate) fn persist(...)`（同签名）。

2）`pub struct SettingsView { … }` 里（`safeguards_model_judge_enabled` 之后）加：

```rust
    pub quota_float_enabled: bool,
```

`get_settings` 的 `Ok(SettingsView { … })` 里加 `quota_float_enabled: cfg.settings.quota_float_enabled,`。

3）在 `quit_app` 上面/附近加命令：

```rust
/// 开关套餐浮窗（设置页/托盘共用）。见 docs/superpowers/specs/2026-12-23-quota-float-window-design.md §8。
#[tauri::command]
pub async fn set_quota_float(app: tauri::AppHandle, enabled: bool) -> Result<(), String> {
    crate::quota_float::set_enabled(&app, enabled).await
}

/// 浮窗页面按行数上报尺寸（§3 首帧契约）。返回值是当前形态，页面首帧靠它选布局。
#[tauri::command]
pub async fn quota_float_resize(
    app: tauri::AppHandle,
    rows: u32,
) -> Result<crate::quota_float::QuotaFloatMode, String> {
    crate::quota_float::resize(&app, rows)
}

/// 浮窗上的 ✕：写回开关并销毁窗口（§3）。
#[tauri::command]
pub async fn quota_float_close(app: tauri::AppHandle) -> Result<(), String> {
    crate::quota_float::set_enabled(&app, false).await
}

/// 浮窗悬停展开/收回（§7）。
#[tauri::command]
pub async fn quota_float_hover(app: tauri::AppHandle, over: bool) -> Result<(), String> {
    crate::quota_float::hover(&app, over);
    Ok(())
}

/// 点浮窗某一行：显示并聚焦主窗口（§6）。
#[tauri::command]
pub async fn show_main_window(app: tauri::AppHandle) -> Result<(), String> {
    crate::idle_destroy::summon_main_window(&app).await;
    Ok(())
}
```

- [ ] **Step 4：`lib.rs` 接线**

1）`setup` 里、`cfg` 被移入 `AppStateInner` 之前（`let recorder: Option<...>` 附近）记下启动开关：

```rust
            let quota_float_at_boot = cfg.settings.quota_float_enabled;
```

2）`app.manage(state);` 之后（`app.manage(sync_status);` 前）加：

```rust
            app.manage(crate::quota_float::QuotaFloatHandle::default());
```

3）`setup` 末尾（`refresh_tray_menu` 的循环 spawn 之后、`Ok(())` 前）加：

```rust
            // 套餐浮窗：开关开着就按记忆位置/贴边态创建（不抢焦点，§3）。
            if quota_float_at_boot {
                let app_handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = crate::quota_float::on_startup(&app_handle).await {
                        tracing::warn!("浮窗启动创建失败：{e}");
                    }
                });
            }
```

4）`on_window_event` 闭包加分支（`if window.label() == "main" { … }` 之后）：

```rust
            if window.label() == crate::quota_float::FLOAT_LABEL {
                crate::quota_float::on_window_event(window, event);
            }
```

5）`invoke_handler` 注册表里（`commands::set_background_destroy,` 旁）加：

```rust
            commands::set_quota_float,
            commands::quota_float_resize,
            commands::quota_float_close,
            commands::quota_float_hover,
            commands::show_main_window,
```

- [ ] **Step 5：编译、测试、clippy**

Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: 全绿（窗口行为本任务不测，列入手工冒烟）。
Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`
Expected: ≤ 26（新增 0；若多出，看 `grep -A1 "^warning:"` 定位行并修掉）。

---

## Task 4：托盘勾选项、退出 flush、浮窗权限

**Files:**
- Modify: `src-tauri/src/tray.rs`（`TrayMenuSpec`、`tray_menu_spec`、`build_menu`、`on_menu_event` 的 quit 与新增 `quota_float` 臂、测试）
- Modify: `src-tauri/src/commands.rs`（`quit_app` 退出前 flush）
- Create: `src-tauri/capabilities/quota-float.json`

**Interfaces:**
- Consumes: Task 3 的 `quota_float::toggle`、`quota_float::flush_pending_position`、`quota_float::FLOAT_LABEL`。
- Produces: 托盘菜单项 id `quota_float`（`CheckMenuItem`，文字「套餐浮窗」）；`TrayMenuSpec.quota_float_enabled: bool`；浮窗 capability 权限 `core:window:allow-start-dragging`、`core:window:allow-internal-toggle-maximize`、`core:event:allow-listen`、`core:event:allow-unlisten`。

- [ ] **Step 1：`tray.rs` 加勾选项**

1）`use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};` 改为 `use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};`。

2）`pub struct TrayMenuSpec { … }` 末尾加字段：

```rust
    /// 「套餐浮窗」勾选项状态（与 Settings.quota_float_enabled 一致）。§7。
    pub quota_float_enabled: bool,
```

3）`tray_menu_spec` 的返回 `TrayMenuSpec { accounts, tooltip }` 改为：

```rust
    TrayMenuSpec { accounts, tooltip, quota_float_enabled: cfg.settings.quota_float_enabled }
```

4）`build_menu` 里、套餐用量块（`} else { … menu.append(&usage_sub)?; }`）之后、`menu.append(&PredefinedMenuItem::separator(app)?)?;` 之前插入：

```rust
    // 套餐浮窗开关勾选项（§8）：与设置页、✕ 同一设置。
    menu.append(&CheckMenuItem::with_id(
        app,
        "quota_float",
        "套餐浮窗",
        true,
        spec.quota_float_enabled,
        None::<&str>,
    )?)?;
```

菜单顺序变为：套餐用量 → 套餐浮窗（勾选）→ 分隔符 → 退出。

5）`on_menu_event` 的 `match id` 里加分支（放在 `"quit"` 之前）：

```rust
        "quota_float" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = crate::quota_float::toggle(&app).await {
                    tracing::warn!("切换套餐浮窗失败：{e}");
                }
            });
        }
```

6）`"quit"` 分支先 flush 待写的位置/贴边状态再退出：

```rust
        "quit" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                crate::quota_float::flush_pending_position(&app, true).await;
                app.exit(0);
            });
        }
```

- [ ] **Step 2：`commands.rs` 的 `quit_app` 退出前 flush**

```rust
#[tauri::command]
pub async fn quit_app(app: tauri::AppHandle) -> Result<(), String> {
    crate::quota_float::flush_pending_position(&app, true).await;
    app.exit(0);
    Ok(())
}
```

- [ ] **Step 3：`tray.rs` 测试加一条**

在 `mod tests` 里（`spec_accounts_empty_when_no_provider_has_usage` 之后）加：

```rust
    #[test]
    fn spec_quota_float_flag_follows_settings() {
        let mut cfg = AppConfig::default();
        cfg.providers.push(mk_provider("zhipu", "智谱"));
        let usage = HashMap::new();
        assert!(!tray_menu_spec(&cfg, &usage, None).quota_float_enabled);
        cfg.settings.quota_float_enabled = true;
        assert!(tray_menu_spec(&cfg, &usage, None).quota_float_enabled);
    }
```

- [ ] **Step 4：新建 `src-tauri/capabilities/quota-float.json`**

```json
{
  "$schema": "../gen/schemas/desktop-schema.json",
  "identifier": "quota-float",
  "description": "套餐浮窗：拖动标题栏 + 监听形态事件（§6）",
  "windows": ["quota-float"],
  "permissions": [
    "core:window:allow-start-dragging",
    "core:window:allow-internal-toggle-maximize",
    "core:event:allow-listen",
    "core:event:allow-unlisten"
  ]
}
```

（`core:event:allow-listen` / `allow-unlisten` 已在 `capabilities/default.json` 里对 main 用过，标识名相同。）

- [ ] **Step 5：测试**

Run: `cargo test --manifest-path src-tauri/Cargo.toml tray`
Expected: 全绿（含新测试）。

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`
Expected: ≤ 26。

---

## Task 5：前端地基（拆厂商判定、命令封装、类型、store）

**Files:**
- Create: `src/lib/vendors.ts`
- Modify: `src/lib/selectLabel.ts`（厂商判定改从 `vendors.ts` 转出）
- Modify: `src/lib/quotaUtils.ts`（改引 `vendors.ts`；新增导出 `quotaRemaining`）
- Modify: `src/lib/types.ts`（`SettingsView.quota_float_enabled`、新类型 `QuotaFloatMode`）
- Modify: `src/lib/commands.ts`（5 个命令封装）
- Modify: `src/stores/system.ts`（`saveQuotaFloat`）

**Interfaces:**
- Produces: `vendors.ts` 的 `isUsageSupportedVendor` / `hasUsageAdapter`；`quotaUtils.ts` 的 `quotaRemaining(snap) -> { billing, remaining } | null`；`types.ts` 的 `QuotaFloatMode`；`commands.ts` 的 `setQuotaFloat`、`resizeQuotaFloat`、`closeQuotaFloat`、`hoverQuotaFloat`、`showMainWindow`；`useSystemStore().saveQuotaFloat(enabled)`。

- [ ] **Step 1：新建 `src/lib/vendors.ts`**

```ts
// 厂商判定纯函数（无 Vue / Naive UI 依赖）。从 selectLabel.ts 拆出：
// quotaUtils 与套餐浮窗（独立页面入口，不能把 Naive UI 带进渲染进程）共用这一份。

// 有用量额度标签位置的厂商名单（可显示数值 / 查询失败 / 不支持 占位）。与 vendorOptions
// 有意分开：「其他」是可选项但没有额度可查。须与 src-tauri/src/usage/mod.rs 的
// `usage_provider_for` 保持同步。
const USAGE_SUPPORTED_VENDORS = ["zhipu", "deepseek", "volcengine-agent", "volcengine-coding", "qianwen-token", "opencodego"];
export function isUsageSupportedVendor(vendor?: string | null): boolean {
  return !!vendor && USAGE_SUPPORTED_VENDORS.includes(vendor);
}

// 有后端用量适配器的厂商（真能查到额度）。与上一名单 today 相同但有意分列：
// 将来可能先「支持」后接适配器；有支持无适配器 → 空快照显示「不支持」。
const USAGE_ADAPTER_VENDORS = ["zhipu", "deepseek", "volcengine-agent", "volcengine-coding", "qianwen-token", "opencodego"];
export function hasUsageAdapter(vendor?: string | null): boolean {
  return !!vendor && USAGE_ADAPTER_VENDORS.includes(vendor);
}
```

- [ ] **Step 2：`src/lib/selectLabel.ts` 删掉那两个定义，改为转出**

把从 `// Vendors eligible for a usage chip slot` 注释开始、到文件末尾 `hasUsageAdapter` 函数结束的整段（原第 66–88 行）替换为：

```ts
// 厂商判定已拆到 vendors.ts（浮窗独立入口不能引本文件，免得带上 Naive UI）；
// 这里保留导出，其它引用不动。
export { isUsageSupportedVendor, hasUsageAdapter } from "./vendors";
```

- [ ] **Step 3：`src/lib/quotaUtils.ts` 改引用并导出 `quotaRemaining`**

1）把 `import { hasUsageAdapter, isUsageSupportedVendor } from "./selectLabel";` 改为 `import { hasUsageAdapter, isUsageSupportedVendor } from "./vendors";`。
2）（若首行 `import type` 里没有 `UsageSnapshot`，补上。）在 `statusFor` 函数之后加：

```ts
/**
 * 主值剩余量：套餐为主窗口剩余 %（0–100），按量付费为余额（原单位）；算不出返回 null。
 * 供套餐浮窗的行与贴边竖线复用（与 chips / node 同一份 quotaMathFor，不新写口径）。
 */
export function quotaRemaining(
  snap: UsageSnapshot | null | undefined,
): { billing: "plan" | "consumption"; remaining: number } | null {
  if (!snap) return null;
  const m = quotaMathFor(snap);
  return m ? { billing: m.billing, remaining: m.remaining } : null;
}
```

- [ ] **Step 4：`src/lib/types.ts` 加字段与类型**

1）`export interface SettingsView { … }` 里 `background_destroy: boolean;` 之后加：

```ts
  /** 套餐浮窗开关（默认关）。§8。 */
  quota_float_enabled: boolean;
```

2）文件末尾加：

```ts
/** 浮窗形态载荷：`quota_float_resize` 的返回值与 `quota-float-mode` 事件同型。§7。 */
export interface QuotaFloatMode {
  docked: boolean;
  expanded: boolean;
  /** 贴边态贴靠的边；非贴边时字段缺省。 */
  edge?: "left" | "right" | null;
}
```

- [ ] **Step 5：`src/lib/commands.ts` 加封装**

1）`import type { … }` 列表里按字母序加 `QuotaFloatMode,`。
2）文件末尾加：

```ts
// ---- quota float（套餐浮窗，spec §2） ----
export const setQuotaFloat = (enabled: boolean) => invoke<void>("set_quota_float", { enabled });
export const resizeQuotaFloat = (rows: number) =>
  invoke<QuotaFloatMode>("quota_float_resize", { rows });
export const closeQuotaFloat = () => invoke<void>("quota_float_close");
export const hoverQuotaFloat = (over: boolean) => invoke<void>("quota_float_hover", { over });
export const showMainWindow = () => invoke<void>("show_main_window");
```

- [ ] **Step 6：`src/stores/system.ts` 加 `saveQuotaFloat`**

函数区（`saveBackgroundDestroy` 附近）加：

```ts
  async function saveQuotaFloat(enabled: boolean) {
    await api.setQuotaFloat(enabled);
    await loadSettings();
  }
```

并在 `return { … }` 里加 `saveQuotaFloat,`。

- [ ] **Step 7：类型检查**

Run: `pnpm exec vue-tsc --noEmit`
Expected: 退出码 0（此时 `SettingsView` 多了必填字段，唯一实现它的后端已返回；前端无其它构造点）。

---

## Task 6：`rows.ts` 行模型 + vitest

**Files:**
- Create: `src/quota-float/rows.ts`
- Create: `src/quota-float/rows.test.ts`
- Modify: `package.json`（`pnpm add -D vitest`；`"test": "vitest run"`）

**Interfaces:**
- Consumes: Task 5 的 `isUsageSupportedVendor`/`hasUsageAdapter`、`quotaRemaining`、`ChipStatus`。
- Produces: `BALANCE_FULL_CNY`、`VendorColor`、`vendorColor(v)`、`shortError(kind, vendor)`、`FloatRow { key, label, value, status, tooltip }`、`floatRows(usage, providers, order)`、`stripFill(entry)`、`StripBar { key, fill, vendor, tooltip }`、`stripBars(usage, providers, order)`。（Task 7/8 的页面用这些。）

- [ ] **Step 1：装 vitest 并加脚本**

Run: `pnpm add -D vitest`
然后改 `package.json` 的 `scripts`（`"type-check"` 附近）加 `` "test": "vitest run" ``。

- [ ] **Step 2：写测试（先失败）`src/quota-float/rows.test.ts`**

```ts
import { describe, expect, it } from "vitest";
import type { Provider, UsageEntry, UsageSnapshot } from "../lib/types";
import { BALANCE_FULL_CNY, floatRows, shortError, stripBars, stripFill, vendorColor } from "./rows";

function provider(id: string, vendor: string, name: string): Provider {
  return { id, vendor, display_name: name };
}
function planSnap(used: number): UsageSnapshot {
  return { billing_model: "plan", unit: "%", tiers: [{ window: "five_hour", used_pct: used }] };
}
function consumptionSnap(remaining: number): UsageSnapshot {
  return { billing_model: "consumption", unit: "CNY", remaining, tiers: [] };
}

describe("floatRows", () => {
  it("套餐行取裸数值（去掉「剩 」前缀）", () => {
    const rows = floatRows([{ provider_id: "p1", snapshot: planSnap(32) }], [provider("p1", "zhipu", "智谱 Pro")], []);
    expect(rows).toHaveLength(1);
    expect(rows[0].label).toBe("智谱 Pro");
    expect(rows[0].value).toBe("68%");
    expect(rows[0].status).toBe("ok");
  });

  it("按量付费保留 CNY 金额", () => {
    const rows = floatRows([{ provider_id: "p2", snapshot: consumptionSnap(48.77) }], [provider("p2", "deepseek", "DS")], []);
    expect(rows[0].value).toBe("CNY 48.77");
  });

  it("失败行按 kind 给短词，千问 not_configured 为未登录，未知 kind 为查询失败", () => {
    const ps = [
      provider("a", "zhipu", "A"),
      provider("b", "qianwen-token", "千问"),
      provider("c", "deepseek", "C"),
      provider("d", "volcengine-agent", "D"),
    ];
    const usage: UsageEntry[] = [
      { provider_id: "a", error: { kind: "auth", detail: "密钥不对" } },
      { provider_id: "b", error: { kind: "not_configured", detail: "" } },
      { provider_id: "c", error: { kind: "not_configured", detail: "" } },
      { provider_id: "d", error: { kind: "something_new", detail: "" } },
    ];
    const rows = floatRows(usage, ps, []);
    expect(rows.map((r) => r.value)).toEqual(["认证失败", "未登录", "未配置", "查询失败"]);
    expect(rows.every((r) => r.status === "neutral")).toBe(true);
  });

  it("快照读不出数 → 无数据", () => {
    const empty: UsageSnapshot = { billing_model: "plan", unit: "%", tiers: [] };
    const rows = floatRows([{ provider_id: "a", snapshot: empty }], [provider("a", "zhipu", "A")], []);
    expect(rows[0].value).toBe("无数据");
  });

  it("顺序沿用 usage_order，未列者殿后", () => {
    const ps = [provider("a", "zhipu", "A"), provider("b", "deepseek", "B"), provider("c", "volcengine-agent", "C")];
    const usage: UsageEntry[] = [
      { provider_id: "a", snapshot: planSnap(10) },
      { provider_id: "b", snapshot: consumptionSnap(20) },
      { provider_id: "c", snapshot: planSnap(20) },
    ];
    expect(floatRows(usage, ps, ["c", "a"]).map((r) => r.key)).toEqual(["c", "a", "b"]);
  });

  it("空输入返回空数组", () => {
    expect(floatRows([], [provider("a", "zhipu", "A")], [])).toEqual([]);
  });
});

describe("shortError", () => {
  it("覆盖各类 kind", () => {
    expect(shortError("auth", "zhipu")).toBe("认证失败");
    expect(shortError("not_subscribed", "volcengine-agent")).toBe("未订阅");
    expect(shortError("network", "deepseek")).toBe("网络异常");
    expect(shortError("parse", "deepseek")).toBe("解析失败");
    expect(shortError("unsupported", "custom")).toBe("不支持");
    expect(shortError(undefined, "zhipu")).toBe("查询失败");
  });
});

describe("stripFill / vendorColor / stripBars", () => {
  it("套餐剩余比例 = (100 − 已用) / 100", () => {
    expect(stripFill({ provider_id: "p", snapshot: planSnap(32) })).toBeCloseTo(0.68);
    expect(stripFill({ provider_id: "p", snapshot: planSnap(100) })).toBe(0);
  });

  it("按量付费 = 余额 / 100 元，夹在 0..1", () => {
    expect(stripFill({ provider_id: "p", snapshot: consumptionSnap(48.77) })).toBeCloseTo(0.4877);
    expect(stripFill({ provider_id: "p", snapshot: consumptionSnap(BALANCE_FULL_CNY) })).toBe(1);
    expect(stripFill({ provider_id: "p", snapshot: consumptionSnap(150) })).toBe(1);
    expect(stripFill({ provider_id: "p", snapshot: consumptionSnap(-5) })).toBe(0);
  });

  it("无快照 / 读不出数 → null", () => {
    expect(stripFill(undefined)).toBeNull();
    expect(stripFill({ provider_id: "p", error: { kind: "auth", detail: "" } })).toBeNull();
    expect(stripFill({ provider_id: "p", snapshot: { billing_model: "plan", unit: "%", tiers: [] } })).toBeNull();
  });

  it("火山两种 plan 同色，未知厂商为 null", () => {
    expect(vendorColor("volcengine-agent")).toBe("volcengine");
    expect(vendorColor("volcengine-coding")).toBe("volcengine");
    expect(vendorColor("zhipu")).toBe("zhipu");
    expect(vendorColor("custom")).toBeNull();
  });

  it("占位行仍出现在竖线里，fill 为 null", () => {
    const bars = stripBars([{ provider_id: "a", error: { kind: "auth", detail: "" } }], [provider("a", "zhipu", "A")], []);
    expect(bars).toHaveLength(1);
    expect(bars[0].fill).toBeNull();
  });
});
```

- [ ] **Step 3：跑测试确认失败**

Run: `pnpm test`
Expected: FAIL（`./rows` 不存在）。

- [ ] **Step 4：创建 `src/quota-float/rows.ts`**

```ts
// 套餐浮窗的行模型（spec §4）与贴边竖线的取值（§7）。纯函数，无 Vue 依赖。
import type { Provider, UsageEntry } from "../lib/types";
import { deriveQuotaChips, quotaRemaining, type ChipStatus } from "../lib/quotaUtils";

/** 按量付费竖线满格金额（元）；超出封顶 100%。§7。 */
export const BALANCE_FULL_CNY = 100.0;

export type VendorColor = "zhipu" | "volcengine" | "deepseek" | "qianwen" | "opencode";

const VENDOR_COLOR: Record<string, VendorColor> = {
  zhipu: "zhipu",
  "volcengine-agent": "volcengine",
  "volcengine-coding": "volcengine",
  deepseek: "deepseek",
  "qianwen-token": "qianwen",
  opencodego: "opencode",
};

/** 厂商 → 竖线色键（火山两种 plan 同色）；未知厂商 null。§7。 */
export function vendorColor(vendor?: string | null): VendorColor | null {
  return (vendor && VENDOR_COLOR[vendor]) || null;
}

/** 失败短词（§4 表）；完整原因在悬停提示里。 */
const SHORT_ERROR: Record<string, string> = {
  auth: "认证失败",
  not_configured: "未配置",
  not_subscribed: "未订阅",
  network: "网络异常",
  parse: "解析失败",
  unsupported: "不支持",
  other: "查询失败",
};

export function shortError(kind: string | null | undefined, vendor: string | null | undefined): string {
  if (kind === "not_configured" && vendor === "qianwen-token") return "未登录";
  return (kind && SHORT_ERROR[kind]) || SHORT_ERROR.other;
}

export interface FloatRow {
  key: string;
  label: string;
  /** 数值列：裸数值（"68%" / "CNY 48.77"）或占位短词（"认证失败" / "无数据" / "不支持"）。 */
  value: string;
  status: ChipStatus;
  tooltip: string;
}

function baseRows(usage: UsageEntry[], providers: Provider[], order: string[]) {
  const entryById = new Map(usage.map((e) => [e.provider_id, e]));
  return deriveQuotaChips(usage, providers, order).map((chip) => ({
    chip,
    entry: entryById.get(chip.key),
    provider: providers.find((p) => p.id === chip.key),
  }));
}

/** 浮窗完整态的行（§4）：集合、排序、状态、提示全部复用 deriveQuotaChips。 */
export function floatRows(usage: UsageEntry[], providers: Provider[], order: string[]): FloatRow[] {
  return baseRows(usage, providers, order).map(({ chip, entry, provider }) => {
    let value: string;
    if (chip.status !== "neutral") {
      // 能算出数的行：去掉芯片文案前缀「剩 」（与 deriveNodeQuota 的裸数值同格式）。
      value = chip.text.startsWith("剩 ") ? chip.text.slice(2) : chip.text;
    } else if (chip.text === "无数据" || chip.text === "不支持") {
      value = chip.text;
    } else if (entry?.error) {
      value = shortError(entry.error.kind, provider?.vendor);
    } else {
      value = chip.text;
    }
    return { key: chip.key, label: chip.label, value, status: chip.status, tooltip: chip.tooltip ?? "" };
  });
}

/** 剩余比例 0..1（§7）：套餐 = 主窗口剩余 % ÷ 100；按量付费 = 余额 ÷ 100 元。算不出 null。 */
export function stripFill(entry: UsageEntry | undefined): number | null {
  const q = quotaRemaining(entry?.snapshot);
  if (!q) return null;
  const denom = q.billing === "consumption" ? BALANCE_FULL_CNY : 100;
  return Math.min(1, Math.max(0, q.remaining / denom));
}

export interface StripBar {
  key: string;
  fill: number | null;
  vendor: VendorColor | null;
  tooltip: string;
}

/** 贴边竖线的条（§7）：一账号一根，顺序同完整态；占位行 fill=null（页面画灰色空框）。 */
export function stripBars(usage: UsageEntry[], providers: Provider[], order: string[]): StripBar[] {
  return baseRows(usage, providers, order).map(({ chip, entry, provider }) => ({
    key: chip.key,
    fill: stripFill(entry),
    vendor: vendorColor(provider?.vendor),
    tooltip: chip.tooltip ?? "",
  }));
}
```

- [ ] **Step 5：跑测试与类型检查**

Run: `pnpm test`
Expected: PASS（全部用例）。
Run: `pnpm exec vue-tsc --noEmit`
Expected: 0。

---

## Task 7：浮窗页面（完整浮窗 + 贴边竖线 + 悬停展开）

**Files:**
- Create: `quota-float.html`（仓库根，与 `index.html` 并列）
- Create: `src/quota-float/main.ts`
- Create: `src/quota-float/float.css`
- Create: `src/quota-float/QuotaFloat.vue`
- Modify: `vite.config.ts`（多入口）
- Modify: `src/styles/tokens.css`（5 个厂商色 token，深浅两套）

**Interfaces:**
- Consumes: Task 5 的 `commands.ts` 封装与 `QuotaFloatMode`/`SettingsView` 类型；Task 6 的 `floatRows`/`stripBars`/`FloatRow`/`StripBar`；Task 3 的命令与事件（`quota_float_resize` 返回形态、`quota-float-mode` 事件、`quota_float_hover`、`quota_float_close`、`show_main_window`）。
- Produces: 页面在首帧调 `resizeQuotaFloat(rows)` 后由后端显示窗口；`quota-float.html` 打包为 `dist/quota-float.html`。

- [ ] **Step 1：创建 `quota-float.html`**

```html
<!doctype html>
<html lang="zh-CN">
  <head>
    <meta charset="UTF-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1.0" />
    <title>SwitchLM 套餐余量</title>
  </head>
  <body>
    <div id="app"></div>
    <script type="module" src="/src/quota-float/main.ts"></script>
  </body>
</html>
```

（不引 Google 字体——浮窗不发网络字体请求，§4。）

- [ ] **Step 2：创建 `src/quota-float/main.ts`**

```ts
import { createApp } from "vue";
import "../styles/tokens.css";
import "./float.css";
import QuotaFloat from "./QuotaFloat.vue";

createApp(QuotaFloat).mount("#app");
```

（`tokens.css` 先、`float.css` 后：后者把 `body` 的背景覆盖成透明，两个选择器同优先级、后到的赢。）

- [ ] **Step 3：创建 `src/quota-float/float.css`**

```css
/* 浮窗页面：透明底 + 两种布局（完整浮窗 / 贴边竖线）。spec §4、§7。 */
html,
body,
#app {
  margin: 0;
  height: 100%;
  background: transparent;
  overflow: hidden;
}
body {
  color: var(--sl-ink);
  font-family: var(--sl-font-sans);
  font-size: 13px;
  line-height: 1;
  user-select: none;
  -webkit-user-select: none;
}
.root {
  box-sizing: border-box;
  height: 100%;
  width: 100%;
}
.root.is-full {
  padding: 6px; /* 四周透明边：放 CSS 阴影 */
}

/* ---- 完整浮窗（§4） ---- */
.panel {
  box-sizing: border-box;
  height: 100%;
  padding: 0 12px 6px;
  border: 1px solid var(--sl-line);
  border-radius: var(--sl-radius);
  background: var(--sl-panel);
  box-shadow: 0 4px 16px rgba(0, 0, 0, 0.35);
}
.titlebar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  height: 26px;
  font-size: 12px;
  font-weight: 600;
  color: var(--sl-text-3);
}
.close {
  all: unset;
  cursor: pointer;
  color: var(--sl-text-3);
  font-size: 14px;
  line-height: 1;
  padding: 0 2px;
}
.close:hover {
  color: var(--sl-ink);
}
.rows {
  max-height: 352px; /* 16 × 22 */
  overflow-y: auto;
}
.row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  height: 22px;
  padding: 0 4px;
  border-radius: 4px;
  cursor: pointer;
}
.row:hover {
  background: rgba(127, 127, 127, 0.14);
}
.row.empty {
  cursor: default;
  color: var(--sl-text-3);
}
.name {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.value {
  flex: 0 0 auto;
  font-variant-numeric: tabular-nums;
}
.st-ok {
  color: var(--sl-ink);
}
.st-warn {
  color: var(--sl-cool);
}
.st-danger {
  color: var(--sl-trip);
}
.st-neutral {
  color: var(--sl-text-3);
}

/* ---- 贴边竖线（§7）：竖线 8×40，间距 4，四周留白 6 → 高 52、宽 8 + 12n ---- */
.strip {
  box-sizing: border-box;
  display: flex;
  align-items: center;
  gap: 4px;
  height: 100%;
  padding: 6px;
  border-radius: 4px;
  background: var(--sl-panel);
}
.bar {
  position: relative;
  box-sizing: border-box;
  flex: 0 0 auto;
  width: 8px;
  height: 40px;
  border: 1px solid var(--bar-color, var(--sl-text-3));
  background: var(--sl-line); /* 上段「已用」灰 */
}
.bar.is-empty {
  background: transparent; /* 占位行：只有灰框 */
}
.bar-fill {
  position: absolute;
  left: 0;
  right: 0;
  bottom: 0;
  background: var(--bar-color); /* 下段「剩余」服务商色 */
}
.v-zhipu {
  --bar-color: var(--sl-vendor-zhipu);
}
.v-volcengine {
  --bar-color: var(--sl-vendor-volcengine);
}
.v-deepseek {
  --bar-color: var(--sl-vendor-deepseek);
}
.v-qianwen {
  --bar-color: var(--sl-vendor-qianwen);
}
.v-opencode {
  --bar-color: var(--sl-vendor-opencode);
}
```

- [ ] **Step 4：创建 `src/quota-float/QuotaFloat.vue`**

```vue
<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import * as api from "../lib/commands";
import type { Provider, QuotaFloatMode, SettingsView, UsageEntry } from "../lib/types";
import { DEFAULT_USAGE_REFRESH_SECS, MAX_USAGE_REFRESH_SECS, MIN_USAGE_REFRESH_SECS } from "../lib/types";
import { floatRows, stripBars } from "./rows";

const data = ref<{ usage: UsageEntry[]; providers: Provider[]; order: string[] }>({
  usage: [],
  providers: [],
  order: [],
});
const rowsData = computed(() => floatRows(data.value.usage, data.value.providers, data.value.order));
const bars = computed(() => {
  const b = stripBars(data.value.usage, data.value.providers, data.value.order);
  // 没有任何可显示的套餐时画 1 根灰色空框（§7）
  return b.length > 0 ? b : [{ key: "__empty__", fill: null, vendor: null, tooltip: "" }];
});
const mode = ref<QuotaFloatMode>({ docked: false, expanded: false, edge: null });
/** 首次 resize 返回前不渲染（窗口此时不可见，避免贴边启动时闪一下完整布局）。 */
const ready = ref(false);
const stripMode = computed(() => mode.value.docked && !mode.value.expanded);

let pollTimer: number | null = null;
let unlistenMode: UnlistenFn | null = null;
let enterTimer: number | null = null;
let leaveTimer: number | null = null;
let intervalSecs = DEFAULT_USAGE_REFRESH_SECS;

function applyMode(m: QuotaFloatMode) {
  mode.value = { docked: !!m.docked, expanded: !!m.expanded, edge: m.edge ?? null };
}

async function refresh() {
  try {
    const [usage, providers, order] = await Promise.all([
      api.getAllUsage(),
      api.getProviders(),
      api.getUsageOrder(),
    ]);
    data.value = { usage, providers, order };
  } catch {
    // 某一轮失败静默，下一轮重试（§4）
  }
  try {
    // 首帧契约（§3）：拖完数据就报行数，后端据此定尺寸并显示窗口；返回值带当前形态（§7）。
    const m = await api.resizeQuotaFloat(Math.max(1, rowsData.value.length));
    applyMode(m);
    ready.value = true;
  } catch {
    // 窗口已关闭等：忽略
  }
}

/** 悬停展开（§7）：进小条停 200 ms 才展开；离开完整窗 300 ms 才收回。 */
function onEnter() {
  if (!(mode.value.docked && !mode.value.expanded)) return;
  if (leaveTimer != null) {
    clearTimeout(leaveTimer);
    leaveTimer = null;
  }
  if (enterTimer != null) clearTimeout(enterTimer);
  enterTimer = window.setTimeout(() => {
    enterTimer = null;
    if (mode.value.docked && !mode.value.expanded) {
      api.hoverQuotaFloat(true).catch(() => {});
    }
  }, 200);
}
function onLeave() {
  if (enterTimer != null) {
    clearTimeout(enterTimer);
    enterTimer = null;
  }
  if (!(mode.value.docked && mode.value.expanded)) return;
  if (leaveTimer != null) clearTimeout(leaveTimer);
  leaveTimer = window.setTimeout(() => {
    leaveTimer = null;
    if (mode.value.docked && mode.value.expanded) {
      api.hoverQuotaFloat(false).catch(() => {});
    }
  }, 300);
}

function onRowClick() {
  api.showMainWindow().catch(() => {});
}
function onClose() {
  api.closeQuotaFloat().catch(() => {});
}

onMounted(async () => {
  try {
    const s: SettingsView = await api.getSettings();
    intervalSecs = Math.min(
      MAX_USAGE_REFRESH_SECS,
      Math.max(MIN_USAGE_REFRESH_SECS, s.usage_refresh_interval_secs || DEFAULT_USAGE_REFRESH_SECS),
    );
  } catch {
    // 用默认间隔
  }
  listen<QuotaFloatMode>("quota-float-mode", (e) => applyMode(e.payload))
    .then((un) => {
      unlistenMode = un;
    })
    .catch(() => {});
  await refresh();
  pollTimer = window.setInterval(() => {
    refresh().catch(() => {});
  }, intervalSecs * 1000);
});

onBeforeUnmount(() => {
  if (pollTimer != null) clearInterval(pollTimer);
  if (enterTimer != null) clearTimeout(enterTimer);
  if (leaveTimer != null) clearTimeout(leaveTimer);
  unlistenMode?.();
});
</script>

<template>
  <div
    v-if="ready"
    class="root"
    :class="stripMode ? 'is-strip' : 'is-full'"
    @mouseenter="onEnter"
    @mouseleave="onLeave"
  >
    <!-- 贴边竖线（§7）：deep = 整棵子树可拖，拖动沿边移动 -->
    <div v-if="stripMode" class="strip" data-tauri-drag-region="deep">
      <div
        v-for="b in bars"
        :key="b.key"
        class="bar"
        :class="b.fill == null ? 'is-empty' : b.vendor ? 'v-' + b.vendor : ''"
        :title="b.tooltip"
      >
        <div v-if="b.fill != null" class="bar-fill" :style="{ height: b.fill * 100 + '%' }"></div>
      </div>
    </div>
    <div v-else class="panel">
      <div class="titlebar" data-tauri-drag-region>
        <span data-tauri-drag-region>套餐余量</span>
        <button class="close" title="关闭" @click="onClose">✕</button>
      </div>
      <div class="rows">
        <div v-if="rowsData.length === 0" class="row empty" title="暂无可显示的套餐">暂无用量数据</div>
        <div v-for="r in rowsData" :key="r.key" class="row" :title="r.tooltip" @click="onRowClick">
          <span class="name">{{ r.label }}</span>
          <span class="value" :class="'st-' + r.status">{{ r.value }}</span>
        </div>
      </div>
    </div>
  </div>
</template>
```

- [ ] **Step 5：`vite.config.ts` 加多入口**

在 `server: { … },` 之后、`}));` 之前加：

```ts
  // 套餐浮窗是独立入口（spec §2）：产物 dist/quota-float.html 与 dist/index.html 并列。
  build: {
    rollupOptions: {
      input: {
        main: "index.html",
        quotaFloat: "quota-float.html",
      },
    },
  },
```

- [ ] **Step 6：`tokens.css` 加厂商色 token**

浅色 `:root` 里 `--sl-ok: #1f9d63; /* healthy (used sparingly) */` 之后加：

```css
  /* 套餐浮窗竖线的厂商色（§7）；只用于 CSS，不进 Naive UI 主题覆盖 */
  --sl-vendor-zhipu: #3b5bdb;
  --sl-vendor-volcengine: #d97706;
  --sl-vendor-deepseek: #7c3aed;
  --sl-vendor-qianwen: #0d9488;
  --sl-vendor-opencode: #1f9d63;
```

深色 `@media (prefers-color-scheme: dark)` 块里 `--sl-ok: #3fd17f;` 之后加：

```css
    --sl-vendor-zhipu: #5b7cfa;
    --sl-vendor-volcengine: #f0b429;
    --sl-vendor-deepseek: #a78bfa;
    --sl-vendor-qianwen: #2dd4bf;
    --sl-vendor-opencode: #3fd17f;
```

- [ ] **Step 7：构建验证**

Run: `pnpm build`
Expected: `vue-tsc` 通过；vite 产出 `dist/index.html` 与 `dist/quota-float.html`（`ls dist/*.html` 确认两个都在）。
Run: `pnpm test`
Expected: PASS（Task 6 的测试不受影响）。

- [ ] **Step 8：最小手工冒烟（可选但推荐，Windows）**

Run: `pnpm tauri dev`（先退出正式版，避免端口 6950 冲突）
1. 托盘右键勾选「套餐浮窗」→ 浮窗出现；取消勾选 → 消失。
2. 悬停某行能看到原生提示（可超出窗口）；点 ✕ → 关闭且托盘勾选消失。
3. 拖到屏幕左/右边缘松手 → 收成竖线小条；鼠标停 200 ms 展开、移开 300 ms 收回；把展开的浮窗拖离边缘 → 变回普通浮窗。

（Linux 的相关项见 §12 待验证，不在本任务验收。）

---

## Task 8：设置页卡片与事件同步

**Files:**
- Modify: `src/views/Settings.vue`

**Interfaces:**
- Consumes: Task 5 的 `useSystemStore().saveQuotaFloat`、`SettingsView.quota_float_enabled`；Task 3 的事件 `quota-float-changed`（`default.json` 已有 `core:event:allow-listen` / `allow-unlisten`）。
- Produces: 设置页「套餐浮窗」卡片（§8），`NSwitch` 值只来自 `system.settings`（无乐观更新），收到事件后重读设置。

- [ ] **Step 1：脚本改动（`<script setup lang="ts">`）**

1）`import { computed, onMounted, ref, watch } from "vue";` 改为 `import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";`。

2）在 naive-ui import 之后加：

```ts
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
```

3）在 `toggleBackgroundDestroy` 函数之后加：

```ts
async function toggleQuotaFloat(on: boolean) {
  try {
    await system.saveQuotaFloat(on);
    msg.success(on ? "已开启套餐浮窗" : "已关闭套餐浮窗");
  } catch (e) {
    msg.error(`设置失败：${String(e)}`);
  }
}

// 浮窗上点 ✕ / Alt+F4 / 托盘勾选都会改设置：收到事件重读（§8 一致性）。
let unlistenQuotaFloat: UnlistenFn | null = null;
```

4）`onMounted(async () => { await Promise.all([...]); });` 之后加：

```ts
onMounted(() => {
  listen("quota-float-changed", () => {
    system.loadSettings().catch(() => {});
  })
    .then((un) => {
      unlistenQuotaFloat = un;
    })
    .catch(() => {});
});
onBeforeUnmount(() => {
  unlistenQuotaFloat?.();
});
```

- [ ] **Step 2：模板加卡片（在「用量刷新间隔」`NCard` 之后、「日志」`NCard` 之前）**

```html
    <NCard title="套餐浮窗" size="small">
      <NSpace align="center" :size="12">
        <NSwitch
          :value="system.settings?.quota_float_enabled ?? false"
          @update:value="(v: boolean) => toggleQuotaFloat(v)"
        />
        <span class="muted">
          在桌面显示一个置顶小窗，常驻显示各套餐剩余额度，刷新跟随用量刷新间隔。浮窗开着时界面进程常驻，约多占 150 MB 内存。
        </span>
      </NSpace>
    </NCard>
```

- [ ] **Step 3：类型检查与构建**

Run: `pnpm build`
Expected: 通过。

---

## Task 9：全量验证与手工冒烟

**Files:** 无新文件（只验证；若有失败按报错回到对应任务修）。

- [ ] **Step 1：后端全量测试**

Run: `cargo test --manifest-path src-tauri/Cargo.toml`
Expected: 全部通过（含 Task 1 的 3 个新配置测试、Task 2 的 12 个几何测试、Task 4 的托盘测试）。

- [ ] **Step 2：clippy 对账**

Run: `cargo clippy --manifest-path src-tauri/Cargo.toml 2>&1 | grep -c "^warning: "`
Expected: ≤ 26（新增警告为 0；若多了，用 `... 2>&1 | grep -A1 "^warning:"` 定位并修）。

- [ ] **Step 3：前端构建与单测**

Run: `pnpm build`
Expected: `vue-tsc --noEmit` 0；`ls dist/quota-float.html dist/index.html` 两个都在。
Run: `pnpm test`
Expected: 全部 PASS。

- [ ] **Step 4：手工冒烟（Windows，`pnpm tauri dev`；先退出正式版避免 6950 冲突）**

逐条勾（对应 spec §11）：

- [ ] 1. 托盘勾选 → 浮窗出现；取消勾选、✕、Alt+F4 → 消失，且托盘勾选和设置页开关同步（在设置页开着时点浮窗 ✕，开关立即变关）。
- [ ] 2. 拖动后重启，位置不变。
- [ ] 3. 三档套餐只显示 5 小时档；按量付费显示余额；颜色阈值；行顺序与「套餐用量」页一致；悬停提示能超出浮窗边界。
- [ ] 4. 主窗口收进托盘 5 分钟后被销毁，浮窗仍在并继续刷新；点行 → 主窗口出现并置前。
- [ ] 5. 开机自启且开关开着 → 浮窗出现，不抢焦点（可先手动用 `switchlm.exe --autostart` 试，再验真自启）。
- [ ] 6. 多显示器：拖到副屏重启仍在原处；拔掉副屏后回到主屏内；两块屏缩放比例不同时窗口在屏内。
- [ ] 7. 浮窗开着时任务栏只有主窗口一个按钮；看一眼 Alt+Tab 是否出现浮窗（记入 §12 待验证）。
- [ ] 8. 拖到左/右边缘松手 → 收成小条；悬停 200 毫秒展开、移开 300 毫秒收回；展开态把浮窗拖离边缘松手 → 变回普通浮窗；拖小条沿边上下；重启后贴边态、贴边位置不变。竖线颜色按厂商、彩色段长度与数值一致、占位行为灰色空框、悬停提示正确。

- [ ] **Step 5：收尾（可选）**

- 若判定 `%TEMP%\switchlm-float-probe\`（1.8 MB，一次性原型的源码/日志/截图）不再需要，可删。
- 把冒烟里 Alt+Tab / Win+D / 多屏缩放 / 真开机自启的结果补记到 spec §12。

---

## 计划自查（写完后的核对）

**Spec 覆盖**

| spec 章节 | 落点 |
|---|---|
| §3 窗口参数 / 首帧契约 / 兜底 / 统一开关入口 / 串行锁 / 关闭先收位置 / 退出 flush | Task 3（quota_float.rs）、Task 4（quit_app、tray quit） |
| §4 行模型、短词、悬停提示、名称省略、刷新、空态、外观、不加载网络字体 | Task 5（`quotaRemaining`、`vendors.ts`）、Task 6（`rows.ts` + 测试）、Task 7（页面 + CSS） |
| §5 尺寸、位置记忆、回屏、行数变化、Wayland 跳过 | Task 2（纯函数）、Task 3（防抖写盘、`apply_size`、`handle_moved` 过滤） |
| §6 交互、权限 | Task 7（拖动区、✕、点行、悬停）、Task 4（capability） |
| §7 贴边收缩条三形态、判定、悬停展开、协议、画法、厂商色 | Task 2（`dock_edge` / `strip_size` / `strip_position` / `expanded_position`）、Task 3（`settle_drag` / `hover` / 事件）、Task 6（`stripFill` / `vendorColor` / `stripBars`）、Task 7（竖线布局、200/300 ms 定时器）、Task 7 Step 6（tokens） |
| §8 开关、托盘勾选、设置页卡片、一致性事件 | Task 3（`set_enabled` emit）、Task 4（托盘）、Task 5（store/types）、Task 8（Settings.vue） |
| §11 测试清单 | Task 1、2、4、6 的单测 + Task 9 冒烟 |
| §12 待验证 / Linux | 不在本计划内实现，Task 9 Step 5 记录结果 |

**类型/命名一致性**：`quota_float_resize` 命令 ↔ `commands.ts` `resizeQuotaFloat` ↔ 返回 `QuotaFloatMode { docked, expanded, edge? }`（Rust `Option<DockEdge>` 小写序列化 → TS `"left" | "right"`）；事件名 `quota-float-changed` / `quota-float-mode` 三处（Rust 常量、页面/设置页 `listen`）一致；`floatRows` / `stripBars` / `stripFill` / `vendorColor` 在 Task 6 定义、Task 7 引用一致；`QuotaFloatHandle` 在 Task 3 定义并 `app.manage`，`flush_pending_position(app, bool)` 在 Task 3 定义、Task 4 两处调用参数一致（`true`）。

**占位符检查**：无 TBD / TODO / 「类似任务 N」；每个代码步骤给了完整代码或精确替换锚点。

