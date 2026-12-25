<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from "vue";
import {
  NAlert,
  NButton,
  NCard,
  NInputNumber,
  NRadioGroup,
  NRadioButton,
  NSelect,
  NSpace,
  NSwitch,
  NTag,
  NTooltip,
  useDialog,
  useMessage,
} from "naive-ui";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useSystemStore } from "../stores/system";
import { usePolling } from "../lib/usePolling";
import { useConfigStore } from "../stores/config";
import { ellipsisLabel, providerLabel } from "../lib/selectLabel";
import {
  LOG_LEVEL_OPTIONS,
  MAX_USAGE_REFRESH_SECS,
  MIN_USAGE_REFRESH_SECS,
  type PlanUsageDisplay,
} from "../lib/types";

const msg = useMessage();
const dialog = useDialog();
const system = useSystemStore();
const config = useConfigStore();

const portInput = ref<number | null>(null);

watch(
  () => system.settings,
  (s) => {
    if (s) portInput.value = s.port;
  },
  { immediate: true },
);

const refreshInput = ref<number | null>(null);
watch(
  () => system.settings,
  (s) => {
    if (s) refreshInput.value = s.usage_refresh_interval_secs;
  },
  { immediate: true },
);

const levelOptions = LOG_LEVEL_OPTIONS.map((v) => ({ label: v, value: v }));
const levelInput = ref<string>("info");
watch(
  () => system.settings,
  (s) => {
    if (s) levelInput.value = s.log_level;
  },
  { immediate: true },
);

const safeguardsModeOptions = [
  { label: '关闭（SwitchLM 不介入，由 CC 自行处理）', value: 'off' },
  { label: '网关代审（SwitchLM 判定并注入裁决）', value: 'on' },
];
/**
 * 模型判定（served 自审 / specified 指定模型）是否开放，由后端下发（Rust
 * `SAFEGUARDS_MODEL_JUDGE_ENABLED`，目前为 false，禁用原因与替代方案写在那里）。
 * 关闭时只留内置规则引擎；后端改回 true 后选项自动恢复，这里不用跟着改。
 */
const modelJudgeEnabled = computed(() => system.settings?.safeguards_model_judge_enabled ?? false);
const SAFEGUARDS_JUDGE_ALL = [
  { label: '自动：由生成工具调用的模型自审', value: 'served' },
  { label: '内置规则引擎（本地，零成本）', value: 'builtin' },
  { label: '指定模型', value: 'specified' },
];
const safeguardsJudgeOptions = computed(() =>
  modelJudgeEnabled.value ? SAFEGUARDS_JUDGE_ALL : SAFEGUARDS_JUDGE_ALL.filter((o) => o.value === 'builtin'),
);
/** 判定器的显示值：后端已把停用的判定器归一成 builtin；设置尚未加载时按开关取默认。 */
const currentJudge = computed(
  () => system.settings?.safeguards_judge ?? (modelJudgeEnabled.value ? 'served' : 'builtin'),
);
/** 指定判定模型的可选项：全部已配置 Model，显示「上游模型名 (账号名)」，与 Profiles 页一致。 */
const judgeModelOptions = computed(() =>
  config.models.map((m) => {
    const provider = config.providers.find((p) => p.id === m.provider_id);
    const label = provider ? `${m.upstream_model_id} (${providerLabel(provider)})` : m.upstream_model_id;
    return { label, value: m.id };
  }),
);
/**
 * 选中的判定模型已被删除（配置里残留悬空 id）。后端此时回退为「自动」；这里同步提示。
 * 模型列表未加载/为空时不判悬空，避免加载期误报。
 */
const judgeModelDangling = computed(() => {
  const s = system.settings;
  const id = s?.safeguards_judge_model_id;
  return (
    s?.safeguards_judge === 'specified' &&
    !!id &&
    config.models.length > 0 &&
    !config.models.some((m) => m.id === id)
  );
});
/** 仅当模型列表已加载且包含该 id 时才传给 NSelect，避免加载期或悬空时透出裸 m_xxxxxx。 */
const selectedJudgeModelId = computed(() => {
  const id = system.settings?.safeguards_judge_model_id;
  return id && config.models.some((m) => m.id === id) ? id : null;
});

async function saveRefresh() {
  if (refreshInput.value == null) return;
  try {
    await system.saveUsageRefreshInterval(refreshInput.value);
    msg.success("刷新间隔已保存");
  } catch (e) {
    msg.error(`保存失败：${String(e)}`);
  }
}

async function saveLevel() {
  if (!levelInput.value) return;
  try {
    await system.saveLogLevel(levelInput.value);
    msg.success("日志级别已保存");
  } catch (e) {
    msg.error(`保存失败：${String(e)}`);
  }
}

async function openLogs() {
  try {
    await system.openLogDir();
  } catch (e) {
    msg.error(`打开失败：${String(e)}`);
  }
}
async function openRequestLogs() {
  try {
    await system.openRequestLogDir();
  } catch (e) {
    msg.error(`打开失败：${String(e)}`);
  }
}

async function savePort() {
  if (portInput.value == null) return;
  try {
    await system.savePort(portInput.value);
    msg.success("端口已保存");
  } catch (e) {
    msg.error(`保存失败：${String(e)}`);
  }
}
async function toggleAutostart(on: boolean) {
  try {
    await system.setAutostart(on);
    msg.success(on ? "已开启开机自启" : "已关闭开机自启");
  } catch (e) {
    msg.error(`设置失败：${String(e)}`);
  }
}
async function toggleRecording(on: boolean) {
  try {
    await system.saveRequestRecording(on);
    msg.success(on ? "已开启请求记录" : "已关闭请求记录");
  } catch (e) {
    msg.error(`设置失败：${String(e)}`);
  }
}
async function toggleBackgroundDestroy(on: boolean) {
  try {
    await system.saveBackgroundDestroy(on);
    msg.success(on ? "已开启后台内存优化" : "已关闭后台内存优化");
  } catch (e) {
    msg.error(`设置失败：${String(e)}`);
  }
}
async function toggleQuotaFloat(on: boolean) {
  try {
    await system.saveQuotaFloat(on);
    msg.success(on ? "已开启套餐浮窗" : "已关闭套餐浮窗");
  } catch (e) {
    msg.error(`设置失败：${String(e)}`);
  }
}

/** 切换套餐用量展示口径（已用/剩余），radio 即时保存；用量页/概览/浮窗/托盘统一跟随。 */
async function changeUsageDisplay(v: string) {
  try {
    await system.savePlanUsageDisplay(v as PlanUsageDisplay);
    msg.success(v === "used" ? "已切换为按已用显示" : "已切换为按剩余显示");
  } catch (e) {
    msg.error(`设置失败：${String(e)}`);
  }
}

// 浮窗上点 ✕ / Alt+F4 / 托盘勾选都会改设置：收到事件重读（§8 一致性）。
let unlistenQuotaFloat: UnlistenFn | null = null;
async function toggleSyncClaudeContext(on: boolean) {
  try {
    await system.saveSyncClaudeContext(on);
    msg.success(on ? "已开启上下文大小自动同步" : "已关闭上下文大小自动同步（已写入内容保持不变）");
  } catch (e) {
    msg.error(`设置失败：${String(e)}`);
  }
}

async function saveSafeguardsMode(mode: string) {
  try {
    await system.saveAutoModeSafeguards(
      mode,
      currentJudge.value,
      system.settings?.safeguards_judge_model_id ?? null,
    );
    msg.success("已保存 CC Auto mode 安全审查的处理模式");
  } catch (e) {
    msg.error(`设置失败：${String(e)}`);
  }
}
async function saveSafeguardsJudge(judge: string) {
  try {
    await system.saveAutoModeSafeguards('on', judge, system.settings?.safeguards_judge_model_id ?? null);
    msg.success("已保存判定器");
  } catch (e) {
    msg.error(`设置失败：${String(e)}`);
  }
}
async function saveSafeguardsJudgeModel(modelId: string) {
  try {
    await system.saveAutoModeSafeguards('on', 'specified', modelId);
    msg.success("已保存判定模型");
  } catch (e) {
    msg.error(`设置失败：${String(e)}`);
  }
}

/** 决策器调试服务的启停按钮是否在处理中（防连点）。运行态见 system.judgeDebugPort。 */
const judgeDebugBusy = ref(false);
/**
 * 调试示例的 shell 类型。两种 shell 的 JSON 引号规则互不通用，必须各给一条——实测（curl.exe 直连回显
 * 服务器）：curl 的 `\"` 转义在 PowerShell 5.1 / 7 下都会把请求体拆坏；`Invoke-RestMethod` 的单引号
 * body 在 PowerShell 下正确。Windows 默认给 PowerShell，其余给 bash / cmd。
 */
const judgeExampleShell = ref<'posix' | 'powershell'>(/win/i.test(navigator.platform) ? 'powershell' : 'posix');
const judgeExampleOptions = [
  { value: 'posix', label: 'bash / cmd' },
  { value: 'powershell', label: 'PowerShell' },
];
/** 可直接粘贴到对应终端的示例（POST 一条命令 + 信任目录上下文）。 */
const judgeDebugExample = computed(() => {
  const url = `http://127.0.0.1:${system.judgeDebugPort}/judge`;
  const body = '{"command": "rm -rf /etc", "cwd": "/path/to/project", "trusted_directories": ["/path/to/project"]}';
  return judgeExampleShell.value === 'powershell'
    ? `Invoke-RestMethod -Uri ${url} -Method Post -ContentType 'application/json' -Body '${body}'`
    : `curl ${url} -H "Content-Type: application/json" -d "${body.replace(/"/g, '\\"')}"`;
});

async function toggleJudgeDebug() {
  judgeDebugBusy.value = true;
  try {
    if (system.judgeDebugPort != null) {
      await system.stopJudgeDebug();
      msg.success('调试服务已停止');
    } else {
      await system.startJudgeDebug();
      msg.success(`调试服务已启动：http://127.0.0.1:${system.judgeDebugPort}/judge`);
    }
  } catch (e) {
    msg.error(`操作失败：${String(e)}`);
  } finally {
    judgeDebugBusy.value = false;
  }
}

async function copyJudgeDebugExample() {
  try {
    await navigator.clipboard.writeText(judgeDebugExample.value);
    msg.success('已复制示例命令');
  } catch (e) {
    msg.error(`复制失败：${String(e)}`);
  }
}

/** 内置规则引擎的自定义策略状态文字。`custom_file` = 用户文件是否存在；条数只数启用的。 */
const rulesStatusText = computed(() => {
  const s = system.safeguardsRules;
  if (!s) return '';
  if (!s.custom_file) return '未自定义，使用内置默认';
  if (s.rules === 3 && s.allow_rules === 0) return '有自定义文件，未改规则与放行例外';
  return `内置规则启用 ${s.rules}/3 条 · 放行 ${s.allow_rules} 条`;
});
const rulesReloading = ref(false);

async function openRulesFile() {
  try {
    await system.openCustomSafeguardsRules();
  } catch (e) {
    msg.error(`打开失败：${String(e)}`);
  }
}

async function reloadRules() {
  rulesReloading.value = true;
  try {
    await system.reloadSafeguardsRules();
    msg.success(`规则已重载：${rulesStatusText.value}`);
  } catch (e) {
    // 规则不变；错误已记进 last_error，store 里的重载动作成败都会刷新状态，错误在按钮下方常驻显示
    // 完整(可能多行)的错误在下面的常驻错误块里;toast 只给第一行
    msg.error(`重载失败：${String(e).split("\n")[0]}`);
  } finally {
    rulesReloading.value = false;
  }
}

async function clearRequests() {
  dialog.warning({
    title: "清空请求记录",
    content: "确认清空所有已记录的请求数据？此操作不可撤销。",
    positiveText: "清空",
    negativeText: "取消",
    onPositiveClick: async () => {
      try {
        await system.clearRequestLog();
        msg.success("已清空请求记录");
      } catch (e) {
        msg.error(`清空失败：${String(e)}`);
      }
    },
  });
}
async function restart() {
  try {
    await system.restart();
    msg.success("服务已重启");
  } catch (e) {
    msg.error(`重启失败：${String(e)}`);
  }
}
function quit() {
  dialog.warning({
    title: "退出 SwitchLM",
    content: "确认退出？代理与托盘将停止运行。",
    positiveText: "退出",
    negativeText: "取消",
    onPositiveClick: () => system.quit(),
  });
}

onMounted(async () => {
  await Promise.all([
    system.refresh(),
    system.loadSettings(),
    system.loadAgentSyncStatus(),
    system.loadJudgeDebug(), // 调试服务运行态在后端进程：界面重载 / 后台释放后重建时恢复按钮状态
    system.loadSafeguardsRules(),
    config.loadAll().catch(() => {}), // 判定模型下拉需要 models/providers；失败不影响设置页其余部分
  ]);
});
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

// 最近一轮同步结果轮询：状态由后台异步任务更新，停留设置页时每 60s 拉一次。
usePolling(() => system.loadAgentSyncStatus(), () => 60_000);
</script>

<template>
  <NSpace vertical :size="16">
    <NCard title="端口" size="small">
      <NSpace vertical :size="10">
        <NSpace align="center" :size="12">
          <NInputNumber v-model:value="portInput" :min="1" :max="65535" :show-button="false" style="width: 160px" />
          <NButton type="primary" @click="savePort">保存</NButton>
        </NSpace>
      </NSpace>
    </NCard>

    <NCard title="开机自启" size="small">
      <NSpace align="center" :size="12">
        <NSwitch
          :value="system.settings?.autostart ?? false"
          @update:value="(v: boolean) => toggleAutostart(v)"
        />
        <span class="muted">系统登录时自动启动 SwitchLM</span>
      </NSpace>
    </NCard>

    <NCard title="用量刷新间隔" size="small">
      <NSpace align="center" :size="12">
        <NInputNumber
          v-model:value="refreshInput"
          :min="MIN_USAGE_REFRESH_SECS"
          :max="MAX_USAGE_REFRESH_SECS"
          :show-button="false"
          style="width: 160px"
        >
          <template #suffix>秒</template>
        </NInputNumber>
        <NButton type="primary" @click="saveRefresh">保存</NButton>
        <span class="muted">最小 {{ MIN_USAGE_REFRESH_SECS }}s · 默认 60s · 停留用量/概览页面时自动刷新的频率</span>
      </NSpace>
    </NCard>

    <NCard title="套餐用量显示口径" size="small">
      <NSpace align="center" :size="12">
        <NRadioGroup
          :value="system.settings?.plan_usage_display ?? 'used'"
          @update:value="(v: string) => changeUsageDisplay(v)"
        >
          <NRadioButton value="used">已用</NRadioButton>
          <NRadioButton value="remaining">剩余</NRadioButton>
        </NRadioGroup>
        <span class="muted">用量页 / 概览 / 浮窗 / 托盘统一跟随 · 默认按已用显示</span>
      </NSpace>
    </NCard>

    <NCard title="套餐浮窗" size="small">
      <NSpace align="center" :size="12">
        <NSwitch
          :value="system.settings?.quota_float_enabled ?? false"
          @update:value="(v: boolean) => toggleQuotaFloat(v)"
        />
        <span class="muted">
          在桌面显示一个置顶小窗，常驻显示各套餐额度（口径跟随「套餐用量显示口径」），刷新跟随用量刷新间隔。浮窗开着时界面进程常驻，约多占 150 MB 内存。
        </span>
      </NSpace>
    </NCard>

    <NCard title="日志" size="small">
      <NSpace align="center" :size="12">
        <NSelect v-model:value="levelInput" :options="levelOptions" style="width: 140px" />
        <NButton type="primary" @click="saveLevel">保存</NButton>
        <NButton @click="openLogs">打开日志文件夹</NButton>
        <span class="muted">默认 info · 向 trace 调整可见更详细日志（立即生效），用于排查问题</span>
      </NSpace>
    </NCard>

    <NCard title="请求记录" size="small">
      <NSpace vertical :size="10">
        <NSpace align="center" :size="12">
          <NSwitch
            :value="system.settings?.request_recording ?? false"
            @update:value="(v: boolean) => toggleRecording(v)"
          />
          <span class="muted">记录每个请求与响应的完整内容(含代码与可能的密钥)到本地，用于分析缓存优化</span>
        </NSpace>
        <NSpace align="center" :size="12">
          <NButton :disabled="!system.settings?.request_recording" @click="clearRequests">清空记录</NButton>
          <NButton @click="openRequestLogs">打开记录文件夹</NButton>
          <span class="muted">仅本地存储、不上传；默认关闭。开启后可在 app_data/request_log/ 查看 requests.jsonl</span>
        </NSpace>
      </NSpace>
    </NCard>

    <NCard title="CC Auto mode 安全审查（safeguards）" size="small">
      <template #header-extra>
        <NTooltip placement="bottom">
          <template #trigger>
            <NButton size="small" :loading="judgeDebugBusy" @click="toggleJudgeDebug">
              {{ system.judgeDebugPort != null ? '停止调试服务' : '决策器调试' }}
            </NButton>
          </template>
          <div style="max-width: 260px">
            {{
              system.judgeDebugPort != null
                ? '停止本地调试服务（POST /judge）'
                : '启动本地 HTTP 服务，用 POST 测试一条命令是否会被内置规则引擎阻断'
            }}
          </div>
        </NTooltip>
      </template>
      <NSpace vertical :size="10">
        <span class="muted">
          CC 的 Auto mode 在执行工具调用前会请求一次安全审查。开启后由 SwitchLM 代为判定并注回裁决，CC
          不再弹窗确认；关闭则 SwitchLM 不介入，由 CC 自行处理。
        </span>
        <NSpace align="center" :size="12">
          <span class="muted">处理模式</span>
          <NSelect
            :value="system.settings?.auto_mode_safeguards ?? 'off'"
            :options="safeguardsModeOptions"
            style="width: 380px"
            @update:value="(v: string) => saveSafeguardsMode(v)"
          />
        </NSpace>
        <NSpace v-if="system.settings?.auto_mode_safeguards === 'on'" align="center" :size="12">
          <span class="muted">判定器</span>
          <NSelect
            :value="currentJudge"
            :options="safeguardsJudgeOptions"
            style="width: 380px"
            @update:value="(v: string) => saveSafeguardsJudge(v)"
          />
        </NSpace>
        <span
          v-if="system.settings?.auto_mode_safeguards === 'on' && system.settings?.safeguards_judge === 'served'"
          class="muted"
        >
          不固定是某个模型：CC 的请求打到哪个模型、中途有没有 fallback，就用哪个来审。想固定请选「指定模型」；实际用了哪个可在日志里搜 "safeguards judge done"。
        </span>
        <NSpace
          v-if="system.settings?.auto_mode_safeguards === 'on' && system.settings?.safeguards_judge === 'specified'"
          align="center"
          :size="12"
        >
          <span class="muted">判定模型</span>
          <NSelect
            :value="selectedJudgeModelId"
            :options="judgeModelOptions"
            :render-label="ellipsisLabel"
            placeholder="选择判定模型"
            style="width: 380px"
            @update:value="(v: string) => saveSafeguardsJudgeModel(v)"
          />
        </NSpace>
        <span
          v-if="system.settings?.auto_mode_safeguards === 'on' && system.settings?.safeguards_judge === 'specified'"
          class="muted"
        >
          判定模型会收到对话摘要（最多 24K 字符）：指定别家云端模型 = 对话内容也发往该厂商；指定本地模型则不出本机。未选择时按「自动」处理。
        </span>
        <NAlert v-if="judgeModelDangling" type="warning" :bordered="false">
          选中的判定模型已被删除，当前回退为「自动」（由生成工具调用的模型自审）。请重新选择。
        </NAlert>
        <NAlert
          v-if="system.settings?.auto_mode_safeguards === 'on' && system.settings?.safeguards_judge === 'builtin'"
          type="warning"
          :bordered="false"
        >
          内置规则引擎只看护确定性灾难操作（全盘/系统/主目录删除、信任目录外删除等高置信度模式），是快速护栏而非全面审查；规则未覆盖的危险操作会直接执行。
          <template v-if="modelJudgeEnabled">如需完整审查请用模型判定，或关闭本功能改由 CC 逐操作向你确认。</template>
          <template v-else>
            模型判定已暂时停用。如需完整审查，建议在 Claude Code 的 settings.json 的 env 中设置
            "CLAUDE_CODE_AUTO_MODE_SERVER": "0"，改用 CC 自带的安全审查（同样消耗模型额度）。注意：设置后
            CC 不再发送审查请求，本功能（包括内置规则）不再参与。
          </template>
        </NAlert>
        <!-- 决策器调试服务运行中：地址 + 按 shell 切换的可复制示例 -->
        <div v-if="system.judgeDebugPort != null" class="judge-debug">
          <div class="judge-debug__row">
            <span class="muted judge-debug__label">调试地址</span>
            <span class="mono judge-debug__url">POST http://127.0.0.1:{{ system.judgeDebugPort }}/judge</span>
          </div>
          <div class="judge-debug__row">
            <NRadioGroup v-model:value="judgeExampleShell" size="small">
              <NRadioButton v-for="o in judgeExampleOptions" :key="o.value" :value="o.value" :label="o.label" />
            </NRadioGroup>
            <NButton size="small" class="judge-debug__copy" @click="copyJudgeDebugExample">复制示例</NButton>
          </div>
          <pre class="mono judge-debug__example">{{ judgeDebugExample }}</pre>
          <span class="muted">
            仅监听本机；只测内置规则引擎（不调模型、不消耗额度、不执行命令），与上方处理模式开关无关，重启应用后自动关闭。
            请求体为 JSON：command（或 input + tool）必填其一，可选 cwd、home_dir、trusted_directories、
            case_insensitive_paths，也可直接传 context（CC 的 classifier_context）。
          </span>
        </div>
        <!-- 自定义策略：文件在 app_data/custom_safeguards_rules.json，改完手动重载（不监听文件） -->
        <NSpace align="center" :size="12" :wrap="false">
          <span class="muted judge-debug__label">自定义策略</span>
          <span class="muted">{{ rulesStatusText }}</span>
          <NButton size="small" @click="openRulesFile">打开规则文件</NButton>
          <NButton size="small" :loading="rulesReloading" @click="reloadRules">重载规则</NButton>
        </NSpace>
        <NAlert v-if="system.safeguardsRules?.last_error" type="error" :bordered="false">
          策略文件有误，当前仍按上一份生效的策略判定。修正后点「重载规则」。
          <pre class="mono judge-debug__example">{{ system.safeguardsRules.last_error }}</pre>
        </NAlert>
      </NSpace>
    </NCard>

    <NCard title="后台内存优化" size="small">
      <NSpace align="center" :size="12">
        <NSwitch
          :value="system.settings?.background_destroy ?? true"
          @update:value="(v: boolean) => toggleBackgroundDestroy(v)"
        />
        <span class="muted">窗口隐藏到托盘 5 分钟后自动释放界面进程以节省内存，代理与托盘不受影响</span>
      </NSpace>
    </NCard>

    <NCard title="上下文大小自动同步" size="small">
      <NSpace vertical :size="10">
        <NSpace align="center" :size="12">
          <NSwitch
            :value="system.settings?.sync_claude_context ?? false"
            @update:value="(v: boolean) => toggleSyncClaudeContext(v)"
          />
          <span class="muted">按当前路由，自动调整编程体中模型上下文大小</span>
        </NSpace>
        <NSpace v-if="system.agentSyncStatus" :size="8" align="center">
          <span class="muted">当前已识别：</span>
          <NTag v-if="system.agentSyncStatus.claude_path" type="info" size="small" :bordered="false">
            Claude Code
          </NTag>
          <NTag v-if="system.agentSyncStatus.opencode_path" type="info" size="small" :bordered="false">
            OpenCode
          </NTag>
        </NSpace>
      </NSpace>
    </NCard>

    <NCard title="服务" size="small">
      <NSpace>
        <NButton :loading="system.refreshing" @click="restart">重启服务</NButton>
        <NButton type="error" ghost @click="quit">退出 SwitchLM</NButton>
      </NSpace>
    </NCard>
  </NSpace>
</template>

<style scoped>
.mono {
  font-family: var(--sl-font-mono);
}
.muted {
  color: var(--sl-text-2);
  font-size: 13px;
}
.judge-debug {
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 10px 12px;
  border: 1px solid var(--sl-line);
  border-radius: var(--sl-radius-sm);
  background: var(--sl-panel-2);
}
.judge-debug__label {
  flex-shrink: 0;
}
.judge-debug__row {
  display: flex;
  align-items: center;
  gap: 8px;
}
.judge-debug__copy {
  margin-left: auto;
}
.judge-debug__url {
  font-size: 13px;
  color: var(--sl-ink);
  word-break: break-all;
}
/* 整块点击即全选，方便手动复制 */
.judge-debug__example {
  margin: 0;
  padding: 8px 10px;
  border: 1px solid var(--sl-line-2);
  border-radius: var(--sl-radius-sm);
  background: var(--sl-panel);
  font-size: 12px;
  line-height: 1.5;
  white-space: pre-wrap;
  word-break: break-all;
  user-select: all;
}
.sync-status {
  margin-top: 4px;
}
.sync-item {
  line-height: 1.6;
}
.sync-label {
  font-size: 13px;
  font-weight: 500;
}
</style>
