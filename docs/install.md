---
layout: docs
title: 安装与快速上手
next:
  title: 接入编程 Agent
  url: /docs/agents/
---

## 下载安装

从 [release 页面](https://github.com/thecrackofdawn/SwitchLM/releases) 下载最新版本，当前提供 Windows 和 Linux 安装包。

## 配置指导

### 添加服务商

![添加服务商]({{ '/assets/screenshots/install_guide/add_provider.png' | relative_url }})

选择模型服务商并填写账号名称与接口地址 / 密钥。支持智谱、DeepSeek、火山（agent plan / coding plan）、千问（token plan）、OpenCode，以及任意 OpenAI 兼容的「其他」厂商；同一服务商可添加多个账号。智谱账号可在表单中开启 **5h 窗口保活** 并设置每日保活时段。

### 添加模型

![添加模型]({{ '/assets/screenshots/install_guide/add_model.png' | relative_url }})

> ⚠️ 一定要记住添加模型：只有在这里添加了模型后，才能在路由跟故障转移页面选择到相应的模型。

上下文大小与最大输出可在表单中选择档位，也可恢复默认值。

### 添加路由

![添加路由]({{ '/assets/screenshots/install_guide/add_router.png' | relative_url }})

路由名称（如 `pro`）就是需要配置在智能体的模型名称；可添加别名，也可以配置按时段的模型策略。

### 配置失败回退

![配置失败回退]({{ '/assets/screenshots/install_guide/add_fallback.png' | relative_url }})

这里配置当一个模型额度耗尽或被限流后，可以回退调用其他模型，并设置熔断冷却秒数与临时限流重试。

### 按需开启其他功能

在「设置」页面可以开启：

- **套餐浮窗**：桌面置顶额度小窗（可配防烧屏漂移）；
- **套餐用量显示口径**：按已用或按剩余显示；
- **CC Auto mode 安全审查（safeguards）**：网关代审 + 内置规则引擎；
- **上下文大小自动同步**：自动修正 Claude Code / OpenCode 的上下文声明；
- **请求记录**：本地记录完整请求 / 响应（默认关闭）；
- **后台内存优化**：隐藏到托盘 5 分钟后释放界面进程（默认开启）。

详见[功能说明]({{ '/docs/features/' | relative_url }})。

## Linux 运行注意事项

- **系统托盘**：GNOME（尤其 Wayland）默认无传统托盘，需安装 *AppIndicator and KStatusNotifierItem Support* 扩展；无托盘的环境下关闭窗口将隐藏，再次启动应用（单实例会聚焦既有窗口）即可恢复。
- **密钥存储**：建议运行 gnome-keyring / KWallet；**未安装密钥环**时首次启动会弹出对话框询问是否将访问密钥以明文存入 `~/.local/share/com.switchlm.app/secrets.json`（文件权限 0600）。同意即用文件存储，退出则不保存。
- **不支持 headless / 无桌面服务器**（这是桌面托盘应用）。

完成配置后，继续看[接入编程 Agent]({{ '/docs/agents/' | relative_url }})。
