//! 套餐浮窗：置顶额度小窗（Tauri 第二个网页窗口）。见
//! docs/superpowers/specs/2026-12-23-quota-float-window-design.md。
//! 本文件前半是纯几何（可单测），后半是窗口运行时（Task 3）。

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::config::{DockEdge, QuotaFloatDockState, Settings, WindowPos};
use crate::proxy::AppState;

pub const FLOAT_LABEL: &str = "quota-float";
pub const EVENT_CHANGED: &str = "quota-float-changed";
pub const EVENT_MODE: &str = "quota-float-mode";
pub const EVENT_PREVIEW: &str = "quota-float-dock-preview";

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
/// 拖动中在贴边范围里的停留门槛（毫秒）：停留到点才钉住，防止拖着窗口跨过两屏交界时闪一下贴边。§7
pub const DOCK_DWELL_MS: u64 = 100;
/// 拖动中等待真正松开鼠标的轮询间隔（毫秒，Windows 查按键状态）。§7
pub const RELEASE_POLL_MS: u64 = 30;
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
        if area > 0 && best.is_none_or(|(_, a)| area > a) {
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

/// §7：退出贴边时完整浮窗的落位。近边与小条（或已展开的浮窗）的近边对齐——贴右边则右缘对齐、
/// 贴左边则左缘对齐——再夹进工作区，并保证落位后不在贴边阈值内（否则下一次判定又贴回去）。
pub fn undock_position(edge: DockEdge, cur: Rect, full_phys: (i32, i32), work: Rect, threshold: i32) -> WindowPos {
    let x0 = match edge {
        DockEdge::Right => cur.x + cur.w - full_phys.0,
        DockEdge::Left => cur.x,
    };
    let p = clamp_into(WindowPos { x: x0, y: cur.y }, full_phys, work);
    // 落位的近边与屏幕边至少隔 threshold + 1；窗口比工作区还宽时退回夹进工作区的结果。
    let max_x = (work.x + work.w - full_phys.0).max(work.x);
    let keep_out = threshold.saturating_add(1);
    let x = match edge {
        DockEdge::Right => p.x.min(max_x - keep_out),
        DockEdge::Left => p.x.max(work.x + keep_out),
    };
    WindowPos { x: clamp_axis(x, work.x, max_x), y: p.y }
}

/// 鼠标点（物理像素）是否落在矩形内，压在边上算在内。
pub fn rect_contains(r: Rect, x: i32, y: i32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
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

// ---- 运行时状态 ----

/// 浮窗运行时状态（经 `app.manage` 注入，只活在进程内，不持久化）。
pub struct QuotaFloatHandle {
    enable_lock: tokio::sync::Mutex<()>,
    pending: Mutex<Pending>,
    save_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    drag_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    fallback_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    /// 当前窗口在贴边范围里预备钉住的边（None = 不在范围）。§7
    dock_arm: Mutex<Option<DockEdge>>,
    dock_dwell_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    /// 拖动中已钉住（左上角钉在小条贴边位置、尺寸还没缩）。Some = 还按着鼠标、不响应移动。§7
    drag_lock: Mutex<Option<DockLock>>,
    mode: Mutex<Mode>,
    rows: AtomicU32,
    shown_once: AtomicBool,
}

#[derive(Default)]
struct Pending {
    pos: Option<WindowPos>,
    dock: Option<QuotaFloatDockState>,
    clear_dock: bool,
}

/// 拖动中钉住的状态（§7）：窗口左上角钉在小条的贴边位置（`target`，物理像素），尺寸在松开前不改——
/// 系统拖动（模态移动循环）期间改窗口尺寸会被系统按原尺寸挡住，WebView2 内容也不跟着收敛。
#[derive(Debug, Clone, Copy, PartialEq)]
struct DockLock {
    edge: DockEdge,
    target: WindowPos,
}

/// `quota-float-dock-preview` 载荷（§7）：拖动中钉住，页面把贴边小条画在窗口左上角（其余透明）。
#[derive(Debug, Clone, Copy, serde::Serialize, PartialEq)]
pub struct DockPreview {
    pub edge: DockEdge,
}

/// 一次 `Moved` 后贴边预备该怎么变（纯函数，便于单测）。§7
#[derive(Debug, Clone, Copy, PartialEq)]
enum DockArmAction {
    Nothing,
    /// 刚进贴边范围（或换了边）：开始停留计时
    Arm,
    /// 离开贴边范围：取消停留计时
    Cancel,
}

fn dock_arm_step(armed: &mut Option<DockEdge>, edge: Option<DockEdge>) -> DockArmAction {
    match (*armed, edge) {
        (None, None) => DockArmAction::Nothing,
        (None, Some(e)) => {
            *armed = Some(e);
            DockArmAction::Arm
        }
        (Some(a), Some(b)) if a == b => DockArmAction::Nothing,
        (Some(_), Some(b)) => {
            *armed = Some(b);
            DockArmAction::Arm
        }
        (Some(_), None) => {
            *armed = None;
            DockArmAction::Cancel
        }
    }
}

/// 鼠标左键此刻是否按下（§7「松手才定」）：Windows 查真实按键状态；其它平台没有跨平台接口 → None，
/// 退回「窗口静止 200 毫秒 = 松手」。
#[cfg(target_os = "windows")]
fn pointer_left_down() -> Option<bool> {
    #[link(name = "user32")]
    extern "system" {
        fn GetAsyncKeyState(v_key: i32) -> i16;
    }
    const VK_LBUTTON: i32 = 0x01;
    Some((unsafe { GetAsyncKeyState(VK_LBUTTON) } as u16 & 0x8000) != 0)
}

#[cfg(not(target_os = "windows"))]
fn pointer_left_down() -> Option<bool> {
    None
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
    pub edge: Option<DockEdge>,
    /// 形态变化那一刻鼠标是否在浮窗矩形内（§7：贴边成小条时鼠标正压在上面，不算悬停）
    pub pointer_inside: bool,
}

impl Default for QuotaFloatHandle {
    fn default() -> Self {
        Self {
            enable_lock: tokio::sync::Mutex::new(()),
            pending: Mutex::new(Pending::default()),
            save_task: Mutex::new(None),
            drag_task: Mutex::new(None),
            fallback_task: Mutex::new(None),
            dock_arm: Mutex::new(None),
            dock_dwell_task: Mutex::new(None),
            drag_lock: Mutex::new(None),
            mode: Mutex::new(Mode::default()),
            rows: AtomicU32::new(1),
            shown_once: AtomicBool::new(false),
        }
    }
}

fn mode_payload(m: &Mode, pointer_inside: bool) -> QuotaFloatMode {
    QuotaFloatMode { docked: m.docked.is_some(), expanded: m.expanded, edge: m.docked, pointer_inside }
}

/// 鼠标此刻是否在浮窗矩形内（查不到按不在处理）。会阻塞等主线程，只能在非主线程调用。
fn pointer_inside(win: &WebviewWindow) -> bool {
    let (Ok(pos), Ok(size), Ok(cur)) = (win.outer_position(), win.outer_size(), win.cursor_position()) else {
        return false;
    };
    let r = Rect { x: pos.x, y: pos.y, w: size.width as i32, h: size.height as i32 };
    rect_contains(r, cur.x.round() as i32, cur.y.round() as i32)
}

fn emit_current_mode(app: &AppHandle) {
    // 窗口调用先做且不持 mode 锁：主线程的 Moved 处理也要取这把锁。
    let inside = app.get_webview_window(FLOAT_LABEL).map(|w| pointer_inside(&w)).unwrap_or(false);
    let handle = app.state::<QuotaFloatHandle>();
    let payload = mode_payload(&handle.mode.lock().unwrap(), inside);
    let _ = app.emit(EVENT_MODE, payload);
}

fn cancel_timer(slot: &Mutex<Option<tauri::async_runtime::JoinHandle<()>>>) {
    if let Some(h) = slot.lock().unwrap().take() {
        h.abort();
    }
}

/// Wayland 会话判定（纯函数便于单测）：存在 `WAYLAND_DISPLAY` 或 `XDG_SESSION_TYPE=wayland`。§5。
fn wayland_session(xdg_session_type: Option<&str>, wayland_display: Option<&str>) -> bool {
    wayland_display.is_some_and(|v| !v.is_empty())
        || xdg_session_type.is_some_and(|v| v.eq_ignore_ascii_case("wayland"))
}

/// 当前进程是否 Linux Wayland（非 Linux 恒 false）。§5。
fn is_wayland() -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    wayland_session(
        std::env::var("XDG_SESSION_TYPE").ok().as_deref(),
        std::env::var("WAYLAND_DISPLAY").ok().as_deref(),
    )
}

/// 只在目标位置与当前不同时才 set_position；Wayland 不定位（§5）；避免同位置 SetWindowPos
/// 触发 `Moved` → `settle_drag` → `set_position` 自激循环。
fn set_position_if_changed(win: &WebviewWindow, target: WindowPos) {
    if is_wayland() {
        return;
    }
    if let Ok(cur) = win.outer_position() {
        if cur.x == target.x && cur.y == target.y {
            return;
        }
    }
    let _ = win.set_position(tauri::PhysicalPosition::new(target.x, target.y));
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
        let (pos, dock, clear_dock) = {
            let mut p = handle.pending.lock().unwrap();
            (p.pos.take(), p.dock.take(), std::mem::replace(&mut p.clear_dock, false))
        };
        {
            let mut cfg = state.config.write().await;
            cfg.settings.quota_float_enabled = false;
            apply_pending_settings(&mut cfg.settings, pos, dock, clear_dock);
            crate::commands::persist(app, &cfg)?;
        }
        if let Some(win) = app.get_webview_window(FLOAT_LABEL) {
            let _ = win.destroy();
        }
        *handle.mode.lock().unwrap() = Mode::default();
        handle.shown_once.store(false, Ordering::SeqCst);
        cancel_timer(&handle.drag_task);
        cancel_timer(&handle.fallback_task);
        *handle.drag_lock.lock().unwrap() = None;
        *handle.dock_arm.lock().unwrap() = None;
        cancel_timer(&handle.dock_dwell_task);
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
    set_position_if_changed(win, pos);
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
        return Ok(mode_payload(&mode, false));
    };
    let docked = mode.docked.filter(|_| !mode.expanded);
    let logical = if docked.is_some() { strip_size(rows) } else { window_size(rows) };
    apply_size(&win, docked, logical)?;
    if !handle.shown_once.swap(true, Ordering::SeqCst) {
        cancel_timer(&handle.fallback_task);
        win.show().map_err(|e| e.to_string())?;
    }
    Ok(mode_payload(&mode, pointer_inside(&win)))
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
            set_position_if_changed(win, target);
        }
        None => {
            let (_, h) = physical_size(logical, scale);
            if pos.y + h > work.y + work.h {
                let y = (work.y + work.h - h).max(work.y);
                set_position_if_changed(win, WindowPos { x: pos.x, y });
            }
        }
    }
    Ok(())
}

/// `quota_float_hover(over)`：贴边态悬停展开 / 收回（立即生效；200/300 ms 延迟在页面里）。
/// 拖动中贴边钉住还没松手时不响应（§7）。
pub fn hover(app: &AppHandle, over: bool) {
    let handle = app.state::<QuotaFloatHandle>();
    if handle.drag_lock.lock().unwrap().is_some() {
        return;
    }
    let Some(win) = app.get_webview_window(FLOAT_LABEL) else { return };
    let (edge, rows) = {
        let mode = handle.mode.lock().unwrap();
        match mode.docked {
            Some(edge) if mode.expanded != over => (edge, handle.rows.load(Ordering::SeqCst) as usize),
            _ => return,
        }
    };
    let (Ok(Some(mon)), Ok(pos), Ok(size)) = (win.current_monitor(), win.outer_position(), win.outer_size()) else {
        return;
    };
    let work = monitor_geom(&mon).work_rect();
    let scale = mon.scale_factor();
    if over {
        let strip = Rect { x: pos.x, y: pos.y, w: size.width as i32, h: size.height as i32 };
        let full = window_size(rows);
        let target = expanded_position(edge, strip, full, work, scale);
        {
            let mut mode = handle.mode.lock().unwrap();
            if mode.docked != Some(edge) || mode.expanded == over {
                return;
            }
            mode.expanded = true;
            mode.strip_y = strip.y;
        }
        let _ = win.set_size(tauri::LogicalSize::new(full.0, full.1));
        set_position_if_changed(&win, target);
    } else {
        let strip = strip_size(rows);
        let strip_y = handle.mode.lock().unwrap().strip_y;
        let target = strip_position(edge, strip_y, strip, work, scale);
        {
            let mut mode = handle.mode.lock().unwrap();
            if mode.docked != Some(edge) || mode.expanded == over {
                return;
            }
            mode.expanded = false;
        }
        let _ = win.set_size(tauri::LogicalSize::new(strip.0, strip.1));
        set_position_if_changed(&win, target);
    }
    emit_current_mode(app);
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
            *handle.drag_lock.lock().unwrap() = None;
            *handle.dock_arm.lock().unwrap() = None;
            cancel_timer(&handle.dock_dwell_task);
        }
        _ => {}
    }
}

/// 拖动中的 `Moved`：普通态记待写位置并做贴边预览、贴边折叠态记贴边 y（§5、§7）；
/// 所有形态都重置 200 ms 拖动停判定（Wayland 不记录，§5）。
fn handle_moved(app: &AppHandle) {
    if is_wayland() {
        return;
    }
    let Some(win) = app.get_webview_window(FLOAT_LABEL) else { return };
    // 隐藏期定位、Win+D 收起等噪声一律忽略（§5）。
    if !win.is_visible().unwrap_or(false) || win.is_minimized().unwrap_or(true) {
        return;
    }
    let pos = win.outer_position().ok();
    let handle = app.state::<QuotaFloatHandle>();
    // 贴边钉住中（鼠标还按着）：系统拖动挪走就立刻拉回钉住位置，不记位置、不重判（§7）。
    let pinned = *handle.drag_lock.lock().unwrap();
    if let Some(lock) = pinned {
        set_position_if_changed(&win, lock.target);
        schedule_drag_settle(app);
        return;
    }
    let (docked, expanded) = {
        let m = handle.mode.lock().unwrap();
        (m.docked, m.expanded)
    };
    match docked {
        None => {
            if let Some(p) = pos {
                handle.pending.lock().unwrap().pos = Some(WindowPos { x: p.x, y: p.y });
                schedule_save(app);
                if let Ok(size) = win.outer_size() {
                    update_dock_arm(app, &win, Rect { x: p.x, y: p.y, w: size.width as i32, h: size.height as i32 });
                }
            }
        }
        // 贴边折叠态：只更新 quota_float_dock.y（§7）
        Some(edge) if !expanded => {
            if let Some(p) = pos {
                let mut pend = handle.pending.lock().unwrap();
                pend.dock = Some(QuotaFloatDockState { edge, y: p.y });
                pend.clear_dock = false;
                drop(pend);
                schedule_save(app);
            }
        }
        // 展开态：悬停展开的完整浮窗被拖离贴边范围 → 立刻退出贴边，按普通浮窗继续拖（§7）。
        // 否则同一次拖动里拖离再拖回，会一直卡在「展开+贴边」状态，贴边也不收缩。
        Some(edge) => {
            if let (Some(p), Ok(size), Ok(Some(mon))) = (pos, win.outer_size(), win.current_monitor()) {
                let m = monitor_geom(&mon);
                let threshold = (DOCK_THRESHOLD * m.scale).round() as i32;
                let rect = Rect { x: p.x, y: p.y, w: size.width as i32, h: size.height as i32 };
                if dock_edge(rect, m.work_rect(), threshold).is_none() {
                    let mut undocked = false;
                    {
                        let mut mode = handle.mode.lock().unwrap();
                        if mode.docked == Some(edge) && mode.expanded {
                            mode.docked = None;
                            mode.expanded = false;
                            undocked = true;
                        }
                    }
                    if undocked {
                        let mut pend = handle.pending.lock().unwrap();
                        pend.pos = Some(WindowPos { x: p.x, y: p.y });
                        pend.dock = None;
                        pend.clear_dock = true;
                        drop(pend);
                        schedule_save(app);
                        emit_current_mode(app);
                    }
                }
            }
        }
    }
    schedule_drag_settle(app);
}

// ---- 拖动中贴边即钉住（§7） ----

/// 普通浮窗被拖动时实时判定：窗口边缘进入贴边范围并停留 `DOCK_DWELL_MS` → 直接钉住成贴边小条；
/// 停留期间离开范围 → 取消预备。判定与 `settle_drag` 同一条规则。
fn update_dock_arm(app: &AppHandle, win: &WebviewWindow, rect: Rect) {
    let Ok(Some(mon)) = win.current_monitor() else { return };
    let m = monitor_geom(&mon);
    let threshold = (DOCK_THRESHOLD * m.scale).round() as i32;
    let edge = dock_edge(rect, m.work_rect(), threshold);
    let handle = app.state::<QuotaFloatHandle>();
    let action = dock_arm_step(&mut handle.dock_arm.lock().unwrap(), edge);
    match action {
        DockArmAction::Nothing => {}
        DockArmAction::Arm => schedule_dock_dwell(app),
        DockArmAction::Cancel => cancel_timer(&handle.dock_dwell_task),
    }
}

/// 进了贴边范围：停留 `DOCK_DWELL_MS` 才钉住（跨过两屏交界不会闪一下贴边）。
fn schedule_dock_dwell(app: &AppHandle) {
    let handle = app.state::<QuotaFloatHandle>();
    cancel_timer(&handle.dock_dwell_task);
    let app2 = app.clone();
    let task = tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(DOCK_DWELL_MS)).await;
        try_dock_lock(&app2);
    });
    *handle.dock_dwell_task.lock().unwrap() = Some(task);
}

/// 结束系统拖动（Windows：`WM_CANCELMODE` 取消正在进行的移动循环），之后鼠标再移动窗口也不跟着走且不闪（§7）。
/// 取消时系统可能把窗口还原到拖动前的位置，调用方随后再定位一次、`handle_moved` 也会拉回。
#[cfg(target_os = "windows")]
fn cancel_system_drag(win: &WebviewWindow) {
    #[link(name = "user32")]
    extern "system" {
        fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
    }
    const WM_CANCELMODE: u32 = 0x001F;
    if let Ok(hwnd) = win.hwnd() {
        let _ = unsafe { PostMessageW(hwnd.0 as isize, WM_CANCELMODE, 0, 0) };
    }
}

/// 结束系统拖动：没有通用跨平台接口，其它平台靠 `handle_moved` 把窗口拉回钉住位置。
#[cfg(not(target_os = "windows"))]
fn cancel_system_drag(_win: &WebviewWindow) {}

/// 停留到点：窗口仍在贴边范围就钉住——窗口左上角移到小条贴边位置、尺寸不变，页面把贴边小条画在左上角。
/// 之后系统拖动挪走就拉回 `target`（窗口不跟鼠标、不被带出屏幕），直到真正松开鼠标才缩成小条（§7）。
fn try_dock_lock(app: &AppHandle) {
    let Some(win) = app.get_webview_window(FLOAT_LABEL) else { return };
    let handle = app.state::<QuotaFloatHandle>();
    if handle.mode.lock().unwrap().docked.is_some() || handle.drag_lock.lock().unwrap().is_some() {
        return;
    }
    let (Ok(pos), Ok(size), Ok(Some(mon))) = (win.outer_position(), win.outer_size(), win.current_monitor()) else {
        return;
    };
    let m = monitor_geom(&mon);
    let work = m.work_rect();
    let scale = m.scale;
    let threshold = (DOCK_THRESHOLD * scale).round() as i32;
    let rect = Rect { x: pos.x, y: pos.y, w: size.width as i32, h: size.height as i32 };
    let Some(edge) = dock_edge(rect, work, threshold) else {
        // 停留期间已经离开贴边范围（例如被移走）：撤销预备
        *handle.dock_arm.lock().unwrap() = None;
        return;
    };
    let rows = handle.rows.load(Ordering::SeqCst) as usize;
    let target = strip_position(edge, pos.y, strip_size(rows), work, scale);
    *handle.drag_lock.lock().unwrap() = Some(DockLock { edge, target });
    *handle.dock_arm.lock().unwrap() = None;
    // 钉住：先结束系统拖动（否则每次鼠标移动系统先挪走、我们主线程再拉回，中间偶有一帧闪在鼠标下），
    // 再把窗口左上角移到小条位置（窗口还是完整大小，页面按小条画在左上角）。
    cancel_system_drag(&win);
    set_position_if_changed(&win, target);
    let _ = app.emit_to(FLOAT_LABEL, EVENT_PREVIEW, DockPreview { edge });
}

/// 松手才真正进贴边态：窗口左上角已钉在小条位置，这里只缩尺寸（左上角不动）+ 通知页面换成小条布局（§7）。
fn finish_dock(app: &AppHandle, win: &WebviewWindow, edge: DockEdge) {
    let handle = app.state::<QuotaFloatHandle>();
    let rows = handle.rows.load(Ordering::SeqCst) as usize;
    let strip = strip_size(rows);
    let (Ok(pos), Ok(Some(mon))) = (win.outer_position(), win.current_monitor()) else { return };
    let m = monitor_geom(&mon);
    let target = strip_position(edge, pos.y, strip, m.work_rect(), m.scale);
    {
        let mut mode = handle.mode.lock().unwrap();
        mode.docked = Some(edge);
        mode.expanded = false;
        mode.strip_y = target.y;
    }
    let _ = win.set_size(tauri::LogicalSize::new(strip.0, strip.1));
    set_position_if_changed(win, target);
    {
        // 不抹待写 quota_float_pos（§5：保持普通浮窗的最后位置）
        let mut p = handle.pending.lock().unwrap();
        p.dock = Some(QuotaFloatDockState { edge, y: target.y });
        p.clear_dock = false;
    }
    schedule_save(app);
    emit_current_mode(app);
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
        // 只是停住、鼠标还按着不算松手：等真正松开再判定（§7；查不到按键的平台上静止即松手）。
        while pointer_left_down() == Some(true) {
            tokio::time::sleep(Duration::from_millis(RELEASE_POLL_MS)).await;
        }
        settle_drag(&app2);
    });
    *handle.drag_task.lock().unwrap() = Some(task);
}

/// 拖动停止 200 ms 后：贴住左右工作区边缘 → 贴边收缩；贴边态被拖离 → 普通浮窗（§7）。
fn settle_drag(app: &AppHandle) {
    let handle = app.state::<QuotaFloatHandle>();
    // 松手（或静止）：取走拖动中的贴边锁定并清掉预备。
    let lock = handle.drag_lock.lock().unwrap().take();
    *handle.dock_arm.lock().unwrap() = None;
    cancel_timer(&handle.dock_dwell_task);
    let Some(win) = app.get_webview_window(FLOAT_LABEL) else { return };
    if let Some(lock) = lock {
        // 拖动中已钉住：松手才真正把窗口缩成小条（拖动中改窗口尺寸系统会按原尺寸挡住，§7）。
        finish_dock(app, &win, lock.edge);
        return;
    }
    let (Ok(pos), Ok(size), Ok(Some(mon))) = (win.outer_position(), win.outer_size(), win.current_monitor()) else {
        return;
    };
    let m = monitor_geom(&mon);
    let work = m.work_rect();
    let scale = m.scale;
    let threshold = (DOCK_THRESHOLD * scale).round() as i32;
    let rect = Rect { x: pos.x, y: pos.y, w: size.width as i32, h: size.height as i32 };
    let edge = dock_edge(rect, work, threshold);
    let rows = handle.rows.load(Ordering::SeqCst) as usize;
    {
        let mut mode = handle.mode.lock().unwrap();
        // 退出贴边的两个分支里 `docked` 一定是 Some：记下原来的贴靠边，落位时近边对齐用。
        let edge_before = mode.docked.unwrap_or(DockEdge::Right);
        match (mode.docked, mode.expanded, edge) {
            // 展开态贴边（含自身展开定位）不动
            (Some(_), true, Some(_)) => {}
            // 展开态被拖离边缘 → 退出贴边，保持完整浮窗
            (Some(_), true, None) => {
                mode.docked = None;
                mode.expanded = false;
                drop(mode);
                let full = window_size(rows);
                let target = undock_position(edge_before, rect, physical_size(full, scale), work, threshold);
                let _ = win.set_size(tauri::LogicalSize::new(full.0, full.1));
                set_position_if_changed(&win, target);
                {
                    let mut p = handle.pending.lock().unwrap();
                    p.pos = Some(target);
                    p.dock = None;
                    p.clear_dock = true;
                }
                schedule_save(app);
                emit_current_mode(app);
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
                set_position_if_changed(&win, target);
                {
                    // 不抹待写 quota_float_pos（§5：保持普通浮窗的最后位置）
                    let mut p = handle.pending.lock().unwrap();
                    p.dock = Some(QuotaFloatDockState { edge, y: target.y });
                    p.clear_dock = false;
                }
                schedule_save(app);
                if changed {
                    emit_current_mode(app);
                } else if pointer_inside(&win) {
                    // 刚松开时鼠标正压在小条上（拖动中已钉住，松开只是解锁）：再发一次形态，
                    // 页面据此把悬停关掉，等鼠标离开一次再进入才展开（§7）。
                    emit_current_mode(app);
                }
            }
            // 折叠小条被拖离边缘 → 普通浮窗
            (Some(_), false, None) => {
                mode.docked = None;
                mode.expanded = false;
                drop(mode);
                let full = window_size(rows);
                let target = undock_position(edge_before, rect, physical_size(full, scale), work, threshold);
                let _ = win.set_size(tauri::LogicalSize::new(full.0, full.1));
                set_position_if_changed(&win, target);
                {
                    let mut p = handle.pending.lock().unwrap();
                    p.pos = Some(target);
                    p.dock = None;
                    p.clear_dock = true;
                }
                schedule_save(app);
                emit_current_mode(app);
            }
            // 普通态远离边缘：Moved 已记录位置并安排写盘
            _ => {}
        }
    }
}

/// 把待写的位置/贴边状态并入设置（写盘前调用）；`clear_dock` 表示退出贴边态（§7）。
fn apply_pending_settings(s: &mut Settings, pos: Option<WindowPos>, dock: Option<QuotaFloatDockState>, clear_dock: bool) {
    if let Some(p) = pos {
        s.quota_float_pos = Some(p);
    }
    if let Some(d) = dock {
        s.quota_float_dock = Some(d);
    } else if clear_dock {
        s.quota_float_dock = None;
    }
}

/// 把待写的位置/贴边状态落盘（防抖定时器与显式退出共用）。
/// `abort_save_timer=true` 时先取消挂起的定时器（由 `set_enabled` / 退出路径调用）。
/// Wayland 不写位置/贴边状态（§5）。
pub async fn flush_pending_position(app: &AppHandle, abort_save_timer: bool) {
    if is_wayland() {
        return;
    }
    let Some(handle) = app.try_state::<QuotaFloatHandle>() else { return };
    if abort_save_timer {
        cancel_timer(&handle.save_task);
    }
    let (pos, dock, clear_dock) = {
        let mut p = handle.pending.lock().unwrap();
        (p.pos.take(), p.dock.take(), std::mem::replace(&mut p.clear_dock, false))
    };
    if pos.is_none() && dock.is_none() && !clear_dock {
        return;
    }
    let state = app.state::<AppState>();
    let mut cfg = state.config.write().await;
    apply_pending_settings(&mut cfg.settings, pos, dock, clear_dock);
    if let Err(e) = crate::commands::persist(app, &cfg) {
        tracing::warn!("写盘浮窗位置失败：{e}");
    }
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
        // 位置在已被拔掉的第三块屏上 → 回主显示器（x 夹回右缘；y 本就在工作区内，不动）
        let p = clamp_to_work_area(WindowPos { x: 5000, y: 500 }, (222.0, 72.0), &monitors, 0);
        assert_eq!(p, WindowPos { x: 1920 - 222, y: 500 });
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

    #[test]
    fn apply_pending_undock_clears_dock_and_sets_pos() {
        let d = QuotaFloatDockState { edge: DockEdge::Left, y: 100 };
        let old = WindowPos { x: 10, y: 20 };
        let new_pos = WindowPos { x: 300, y: 400 };
        let mut s = Settings { quota_float_pos: Some(old), quota_float_dock: Some(d), ..Default::default() };
        apply_pending_settings(&mut s, Some(new_pos), None, true);
        assert_eq!(s.quota_float_pos, Some(new_pos));
        assert_eq!(s.quota_float_dock, None);
    }

    #[test]
    fn apply_pending_dock_keeps_pos_and_sets_dock() {
        let old_dock = QuotaFloatDockState { edge: DockEdge::Left, y: 1 };
        let new_dock = QuotaFloatDockState { edge: DockEdge::Right, y: 200 };
        let p = WindowPos { x: 50, y: 60 };
        let mut s = Settings { quota_float_dock: Some(old_dock), ..Default::default() };
        apply_pending_settings(&mut s, Some(p), Some(new_dock), false);
        assert_eq!(s.quota_float_pos, Some(p));
        assert_eq!(s.quota_float_dock, Some(new_dock));
    }

    #[test]
    fn apply_pending_noop_leaves_settings_unchanged() {
        let pos = WindowPos { x: 7, y: 8 };
        let dock = QuotaFloatDockState { edge: DockEdge::Right, y: 9 };
        let mut s = Settings { quota_float_pos: Some(pos), quota_float_dock: Some(dock), ..Default::default() };
        apply_pending_settings(&mut s, None, None, false);
        assert_eq!(s.quota_float_pos, Some(pos));
        assert_eq!(s.quota_float_dock, Some(dock));
    }

    #[test]
    fn wayland_session_detection() {
        assert!(wayland_session(Some("wayland"), None));
        assert!(wayland_session(Some("Wayland"), None));
        assert!(wayland_session(Some("x11"), Some("wayland-0")));
        assert!(!wayland_session(Some("x11"), None));
        assert!(!wayland_session(None, None));
        assert!(!wayland_session(None, Some("")));
    }

    #[test]
    fn dock_arm_step_tracks_zone_edges() {
        let mut a: Option<DockEdge> = None;
        // 不在范围 → 无事
        assert_eq!(dock_arm_step(&mut a, None), DockArmAction::Nothing);
        assert_eq!(a, None);
        // 进范围 → 开始停留计时
        assert_eq!(dock_arm_step(&mut a, Some(DockEdge::Right)), DockArmAction::Arm);
        assert_eq!(a, Some(DockEdge::Right));
        // 同一边还在范围里 → 不重新计时
        assert_eq!(dock_arm_step(&mut a, Some(DockEdge::Right)), DockArmAction::Nothing);
        // 换边（极窄工作区才可能）→ 重新计时
        assert_eq!(dock_arm_step(&mut a, Some(DockEdge::Left)), DockArmAction::Arm);
        assert_eq!(a, Some(DockEdge::Left));
        // 离开范围 → 取消停留计时
        assert_eq!(dock_arm_step(&mut a, None), DockArmAction::Cancel);
        assert_eq!(a, None);
        // 再离开一次 → 无事
        assert_eq!(dock_arm_step(&mut a, None), DockArmAction::Nothing);
    }

    #[test]
    fn pointer_button_query_platform_branch() {
        // Windows 能查真实左键状态（Some，拖动中「松手才定」靠它）；其它平台不支持查询 → None，
        // 退回「窗口静止 200 毫秒 = 松手」。
        #[cfg(target_os = "windows")]
        assert!(pointer_left_down().is_some());
        #[cfg(not(target_os = "windows"))]
        assert!(pointer_left_down().is_none());
    }

    #[test]
    fn undock_position_aligns_near_edge_and_stays_undocked() {
        let w = Rect { x: 0, y: 0, w: 1920, h: 1040 };
        let full = (222, 138);
        // 小条（4 根，宽 56）在距右缘 30 像素处松手：右缘与小条右缘对齐。
        // 旧做法是直接夹进屏幕（x = 1920 − 222），右缘贴到屏幕边，200 ms 后又被判成贴边吸回去。
        let strip = Rect { x: 1920 - 56 - 30, y: 300, w: 56, h: 52 };
        let p = undock_position(DockEdge::Right, strip, full, w, 8);
        assert_eq!(p, WindowPos { x: 1920 - 30 - 222, y: 300 });
        assert_eq!(dock_edge(Rect { x: p.x, y: p.y, w: 222, h: 138 }, w, 8), None);
        assert_eq!(dock_edge(Rect { x: 1920 - 222, y: 300, w: 222, h: 138 }, w, 8), Some(DockEdge::Right)); // 旧落位的问题所在
        // 贴左边：左缘与小条左缘对齐
        let strip_l = Rect { x: 12, y: 300, w: 56, h: 52 };
        assert_eq!(undock_position(DockEdge::Left, strip_l, full, w, 8), WindowPos { x: 12, y: 300 });
        // 靠近屏底：完整浮窗比小条高，纵向夹回工作区
        let low = Rect { x: 1920 - 56 - 30, y: 1020, w: 56, h: 52 };
        assert_eq!(undock_position(DockEdge::Right, low, full, w, 8).y, 1040 - 138);
        // 已经是完整浮窗（展开态被拖离）：位置不变
        let exp = Rect { x: 1500, y: 200, w: 222, h: 138 };
        assert_eq!(undock_position(DockEdge::Right, exp, full, w, 8), WindowPos { x: 1500, y: 200 });
    }

    #[test]
    fn rect_contains_includes_edges() {
        let r = Rect { x: 10, y: 20, w: 56, h: 52 };
        assert!(rect_contains(r, 10, 20)); // 左上角
        assert!(rect_contains(r, 65, 71)); // 右下角（压在边上算在内）
        assert!(rect_contains(r, 40, 40));
        assert!(!rect_contains(r, 9, 40));
        assert!(!rect_contains(r, 66, 40));
        assert!(!rect_contains(r, 40, 72));
    }
}
