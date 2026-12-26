---
layout: docs
title: 接入编程 Agent
prev:
  title: 安装与快速上手
  url: /docs/install/
next:
  title: 功能说明
  url: /docs/features/
---

完成「添加服务商 → 添加模型 → 添加路由」配置后，把 Agent 的接口地址指向本地代理（默认端口 `6950`），模型名填你配置的路由名称。

## Claude Code（Anthropic 协议）

bash：

```bash
export ANTHROPIC_BASE_URL=http://localhost:6950
export ANTHROPIC_AUTH_TOKEN=<任意非空字符串>
```

Windows PowerShell：

```powershell
$env:ANTHROPIC_BASE_URL = "http://localhost:6950"
$env:ANTHROPIC_AUTH_TOKEN = "任意非空字符串"
```

如果使用 Claude Code 的 auto mode，可以在设置页开启「CC Auto mode 安全审查（safeguards）」让 SwitchLM 代为判定，详见[功能说明]({{ '/docs/features/' | relative_url }})。

## OpenCode（OpenAI 协议）

在 `~/.config/opencode/opencode.jsonc` 中添加指向本地代理的 provider，`baseURL` 填 `http://127.0.0.1:6950/v1`：

```jsonc
{
  "provider": {
    "switchlm": {
      "npm": "@ai-sdk/openai-compatible",
      "options": {
        "baseURL": "http://127.0.0.1:6950/v1",
        "apiKey": "任意非空字符串"
      },
      "models": {
        "pro": { "name": "pro" }
      }
    }
  }
}
```

开启「上下文大小自动同步」后，SwitchLM 会自动修正其中指向本代理的模型的 `limit.context` / `limit.output`。

## Cursor / Cline 等（OpenAI 协议）

Base URL 填 `http://localhost:6950/v1`，模型名填你配置的路由名称（或其别名）。

## 解析链路

> Agent 发送的模型名会先解析为路由（Profile），再映射到背后的真实模型与上游厂商。路由支持配置别名（如 `claude-sonnet-4`），让 Agent 无需改动模型名即可走代理。

本地代理同时兼容 Anthropic 与 OpenAI 协议，并在两者之间做双向转换；客户端请求头（如会话头、`anthropic-beta`）会原样转发给上游，保留缓存与上下文特性。
