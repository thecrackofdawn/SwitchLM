<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import * as api from "../lib/commands";
import type { DockPreview, PlanUsageDisplay, Provider, QuotaFloatMode, SettingsView, UsageEntry } from "../lib/types";
import { DEFAULT_USAGE_REFRESH_SECS, MAX_USAGE_REFRESH_SECS, MIN_USAGE_REFRESH_SECS } from "../lib/types";
import { floatRows, stripBars } from "./rows";

const data = ref<{ usage: UsageEntry[]; providers: Provider[]; order: string[] }>({
  usage: [],
  providers: [],
  order: [],
});
/** 套餐用量展示口径（默认已用）。每轮轮询随 settings 刷新：设置页改动最多一个周期后生效。 */
const display = ref<PlanUsageDisplay>("used");
const rowsData = computed(() => floatRows(data.value.usage, data.value.providers, data.value.order, display.value));
const bars = computed(() => {
  const b = stripBars(data.value.usage, data.value.providers, data.value.order, display.value);
  // 没有任何可显示的套餐时画 1 根灰色空框（§7）
  return b.length > 0 ? b : [{ key: "__empty__", fill: null, vendor: null, tooltip: "" }];
});
/** 面板标题随口径切换：已用 → 「套餐用量」；剩余 → 「套餐余量」。 */
const panelTitle = computed(() => (display.value === "used" ? "套餐用量" : "套餐余量"));
const mode = ref<QuotaFloatMode>({ docked: false, expanded: false, edge: null, pointer_inside: false });
/** 首次 resize 返回前不渲染（窗口此时不可见，避免贴边启动时闪一下完整布局）。 */
const ready = ref(false);
const stripMode = computed(() => mode.value.docked && !mode.value.expanded);
/** 拖动中已钉住（§7）：窗口还是完整大小、左上角钉在小条位置，先把贴边小条画在左上角。 */
const previewEdge = ref<"left" | "right" | null>(null);
const isPreview = computed(() => previewEdge.value !== null && !stripMode.value);
const showStrip = computed(() => stripMode.value || isPreview.value);
const rootClass = computed(() => (isPreview.value ? "is-preview" : stripMode.value ? "is-strip" : "is-full"));

let pollTimer: number | null = null;
let unlistenMode: UnlistenFn | null = null;
let unlistenPreview: UnlistenFn | null = null;
let unlistenDisplay: UnlistenFn | null = null;
let enterTimer: number | null = null;
let leaveTimer: number | null = null;
let modeSeq = 0;
/** 悬停展开是否有效：小条刚在鼠标底下出现时先关掉，等鼠标离开一次再打开（§7）。 */
let hoverArmed = true;
let intervalSecs = DEFAULT_USAGE_REFRESH_SECS;

/** `fromModeEvent`：形态事件才是定论；每轮刷新的 resize 返回值只在首帧定悬停武装
 *  （之后可能刚好撞上鼠标正在悬停，会把悬停误关）。 */
function applyMode(m: QuotaFloatMode, fromModeEvent: boolean) {
  mode.value = { docked: !!m.docked, expanded: !!m.expanded, edge: m.edge ?? null, pointer_inside: !!m.pointer_inside };
  if (!fromModeEvent && ready.value) return;
  // 贴边成小条那一刻鼠标正压在窗口上（拖到边缘松手后没挪开很常见）：系统会补发一次
  // mouseenter，不算悬停——否则会先收边、随即又弹回完整浮窗。等鼠标离开一次后再进入才展开（§7）。
  hoverArmed = !(stripMode.value && m.pointer_inside);
  if (!hoverArmed && enterTimer != null) {
    clearTimeout(enterTimer);
    enterTimer = null;
  }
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
    // 口径跟随设置（改动最多一个轮询周期生效）；间隔仍在挂载时定死（现状行为）。
    const s: SettingsView = await api.getSettings();
    display.value = s.plan_usage_display ?? "used";
  } catch {
    // 保住上一轮口径
  }
  try {
    // 首帧契约（§3）：拖完数据就报行数，后端据此定尺寸并显示窗口；返回值带当前形态（§7）。
    const seq = modeSeq;
    const m = await api.resizeQuotaFloat(Math.max(1, rowsData.value.length));
    if (modeSeq === seq) applyMode(m, false);
    ready.value = true;
  } catch {
    // 窗口已关闭等：忽略
  }
}

/** 悬停展开（§7）：进小条停 200 ms 才展开；离开完整窗 300 ms 才收回。 */
function onEnter() {
  // 先取消待收回定时器：300 ms 内移回不收回（§10）
  if (leaveTimer != null) {
    clearTimeout(leaveTimer);
    leaveTimer = null;
  }
  // 小条刚在鼠标底下出现、还没离开过：这次进入不算悬停（§7）
  if (!hoverArmed) return;
  if (!(mode.value.docked && !mode.value.expanded)) return;
  if (enterTimer != null) clearTimeout(enterTimer);
  enterTimer = window.setTimeout(() => {
    enterTimer = null;
    if (hoverArmed && mode.value.docked && !mode.value.expanded) {
      api.hoverQuotaFloat(true).catch(() => {});
    }
  }, 200);
}
function onLeave() {
  if (enterTimer != null) {
    clearTimeout(enterTimer);
    enterTimer = null;
  }
  hoverArmed = true;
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
  listen<DockPreview>("quota-float-dock-preview", (e) => {
    // 已贴边的形态为准（松手后以形态事件为准）
    if (!mode.value.docked) previewEdge.value = e.payload.edge;
  })
    .then((un) => {
      unlistenPreview = un;
    })
    .catch(() => {});
  listen<QuotaFloatMode>("quota-float-mode", (e) => {
    modeSeq += 1;
    previewEdge.value = null;
    applyMode(e.payload, true);
  })
    .then((un) => {
      unlistenMode = un;
    })
    .catch(() => {});
  // 口径设置变更即时跟随（set_plan_usage_display 落盘后广播）；轮询拉 settings 是兜底。
  listen<PlanUsageDisplay>("plan-usage-display-changed", (e) => {
    display.value = e.payload ?? "used";
  })
    .then((un) => {
      unlistenDisplay = un;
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
  unlistenPreview?.();
  unlistenDisplay?.();
});
</script>

<template>
  <div v-if="ready" class="root" :class="rootClass" @mouseenter="onEnter" @mouseleave="onLeave">
    <!-- 贴边竖线（§7）：deep = 整棵子树可拖，拖动沿边移动。
         拖动中钉住时窗口还是完整大小，小条画在左上角（= 钉住的贴边位置），其余透明 -->
    <div v-if="showStrip" class="strip" :class="{ 'is-preview': isPreview }" data-tauri-drag-region="deep">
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
        <span data-tauri-drag-region>{{ panelTitle }}</span>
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
