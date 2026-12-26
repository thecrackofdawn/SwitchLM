---
layout: docs
title: 常见问题
prev:
  title: 更新日志
  url: /docs/changelog/
---

## 支持哪些服务商？

内置支持智谱 GLM、DeepSeek、火山 · agent plan、火山 · coding plan、千问 · token plan、OpenCode，以及其他 OpenAI 兼容接口的厂商。其中智谱、DeepSeek、火山、千问、OpenCode 支持用量查询。

## 默认端口是多少？能改吗？

默认 `6950`。可在应用设置中修改代理监听端口，修改后 Agent 侧的接口地址需同步更新。决策器调试服务（手动开启）默认使用 `6951`，仅监听本机。

## 密钥存储安全吗？

优先使用系统密钥环（Windows 凭据管理器、gnome-keyring / KWallet 等）。未安装密钥环时，首次启动会询问是否将访问密钥以明文存入 `~/.local/share/com.switchlm.app/secrets.json`（文件权限 0600）；需要更安全的存储请安装密钥环。密钥不会写入 `app_config.json`。

## 套餐浮窗会增加内存占用吗？

浮窗开启期间 WebView 进程常驻，约多占 150 MB 内存；关闭开关即销毁窗口。未开启浮窗时，主窗口隐藏到托盘 5 分钟后会被「后台内存优化」自动释放界面进程，代理与托盘不受影响。

## CC Auto mode 安全审查会调用模型吗？

当前开放的「内置规则引擎」完全在本地运行，不调用模型、不消耗额度、不执行命令，判定耗时在微秒级。它主要拦截灾难性删除与信任目录外的写入 / 删除（覆盖 Bash、PowerShell 与 `Write` / `Edit` / `NotebookEdit`），属于快速护栏而非全面审查。

## 上下文大小自动同步会改坏我的配置吗？

同步只在能读出模型上下文尺寸时修改对应字段（Claude Code 的 `[1m]` 后缀与 `CLAUDE_CODE_MAX_CONTEXT_TOKENS`，OpenCode 的 `limit.context` / `limit.output`），其余情况跳过不写。该功能默认关闭；关闭开关不会回滚已写入的内容。

## Linux 下没有系统托盘怎么办？

安装 *AppIndicator and KStatusNotifierItem Support* 扩展。无托盘环境下关闭窗口只是隐藏，再次启动应用（单实例会聚焦既有窗口）即可恢复。

## 如何本地编译？

参见[主仓库 README](https://github.com/thecrackofdawn/SwitchLM#本地编译) 的「本地编译」部分（Node.js ≥ 22.12 + Rust stable，`pnpm tauri build` 产出安装包）。

## 后续有什么计划？

- 套餐并发配置（避免无谓的 429）
- sk-xxx 认证（团队套餐管理、服务化部署）
- 辅助自动化配置常见编程智能体
- 请求缓存（验证收益后）
