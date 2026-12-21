<script setup lang="ts">
import { computed, onMounted, onUnmounted, reactive, ref, watch } from "vue";
import {
  NButton,
  NCard,
  NCheckbox,
  NEmpty,
  NForm,
  NFormItem,
  NInput,
  NModal,
  NSelect,
  NSpace,
  NSwitch,
  NTag,
  NTimePicker,
  useDialog,
  useMessage,
} from "naive-ui";
import { useConfigStore } from "../stores/config";
import type { KeeperSchedule, QianwenLoginStatus, Provider, UsageCreds } from "../lib/types";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ellipsisLabel, vendorLabel, vendorOptions, OTHER_VENDOR } from "../lib/selectLabel";
import { genId } from "../lib/id";
import * as api from "../lib/commands";
import draggable from "vuedraggable";
import { useOrdered } from "../lib/useOrdered";

const msg = useMessage();
const dialog = useDialog();
const config = useConfigStore();

const { ordered, commit } = useOrdered("switchlm:order:providers", () => config.providers, (p) => p.id);

// 厂商官方用量页链接（catalog 的 `individual_usage_url`，经 get_provider_usage_url 读取）——
// 与套餐用量页同一来源：卡片名称有链接时可点击跳转。按 vendor 缓存（同厂商多账号共用一次
// 查询；编辑改 vendor 后自然取新条目）；null = 该厂商无链接。非关键功能，查询失败静默。
const usageUrls = reactive<Record<string, string | null>>({});
watch(
  () => [...new Set(config.providers.map((p) => p.vendor ?? p.id))],
  async (vendors) => {
    for (const v of vendors) {
      if (v in usageUrls) continue;
      usageUrls[v] = null; // 先占位，避免列表变化期间对同一 vendor 重复查询
      const p = config.providers.find((x) => (x.vendor ?? x.id) === v);
      if (!p) continue;
      try {
        usageUrls[v] = (await api.getProviderUsageUrl(p.id)) ?? null;
      } catch (e) {
        console.warn(`Failed to load usage URL for ${v}:`, e);
      }
    }
  },
  { immediate: true },
);
function openUsageUrl(p: Provider) {
  const url = usageUrls[p.vendor ?? p.id];
  if (!url) return;
  openUrl(url).catch((e) => msg.error(`无法打开链接：${String(e)}`));
}

interface FormState {
  id: string;            // opaque PK (existing on edit; genId on new; conflict.id on overwrite)
  vendor: string;        // routing kind
  displayName: string;   // account name (list title)
  openai_base_url: string;
  anthropic_base_url: string;
  apiKey: string; // inference key; empty on edit = keep existing（点眼睛按需从 keyring 回显）
  access_key_id: string;
  usageSk: string; // Volcengine usage SK; empty on edit = keep existing（keyring 存储，眼睛回显同 apiKey）
  quotaKeeper: boolean; // 5h 窗口保活（后端 quota_window_keeper；null → vendor 默认，智谱=开）
  keeperScheduleEnabled: boolean; // 「限制时段」勾选
  keeperStartMin: number;          // 当日分钟数（0:00=0）
  keeperEndMin: number;
}
const blank = (): FormState => ({
  id: "",
  vendor: "",
  displayName: "",
  openai_base_url: "",
  anthropic_base_url: "",
  apiKey: "",
  access_key_id: "",
  usageSk: "",
  quotaKeeper: false,
  keeperScheduleEnabled: false,
  keeperStartMin: 540,  // 09:00 —— 勾选时的 UI 参考初值（spec §5）
  keeperEndMin: 1380,   // 23:00
});
const form = reactive<FormState>(blank());
const showModal = ref(false);
const editing = ref(false);
// 眼睛可见性（自定义 suffix 切换，不用 naive 内置 eye：编辑态空字段时需要先从 keyring 拉回密钥）
const apiKeyVisible = ref(false);
const usageSkVisible = ref(false);

// 编辑态 + 字段为空 → 点眼睛时按需从 keyring 读回已存密钥填充；再次点击仅切换遮蔽（不清空，
// 用户可能已修改；保存时 setKey 重写同值幂等，留空=保留语义不受影响）。
async function toggleApiKeyVisible() {
  apiKeyVisible.value = !apiKeyVisible.value;
  if (apiKeyVisible.value && editing.value && !form.apiKey) {
    try {
      const k = await api.revealProviderKey(form.id);
      if (k) form.apiKey = k;
      else apiKeyVisible.value = false; // 本就无已存密钥：空字段停在明文态无意义
    } catch (e) {
      msg.error(`读取已存密钥失败：${String(e)}`);
      apiKeyVisible.value = false; // 空字段显示明文无意义，回退遮蔽态
    }
  }
}
async function toggleUsageSkVisible() {
  usageSkVisible.value = !usageSkVisible.value;
  if (usageSkVisible.value && editing.value && !form.usageSk) {
    try {
      const k = await api.revealProviderUsageSk(form.id);
      if (k) form.usageSk = k;
      else usageSkVisible.value = false;
    } catch (e) {
      msg.error(`读取已存 SK 失败：${String(e)}`);
      usageSkVisible.value = false;
    }
  }
}

// 火山用量查询走控制面 OpenAPI（AK/SK 签名），需要 usage_creds；智谱等用推理 api_key 即可，
// 不展示这两项以免误填。
const needsUsageCreds = computed(() => form.vendor.startsWith("volcengine"));
// 千问（qianwen-token）用量查询走控制台 Cookie（HttpOnly），需在应用内弹窗登录后由后端抓取。
const needsQianwenLogin = computed(() => form.vendor === "qianwen-token");

// 5h 窗口保活是否随 vendor 默认开启（与后端 Provider::keeper_enabled 的 vendor 默认对齐）。
function defaultKeeper(vendor: string): boolean {
  return vendor === "zhipu";
}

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

// Default protocol endpoints per known vendor (filled when the vendor is selected).
const vendorDefaults: Record<string, { openai_base_url: string; anthropic_base_url: string }> = {
  zhipu: {
    openai_base_url: "https://open.bigmodel.cn/api/coding/paas/v4",
    anthropic_base_url: "https://open.bigmodel.cn/api/anthropic",
  },
  deepseek: {
    openai_base_url: "https://api.deepseek.com",
    anthropic_base_url: "https://api.deepseek.com/anthropic",
  },
  "volcengine-agent": {
    openai_base_url: "https://ark.cn-beijing.volces.com/api/plan/v3",
    anthropic_base_url: "https://ark.cn-beijing.volces.com/api/plan",
  },
  "volcengine-coding": {
    openai_base_url: "https://ark.cn-beijing.volces.com/api/coding/v3",
    anthropic_base_url: "https://ark.cn-beijing.volces.com/api/coding",
  },
  "qianwen-token": {
    openai_base_url: "https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1",
    anthropic_base_url: "https://token-plan.cn-beijing.maas.aliyuncs.com/apps/anthropic",
  },
  opencodego: {
    openai_base_url: "https://opencode.ai/inference/go/openai/v1",
    anthropic_base_url: "https://opencode.ai/inference/go/anthropic",
  },
};

// Default account name for a vendor: the vendor label, auto-suffixed " 2", " 3"…
// when an existing same-vendor provider already has that name.
function defaultDisplayName(vendor: string): string {
  const label = vendorOptions.find((o) => o.value === vendor)?.label ?? vendor;
  const taken = new Set(
    config.providers.filter((p) => p.vendor === vendor).map((p) => p.display_name),
  );
  if (!taken.has(label)) return label;
  for (let n = 2; ; n++) {
    const cand = `${label} ${n}`;
    if (!taken.has(cand)) return cand;
  }
}

function onVendorChange(vendor: string | number) {
  form.vendor = String(vendor);
  if (form.vendor === OTHER_VENDOR) {
    // 自定义服务商：不预填任何默认值（base_url / 账号名均留空，由用户填写）
    form.openai_base_url = "";
    form.anthropic_base_url = "";
    if (!editing.value) form.displayName = "";
    if (!editing.value) form.quotaKeeper = false; // 自定义 vendor 无保活概念
    if (!editing.value) form.keeperScheduleEnabled = false; // 时段复位为不限
    return;
  }
  const d = vendorDefaults[form.vendor];
  if (d) {
    form.openai_base_url = d.openai_base_url;
    form.anthropic_base_url = d.anthropic_base_url;
  }
  if (!editing.value) {
    form.displayName = defaultDisplayName(form.vendor);
    form.quotaKeeper = defaultKeeper(form.vendor);
    form.keeperScheduleEnabled = false; // 新建切 vendor：时段复位为不限（spec §5）
  }
}

function openNew() {
  Object.assign(form, blank());
  editing.value = false;
  apiKeyVisible.value = false;
  usageSkVisible.value = false;
  showModal.value = true;
}
function openEdit(p: Provider) {
  form.id = p.id;
  form.vendor = p.vendor ?? "";
  form.displayName = p.display_name;
  form.openai_base_url = p.openai_base_url ?? "";
  form.anthropic_base_url = p.anthropic_base_url ?? "";
  form.apiKey = ""; // 不自动回显密钥；编辑态点眼睛按需从 keyring 读回（reveal_provider_key）
  form.access_key_id = p.usage_creds?.access_key_id ?? "";
  form.usageSk = ""; // 不自动回显 SK（keyring 存储，同 api_key；眼睛按需读回）
  form.quotaKeeper = p.quota_window_keeper ?? defaultKeeper(p.vendor ?? "");
  form.keeperScheduleEnabled = p.keeper_schedule != null;
  form.keeperStartMin = p.keeper_schedule?.start_minute ?? 540;
  form.keeperEndMin = p.keeper_schedule?.end_minute ?? 1380;
  editing.value = true;
  apiKeyVisible.value = false;
  usageSkVisible.value = false;
  showModal.value = true;
}

async function save() {
  if (!form.vendor.trim()) {
    msg.warning("请选择服务商");
    return;
  }
  if (!form.displayName.trim()) {
    msg.warning("请填写账号名称");
    return;
  }
  if (!form.openai_base_url.trim() && !form.anthropic_base_url.trim()) {
    msg.warning("至少填一个 base_url（OpenAI 或 Anthropic）");
    return;
  }
  const usage_creds: UsageCreds | null =
    needsUsageCreds.value && form.access_key_id
      ? { access_key_id: form.access_key_id }
      : null;
  // 勾选「限制时段」→ 提交 {start_minute, end_minute}；未勾 → null（显式 null，而非 undefined）。
  const keeper_schedule: KeeperSchedule | null = form.keeperScheduleEnabled
    ? { start_minute: form.keeperStartMin, end_minute: form.keeperEndMin }
    : null;
  const provider: Provider = {
    id: editing.value ? form.id : genId("prov", config.providers.map((p) => p.id)),
    vendor: form.vendor.trim(),
    display_name: form.displayName.trim(),
    openai_base_url: form.openai_base_url.trim() || null,
    anthropic_base_url: form.anthropic_base_url.trim() || null,
    usage_creds,
    quota_window_keeper: form.quotaKeeper,
    keeper_schedule,
  };
  try {
    // Same-account check - NEW providers only (edit keeps a fixed id).
    if (!editing.value) {
      const conflict = await api.checkProviderConflict(
        form.vendor.trim(),
        usage_creds?.access_key_id ?? null,
        form.apiKey || null,
      );
      if (conflict) {
        const overwrite = await new Promise<boolean>((resolve) =>
          dialog.warning({
            title: "检测到同一账号",
            content: `与现有「${conflict.display_name}」疑似同一账号（同密钥），继续将覆盖该服务商配置。`,
            positiveText: "覆盖",
            negativeText: "取消",
            onPositiveClick: () => resolve(true),
            onNegativeClick: () => resolve(false),
            onMaskClick: () => resolve(false),
            // ESC and the X close button dismiss the dialog without firing onMaskClick,
            // so settle the Promise (cancel) explicitly - otherwise save() hangs at the await.
            onEsc: () => resolve(false),
            onClose: () => resolve(false),
          }),
        );
        if (!overwrite) return;
        provider.id = conflict.id; // overwrite in place (keeps FK + keyring valid)
      }
    }
    await config.saveProvider(provider); // backend enforces (vendor, display_name) uniqueness
    if (form.apiKey) await config.setKey(provider.id, form.apiKey); // after id finalized
    if (form.usageSk) await config.setUsageSk(provider.id, form.usageSk); // after id finalized
    msg.success(editing.value ? "已保存" : "已新增服务商配置");
    showModal.value = false;
  } catch (e) {
    msg.error(`保存失败：${String(e)}`); // shows the uniqueness error from the backend
  }
}

async function testConn(p: Provider) {
  try {
    const r = await config.testConnection(p.id);

    if (r.ok) {
      msg.success(`${p.display_name} 连接正常`);
      return;
    }

    // If we get a 404, the provider might not support /models endpoint
    // Offer to test with a simple prompt instead
    if (r.status === 404) {
      dialog.warning({
        title: "连接测试失败 - 尝试备用方案",
        content: `「${p.display_name}」的 /models 接口返回 404，可能不支持模型列表查询。

是否发送一个简单的测试请求来验证连接？

⚠️ 此测试将消耗少量请求额度`,
        positiveText: "继续测试",
        negativeText: "取消",
        onPositiveClick: async () => {
          try {
            const promptR = await config.testConnectionWithPrompt(p.id);
            promptR.ok
              ? msg.success(`${p.display_name} 连接正常（通过请求测试）`)
              : msg.warning(`${p.display_name} 连接失败（HTTP ${promptR.status}）：${promptR.detail}`);
          } catch (e) {
            msg.error(`${p.display_name} 连接出错：${String(e)}`);
          }
        },
      });
    } else {
      msg.warning(`${p.display_name} 连接失败（HTTP ${r.status}）：${r.detail}`);
    }
  } catch (e) {
    msg.error(`${p.display_name} 连接出错：${String(e)}`);
  }
}

function remove(p: Provider) {
  dialog.warning({
    title: "删除服务商配置",
    content: `确认删除「${p.display_name}」？其下模型将变为悬空配置。`,
    positiveText: "删除",
    negativeText: "取消",
    onPositiveClick: async () => {
      try {
        await config.removeProvider(p.id);
        msg.success("已删除");
      } catch (e) {
        msg.error(`删除失败：${String(e)}`);
      }
    },
  });
}

async function openQianwenLogin() {
  try {
    await api.openQianwenLogin(form.id);
  } catch (e) {
    msg.error(`打开登录窗口失败：${String(e)}`);
  }
}
async function finishQianwenLogin() {
  try {
    await api.finishQianwenLogin(form.id);
  } catch (e) {
    msg.error(`完成登录失败：${String(e)}`);
  }
}

// 火山 AK/SK 申请指引（在系统浏览器打开）。
function openVolcDocs() {
  openUrl("https://docs.volcengine.com/docs/6257/64983?redirect=1&lang=zh").catch(() => {});
}

let unlistenStatus: UnlistenFn | undefined;
onMounted(async () => {
  await config.loadAll();
  unlistenStatus = await listen<QianwenLoginStatus>("qianwen-login-status", (e) => {
    const s = e.payload;
    void config.refreshKeys(); // re-fetch cookieSet (+ key/usage maps)
    const name = config.providers.find((p) => p.id === s.provider_id)?.display_name ?? s.provider_id;
    if (s.status === "captured") {
      msg.success(`「${name}」登录成功，Cookie 已获取`);
    } else if (s.status === "error") {
      msg.error(`获取 Cookie 失败：${s.message ?? "未知错误"}`);
    }
    // "closed-empty": user closed without logging in -> silent
  });
});
onUnmounted(() => unlistenStatus?.());
</script>

<template>
  <NSpace vertical :size="16">
    <NSpace justify="space-between" align="center">
      <span class="muted">配置国内 LLM 服务商的接入地址与推理密钥；新增服务商后，可在「模型配置」中配置其提供的模型</span>
      <NButton type="primary" @click="openNew">+ 新增服务商配置</NButton>
    </NSpace>

    <draggable
      v-model="ordered"
      item-key="id"
      class="drag-list"
      handle=".drag-handle"
      :animation="150"
      @end="commit"
    >
      <template #item="{ element: p }">
        <NCard size="small">
          <NSpace align="center" justify="space-between">
            <NSpace align="center" :size="8">
              <span class="drag-handle" title="拖动排序">⠿</span>
              <div class="provider-head">
                <span
                  v-if="usageUrls[p.vendor ?? p.id]"
                  class="name clickable"
                  title="点击跳转到官方用量页面"
                  @click="openUsageUrl(p)"
                >{{ p.display_name }}</span>
                <span v-else class="name">{{ p.display_name }}</span>
                <NSpace :size="6" align="center">
                  <NTag size="small" type="info">{{ vendorLabel(p.vendor ?? p.id) }}</NTag>
                  <NTag v-if="p.openai_base_url" size="small" type="info">OpenAI接口</NTag>
                  <NTag v-if="p.anthropic_base_url" size="small" type="info">Anthropic接口</NTag>
                  <NTag v-if="config.keySet[p.id]" size="small" type="success">密钥</NTag>
                  <NTag v-else size="small" type="warning">未设密钥</NTag>
                  <NTag
                    v-if="(p.vendor ?? p.id).startsWith('volcengine')"
                    size="small"
                    :type="config.usageSkSet[p.id] ? 'success' : 'warning'"
                  >
                    {{ config.usageSkSet[p.id] ? "用量SK" : "未设用量SK" }}
                  </NTag>
                  <NTag
                    v-if="(p.vendor ?? p.id) === 'qianwen-token'"
                    size="small"
                    :type="config.cookieSet[p.id] ? 'success' : 'warning'"
                  >
                    {{ config.cookieSet[p.id] ? "已登录" : "未登录" }}
                  </NTag>
                </NSpace>
              </div>
            </NSpace>
            <NSpace>
              <NButton size="small" @click="testConn(p)">连接测试</NButton>
              <NButton size="small" @click="openEdit(p)">编辑</NButton>
              <NButton size="small" type="error" ghost @click="remove(p)">删除</NButton>
            </NSpace>
          </NSpace>
        </NCard>
      </template>
    </draggable>

    <NEmpty v-if="!ordered.length" description="还没有服务商配置" />

    <NModal
      v-model:show="showModal"
      preset="card"
      :mask-closable="false"
      :title="editing ? '编辑服务商配置' : '新增服务商配置'"
      style="max-width: 480px"
    >
      <NForm label-placement="top">
        <NFormItem label="模型服务商（驱动用量/发现路由；智谱/火山可查用量）">
          <NSelect
            :value="form.vendor"
            :options="vendorOptions"
            :render-label="ellipsisLabel"
            :disabled="editing"
            filterable
            placeholder="选择服务商"
            @update:value="onVendorChange"
          />
        </NFormItem>
        <NFormItem label="账号名称（用于区分同服务商的多个账号）">
          <NInput v-model:value="form.displayName" placeholder="如：工作号 / 个人号" />
        </NFormItem>
        <NFormItem label="OpenAI base_url（与 Anthropic 二选一）">
          <NInput v-model:value="form.openai_base_url" placeholder="https://api.example.com/v1" />
        </NFormItem>
        <NFormItem label="Anthropic base_url">
          <NInput v-model:value="form.anthropic_base_url" placeholder="https://…/anthropic" />
        </NFormItem>
        <NFormItem label="推理 api_key">
          <NInput
            v-model:value="form.apiKey"
            :type="apiKeyVisible ? 'text' : 'password'"
            :placeholder="editing ? '留空保留现有密钥；点眼睛查看已存密钥' : 'sk-...'"
          >
            <template #suffix>
              <span
                class="eye"
                role="button"
                :title="apiKeyVisible ? '隐藏' : '显示'"
                @click="toggleApiKeyVisible"
              >
                <svg
                  v-if="apiKeyVisible"
                  viewBox="0 0 24 24"
                  width="15"
                  height="15"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="2"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                >
                  <path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z" />
                  <circle cx="12" cy="12" r="3" />
                </svg>
                <svg
                  v-else
                  viewBox="0 0 24 24"
                  width="15"
                  height="15"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="2"
                  stroke-linecap="round"
                  stroke-linejoin="round"
                >
                  <path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19m-6.72-1.07a3 3 0 1 1-4.24-4.24" />
                  <line x1="1" y1="1" x2="23" y2="23" />
                </svg>
              </span>
            </template>
          </NInput>
        </NFormItem>
        <template v-if="editing && needsQianwenLogin">
          <NFormItem label="用量查询（千问 · Cookie 登录）">
            <NSpace vertical :size="8" style="width: 100%">
              <NSpace :size="8" align="center">
                <NButton size="small" type="primary" @click="openQianwenLogin">登录千问控制台</NButton>
                <NButton size="small" @click="finishQianwenLogin">完成登录</NButton>
                <NTag size="small" :type="config.cookieSet[form.id] ? 'success' : 'warning'">
                  {{ config.cookieSet[form.id] ? "已登录" : "未登录" }}
                </NTag>
              </NSpace>
              <span class="muted">点击「登录千问控制台」在弹窗中完成千问登录，登录成功后自动获取用量查询所需的 Cookie；自动检测失败时点「完成登录」。</span>
            </NSpace>
          </NFormItem>
        </template>
        <template v-if="needsUsageCreds">
          <NFormItem label="usage_creds · access_key_id（火山用量查询用）">
            <NInput v-model:value="form.access_key_id" placeholder="火山 AK" />
          </NFormItem>
          <NFormItem label="usage_creds · secret_access_key（火山用量查询用）">
            <NInput
              v-model:value="form.usageSk"
              :type="usageSkVisible ? 'text' : 'password'"
              :placeholder="editing ? '留空保留现有密钥；点眼睛查看已存密钥' : '火山 SK'"
            >
              <template #suffix>
                <span
                  class="eye"
                  role="button"
                  :title="usageSkVisible ? '隐藏' : '显示'"
                  @click="toggleUsageSkVisible"
                >
                  <svg
                    v-if="usageSkVisible"
                    viewBox="0 0 24 24"
                    width="15"
                    height="15"
                    fill="none"
                    stroke="currentColor"
                    stroke-width="2"
                    stroke-linecap="round"
                    stroke-linejoin="round"
                  >
                    <path d="M1 12s4-8 11-8 11 8 11 8-4 8-11 8-11-8-11-8z" />
                    <circle cx="12" cy="12" r="3" />
                  </svg>
                  <svg
                    v-else
                    viewBox="0 0 24 24"
                    width="15"
                    height="15"
                    fill="none"
                    stroke="currentColor"
                    stroke-width="2"
                    stroke-linecap="round"
                    stroke-linejoin="round"
                  >
                    <path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19m-6.72-1.07a3 3 0 1 1-4.24-4.24" />
                    <line x1="1" y1="1" x2="23" y2="23" />
                  </svg>
                </span>
              </template>
            </NInput>
          </NFormItem>
          <span class="muted docs-hint">AK/SK 仅用于查询火山套餐用量，在火山引擎控制台创建访问密钥获取。<a class="link" @click="openVolcDocs">申请指引 ↗</a></span>
        </template>
        <NFormItem v-if="form.vendor === 'zhipu'" label="5h 窗口保活">
          <NSpace vertical :size="8" style="width: 100%">
            <NSwitch v-model:value="form.quotaKeeper" />
            <span class="muted">检测到 5h 窗口未激活（上一个有效窗口已结束）时，自动发送一条最小请求开启新窗口，保证始终有活跃窗口；每账号至多 5 分钟一条，仅消耗极少量额度。</span>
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
          </NSpace>
        </NFormItem>
      </NForm>
      <template #footer>
        <NSpace justify="end">
          <NButton @click="showModal = false">取消</NButton>
          <NButton type="primary" @click="save">保存</NButton>
        </NSpace>
      </template>
    </NModal>
  </NSpace>
</template>

<style scoped>
.name {
  font-weight: 600;
}
.name.clickable {
  cursor: pointer;
  text-decoration: none;
  transition: all 0.2s;
}
.name.clickable:hover {
  text-decoration: underline;
  text-decoration-color: var(--sl-color-accent-6);
  text-decoration-thickness: 2px;
  text-underline-offset: 2px;
  color: var(--sl-color-accent-7);
}
.provider-head {
  display: flex;
  flex-direction: column;
  gap: 6px;
}
.mono {
  font-family: var(--sl-font-mono);
}
.url {
  color: var(--sl-text-2);
  font-size: 12.5px;
}
.muted {
  color: var(--sl-text-2);
  font-size: 13px;
}
.eye {
  display: inline-flex;
  align-items: center;
  cursor: pointer;
  color: var(--sl-text-2);
  padding: 2px;
}
.eye:hover {
  color: var(--sl-text-1);
}
.docs-hint {
  display: block;
}
.link {
  color: var(--sl-accent);
  cursor: pointer;
}
</style>
