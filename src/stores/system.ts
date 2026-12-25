import { defineStore } from "pinia";
import { ref } from "vue";
import type {
  AgentSyncStatus,
  EnvSnippet,
  PlanUsageDisplay,
  SafeguardsRulesStatus,
  SecretStatusView,
  ServerStatus,
  SettingsView,
} from "../lib/types";
import * as api from "../lib/commands";

// Proxy server status / port / env snippet / settings / restart / quit / autostart.
export const useSystemStore = defineStore("system", () => {
  const status = ref<ServerStatus | null>(null);
  const envSnippet = ref<EnvSnippet | null>(null);
  const settings = ref<SettingsView | null>(null);
  const refreshing = ref(false);
  // Last port-bind error, surfaced so the UI can show "port occupied,
  // auto-retrying" instead of a silent failure. `null` when there is no error.
  const bindError = ref<string | null>(null);
  // Secret-store backend status — drives the global consent modal on Linux
  // when no keyring is available (`consent_required` is true in `pending`).
  const secretStatus = ref<SecretStatusView | null>(null);
  // Claude Code / OpenCode 上下文同步状态（开关 + 目标文件 + 最近一轮结果），设置页展示。
  const agentSyncStatus = ref<AgentSyncStatus | null>(null);
  // Safeguards 决策器调试服务的端口（null = 未启动）。运行态只存在于后端进程：界面重载 /
  // 后台释放后重建时从后端拉取，不靠本地状态推断。
  const judgeDebugPort = ref<number | null>(null);
  // 内置规则引擎的规则状态(启用中的内置规则数、最近一次加载错误)。运行态只在后端，从后端拉取。
  const safeguardsRules = ref<SafeguardsRulesStatus | null>(null);

  async function refresh() {
    refreshing.value = true;
    try {
      const [statusResult, errorResult] = await Promise.all([
        api.getServerStatus(),
        api.getBindError(),
      ]);
      status.value = statusResult;
      bindError.value = errorResult;
      // 授权状态独立拉取：它的失败不得连累 server-status / bindError（后者是安全关键提示）。
      try {
        secretStatus.value = await api.getSecretStatus();
      } catch {
        // 授权门不可用——不显示弹窗，应用其余功能仍可使用。
      }
    } finally {
      refreshing.value = false;
    }
  }

  async function loadSecretStatus() {
    secretStatus.value = await api.getSecretStatus();
  }
  async function grantConsent() {
    await api.grantSecretConsent();
    await loadSecretStatus(); // swap 后 mode→file, consent_required→false
  }

  async function loadEnvSnippet() {
    envSnippet.value = await api.getEnvSnippet();
  }

  async function loadSettings() {
    settings.value = await api.getSettings();
  }

  async function savePort(port: number) {
    await api.setPort(port);
    await loadSettings();
  }

  async function saveUsageRefreshInterval(seconds: number) {
    await api.setUsageRefreshInterval(seconds);
    await loadSettings();
  }

  async function savePlanUsageDisplay(display: PlanUsageDisplay) {
    await api.setPlanUsageDisplay(display);
    await loadSettings();
  }

  async function saveLogLevel(level: string) {
    await api.setLogLevel(level);
    await loadSettings();
  }

  async function saveRequestRecording(enabled: boolean) {
    await api.setRequestRecording(enabled);
    await loadSettings();
  }

  async function saveAutoModeSafeguards(mode: string, judge: string, judgeModelId: string | null = null) {
    await api.setAutoModeSafeguards(mode, judge, judgeModelId);
    await loadSettings();
  }

  async function loadJudgeDebug() {
    judgeDebugPort.value = await api.getJudgeDebugServer();
  }

  async function startJudgeDebug() {
    await api.startJudgeDebugServer();
    await loadJudgeDebug();
  }

  async function stopJudgeDebug() {
    await api.stopJudgeDebugServer();
    await loadJudgeDebug();
  }

  async function loadSafeguardsRules() {
    safeguardsRules.value = await api.getSafeguardsRulesStatus();
  }

  async function reloadSafeguardsRules() {
    try {
      await api.reloadSafeguardsRules();
    } finally {
      // 失败时规则不变，但 last_error 已更新：无论成败都刷新，常驻错误块才有内容
      await loadSafeguardsRules().catch(() => {});
    }
  }

  async function openCustomSafeguardsRules() {
    await api.openCustomSafeguardsRules();
  }

  async function saveBackgroundDestroy(enabled: boolean) {
    await api.setBackgroundDestroy(enabled);
    await loadSettings();
  }

  async function saveQuotaFloat(enabled: boolean) {
    await api.setQuotaFloat(enabled);
    await loadSettings();
  }

  async function loadAgentSyncStatus() {
    agentSyncStatus.value = await api.getAgentSyncStatus();
  }

  async function saveSyncClaudeContext(enabled: boolean) {
    await api.setSyncClaudeContext(enabled);
    await loadSettings();
    await loadAgentSyncStatus();
  }

  async function clearRequestLog() {
    await api.clearRequestLog();
  }

  async function openLogDir() {
    await api.openLogDir();
  }

  async function openRequestLogDir() {
    await api.openRequestLogDir();
  }

  async function restart() {
    await api.restartServer();
    await Promise.all([refresh(), loadEnvSnippet()]);
  }

  async function quit() {
    await api.quitApp();
  }

  async function setAutostart(enabled: boolean) {
    await api.toggleAutostart(enabled);
    await loadSettings();
  }

  return {
    status,
    envSnippet,
    settings,
    refreshing,
    bindError,
    secretStatus,
    agentSyncStatus,
    judgeDebugPort,
    safeguardsRules,
    refresh,
    loadSecretStatus,
    grantConsent,
    loadEnvSnippet,
    loadSettings,
    savePort,
    saveUsageRefreshInterval,
    savePlanUsageDisplay,
    saveLogLevel,
    saveRequestRecording,
    saveAutoModeSafeguards,
    loadJudgeDebug,
    startJudgeDebug,
    stopJudgeDebug,
    loadSafeguardsRules,
    reloadSafeguardsRules,
    openCustomSafeguardsRules,
    saveBackgroundDestroy,
    saveQuotaFloat,
    loadAgentSyncStatus,
    saveSyncClaudeContext,
    clearRequestLog,
    openLogDir,
    openRequestLogDir,
    restart,
    quit,
    setAutostart,
  };
});
