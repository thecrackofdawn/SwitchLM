// TypeScript mirrors of the Rust structs (serde uses snake_case, no rename_all).
// Keep field names in sync with src-tauri/src/config/types.rs + commands.rs.

/** 5h 窗口保活的每日生效时段（当日分钟数）；两端含端点，start > end 表示跨午夜。 */
export interface KeeperSchedule {
  start_minute: number;
  end_minute: number;
}

export interface UsageCreds {
  access_key_id?: string | null;
}

export interface Provider {
  id: string;
  vendor?: string;
  display_name: string;
  openai_base_url?: string | null;
  anthropic_base_url?: string | null;
  usage_creds?: UsageCreds | null;
  /** 5h 配额窗口保活开关；null = 未触碰（后端按 vendor 解析默认，智谱=开）。 */
  quota_window_keeper?: boolean | null;
  /** 5h 窗口保活每日时段；null = 不限（全天）。 */
  keeper_schedule?: KeeperSchedule | null;
}

export type ModelSource = "discovered" | "manual";

export interface Model {
  id: string;
  provider_id: string;
  source?: ModelSource;
  upstream_model_id: string;
  cooldown_seconds?: number | null;
  retry_count: number; // required: Rust u32, always serialized (spec §5)
  retry_delay_secs: number;
  fallback_target_model_id?: string | null;
  fallback_strategies?: Strategy[];
  fallback_strategies_enabled?: boolean;
}

export interface Profile {
  id: string;
  name: string;
  aliases?: string[];
  backing_model_id: string;
  strategies?: Strategy[];
  strategies_enabled?: boolean;
}

// Mirrors src-tauri StrategyKind (internally tagged: {"type":"time", ...}).
export interface TimeStrategy {
  days_of_week: number[]; // 1=Mon..=7=Sun
  time_start: number; // minutes 0..=1439
  time_end: number; // minutes 0..=1439
  model_id: string;
}
export interface StrategyKind extends TimeStrategy {
  type: "time";
}
export interface Strategy {
  id: string;
  priority: number; // 1..=5
  enabled: boolean;
  kind: StrategyKind;
}

// Mirrors src-tauri RouteEffective.
export interface RouteEffective {
  profile_id: string;
  effective_model_id: string;
  via_strategy_id?: string | null;
  effective_fallback_model_id?: string | null;
  via_fallback_strategy_id?: string | null;
}

/// Per-model currently-effective failover target (time-aware). Mirrors src-tauri
/// `ModelEffectiveFallback` (one entry per configured Model, drives the 故障转移 page hint).
export interface ModelEffectiveFallback {
  model_id: string;
  effective_fallback_model_id: string | null;
  via_fallback_strategy_id: string | null;
}

export interface PlanInfo {
  /** 首次生效时间 (ISO 8601, e.g. "2026-07-30T00:00:00+08:00"). */
  start_time?: string | null;
  /** 当前到期时间 (ISO 8601). */
  end_time?: string | null;
  /** 是否已开启自动续费. */
  auto_renew?: boolean | null;
}

export interface UsageSnapshot {
  total?: number | null;
  remaining?: number | null;
  reset_at?: number | null;
  unit: string;
  raw_summary?: string | null;
  plan?: string | null;
  tiers?: UsageTier[];
  /** "plan" (tiered windows, default) | "consumption" (pay-as-you-go balance) */
  billing_model?: string;
  /** 套餐订阅元信息，作为套餐类型 tag 的 tooltip（火山 GetPersonalPlan）。 */
  plan_info?: PlanInfo | null;
  /** 5h 窗口是否未激活（仅智谱设置）；null = 不适用/未知。 */
  window_inactive?: boolean | null;
}

export interface UsageTier {
  window: string; // "five_hour" | "weekly_limit" | "monthly"
  used_pct?: number | null;
  reset_at?: number | null;
}

/** 用量查询失败的结构化错误(和 Rust commands::UsageErrorInfo 镜像)。
 *  kind: "auth" | "network" | "parse" | "not_configured" | "not_subscribed" | "unsupported" | "other" */
export interface UsageErrorInfo {
  kind: string;
  detail: string;
}

export interface UsageEntry {
  provider_id: string;
  snapshot?: UsageSnapshot | null;
  error?: UsageErrorInfo | null;
}

/** 每服务商用量统计(和 Rust statistics::WindowStats 镜像,snake_case)。 */
export interface StatWindow {
  requests: number;
  tokenized_requests: number;
  input_tokens: number;
  output_tokens: number;
  reset_at: number | null;
  is_active: boolean;
  /** 服务端从 tokenized/requests 派生:"Full" | "RequestsOnly" | "Unknown" */
  quality: "Full" | "RequestsOnly" | "Unknown";
  /** 部分覆盖时为百分比(0 < tokenized < requests),否则 null */
  coverage_pct: number | null;
}

/** 每服务商用量统计(和 Rust statistics::ProviderStats 镜像,snake_case)。 */
export interface ProviderStats {
  provider_id: string;
  vendor: string;
  provider_type: "plan" | "consumption";
  last_5h: StatWindow;
  last_1w: StatWindow;
  last_1m: StatWindow;
  total_requests: number;
  total_tokenized_requests: number;
  total_input_tokens: number;
  total_output_tokens: number;
  total_tokens: number;
}

export interface ModelHealth {
  cooling_down: boolean;
  recover_at?: number | null;
  tripped_at?: number | null;
}

export interface DiscoveredModel {
  id: string;
}

export interface ConnectionTest {
  ok: boolean;
  status: number;
  detail: string;
}

export interface ServerStatus {
  running: boolean;
  port?: number | null;
}

export interface EnvSnippet {
  anthropic_base_url: string;
  openai_base_url: string;
}

/** 套餐用量的展示口径（默认 used 已用）。镜像 Rust `config::PlanUsageDisplay`。 */
export type PlanUsageDisplay = 'used' | 'remaining';

export interface SettingsView {
  port: number;
  autostart: boolean;
  usage_refresh_interval_secs: number;
  log_level: string;
  request_recording: boolean;
  background_destroy: boolean;
  /** 套餐浮窗开关（默认关）。§8。 */
  quota_float_enabled: boolean;
  sync_claude_context: boolean;
  auto_mode_safeguards: 'off' | 'on';
  safeguards_judge: 'served' | 'builtin' | 'specified';
  /** SafeguardsJudge::Specified 的判定模型(Model 内部 id);null = 未选。 */
  safeguards_judge_model_id: string | null;
  /**
   * 模型判定(served / specified)是否开放(Rust `SAFEGUARDS_MODEL_JUDGE_ENABLED`)。
   * false 时只允许 builtin,设置页不显示另两个选项。
   */
  safeguards_model_judge_enabled: boolean;
  /** 套餐用量展示口径：用量页/概览/浮窗/托盘统一跟随（贴边竖条除外）。 */
  plan_usage_display: PlanUsageDisplay;
}

// Mirrors src-tauri `LastRound` (agent_sync.rs).
export interface AgentSyncLastRound {
  at: string;
  action: "written" | "no_change" | "skipped" | string;
  detail: string;
}

// Mirrors src-tauri `AgentSyncStatus` (commands.rs).
export interface AgentSyncStatus {
  enabled: boolean;
  claude_path: string;
  opencode_path: string;
  claude_last_round: AgentSyncLastRound | null;
  opencode_last_round: AgentSyncLastRound | null;
}

// Mirrors src-tauri `SafeguardsRulesStatus` (commands.rs).
export interface SafeguardsRulesStatus {
  /** 启用中的内置规则数（0–3，三条内置规则可各自关闭）/ 放行例外数 */
  rules: number;
  allow_rules: number;
  /** 用户规则文件（custom_safeguards_rules.json）是否存在；只改词表、只关内置规则的文件也算 */
  custom_file: boolean;
  /** 最近一次加载 / 重载用户规则文件的错误；null = 无。有错误时当前仍按上一份合法规则判定 */
  last_error: string | null;
}

// Mirrors src-tauri `SecretStatusView`.
export interface SecretStatusView {
  mode: "keyring" | "file" | "pending";
  consent_required: boolean;
}

// Mirror src-tauri/src/config/types.rs — keep in sync.
export const MIN_USAGE_REFRESH_SECS = 30;
export const DEFAULT_USAGE_REFRESH_SECS = 60;
export const MAX_USAGE_REFRESH_SECS = 3600;

// Mirror src-tauri/src/config/types.rs — keep in sync.
export const LOG_LEVEL_OPTIONS = ["trace", "debug", "info", "warn", "error"] as const;
export const DEFAULT_LOG_LEVEL = "info";

// Mirror src-tauri/src/config/types.rs ContextCheckStatus - serde uses
// #[serde(rename_all = "lowercase")], so the literals are lowercase.
export type ContextCheckStatus = "ok" | "smaller" | "unknown";

// Result of comparing a primary model's effective context size against its
// fallback's. serde uses snake_case (no rename_all), so fields stay snake_case.
export interface ContextCheckResult {
  status: ContextCheckStatus;
  primary_size?: number | null;
  fallback_size?: number | null;
}

// Mirrors src-tauri `CatalogSizes` (commands.rs): catalog sizes for a
// (provider, upstream_model) pair - effective (custom override or bundled
// default, what the form pre-fills) vs default (bundled value, bypassing
// overrides - the reset button target). null = not in the catalog.
export interface CatalogSizes {
  context_effective: number | null;
  context_default: number | null;
  output_effective: number | null;
  output_default: number | null;
}

/** `qianwen-login-status` event payload emitted by the backend during/after the in-app login flow. */
export interface QianwenLoginStatus {
  provider_id: string;
  status: "captured" | "closed-empty" | "error";
  message?: string;
}

/** 浮窗形态载荷：`quota_float_resize` 的返回值与 `quota-float-mode` 事件同型。§7。 */
export interface QuotaFloatMode {
  docked: boolean;
  expanded: boolean;
  /** 贴边态贴靠的边；非贴边时为 null（§7）。 */
  edge?: "left" | "right" | null;
  /** 形态变化那一刻鼠标是否在浮窗矩形内：变成小条时压在上面不算悬停（§7）。 */
  pointer_inside: boolean;
}

/** `quota-float-dock-preview` 载荷：拖动中已钉住，页面把贴边小条画在窗口左上角、其余透明。§7。 */
export interface DockPreview {
  edge: "left" | "right";
}
