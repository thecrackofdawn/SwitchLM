---
layout: default
title: SwitchLM
seo_title: SwitchLM - 多编程套餐管理工具（本地 LLM 代理）
description: 多厂商编程套餐管理工具：本地 LLM 代理按时间与优先级自动切换模型、失败自动转移，支持用量监控、套餐浮窗、5h 窗口保活、Agent 上下文同步与安全审查
---

## 解决什么问题

国产大模型厂商（智谱 GLM、火山方舟、阿里云百炼/千问、DeepSeek、OpenCode 等）普遍推出**编程套餐**：包月/包周/5 小时窗口的额度，计费窗口、闲时优惠各不相同——有的夜间打折、有的忙时加价。同时持有多个套餐时，如何把每份优惠都吃满就成了问题。

SwitchLM 的核心能力：**拥有多个服务商编程套餐时，按「时间 + 限额」自动切换分发策略，在不同服务商模型之间无感切换，最大化利用不同套餐的优惠。**

典型场景：

- **按套餐优先级切换**：优先使用智谱套餐，额度耗光后自动切到其他套餐继续跑，不打断任务。
- **按时段切换**：配置夜间优先使用千问套餐（夜间打折）、下午不用智谱套餐（高峰加价），其余时间走默认模型。
- **随时掌握额度**：桌面置顶浮窗常驻显示各套餐剩余额度，智谱 5 小时窗口可自动保活，重置时间可预期。

## 核心特性

<div class="feature-grid">
  <div class="feature-card"><div class="feature-icon">🖥️</div><h3>桌面托盘应用</h3><p>Tauri 桌面应用，启动即起本地代理；关闭窗口收进托盘，隐藏 5 分钟后自动释放界面进程省内存</p></div>
  <div class="feature-card"><div class="feature-icon">🔄</div><h3>失败自动转移</h3><p>额度耗尽 / 限流自动切换备用模型；瞬时限流 30s 短冷却，远端额度恢复后提前解封</p></div>
  <div class="feature-card"><div class="feature-icon">⏰</div><h3>按时段策略</h3><p>按星期与时段（支持跨午夜、优先级）切换路由与转移目标，夜间优先打折套餐、高峰避开加价套餐</p></div>
  <div class="feature-card"><div class="feature-icon">🔀</div><h3>路由、别名与协议转换</h3><p>Agent 无需改动模型名即可走代理；本地代理内置 Anthropic ↔ OpenAI 双向协议转换</p></div>
  <div class="feature-card"><div class="feature-icon">📊</div><h3>用量可视化</h3><p>5 小时 / 周 / 月多窗口额度、重置时间与余额一目了然；已用 / 剩余口径可切换，本地统计请求次数与 token 消耗</p></div>
  <div class="feature-card"><div class="feature-icon">🤝</div><h3>多协议多 Agent 接入</h3><p>兼容 Claude Code、OpenCode、Cursor、Cline 等 Anthropic / OpenAI 协议编程 Agent</p></div>
</div>

## 近期更新

<div class="feature-grid">
  <div class="feature-card"><div class="feature-icon">📌</div><h3>套餐浮窗 <span class="badge-new">NEW</span></h3><p>桌面置顶小窗常驻显示各套餐额度；拖到屏幕边缘自动收缩成竖线，悬停展开；支持防烧屏漂移</p></div>
  <div class="feature-card"><div class="feature-icon">🔋</div><h3>5h 窗口保活 <span class="badge-new">NEW</span></h3><p>智谱 GLM Coding Plan 的 5 小时滚动窗口自动激活保活，重置时间可预期；可按账号限定每日保活时段</p></div>
  <div class="feature-card"><div class="feature-icon">🛡️</div><h3>CC Auto mode 安全审查 <span class="badge-new">NEW</span></h3><p>网关代审 Claude Code auto mode 的工具调用：内置规则引擎本地拦截灾难性删除与信任目录外写入（Bash / PowerShell / 编辑工具）</p></div>
  <div class="feature-card"><div class="feature-icon">🧭</div><h3>上下文大小自动同步 <span class="badge-new">NEW</span></h3><p>按当前路由模型的真实上下文，自动修正 Claude Code 与 OpenCode 配置中过期的上下文声明</p></div>
  <div class="feature-card"><div class="feature-icon">🧾</div><h3>用量统计与请求记录 <span class="badge-new">NEW</span></h3><p>本地统计各服务商请求次数与 token 消耗；可选记录完整请求 / 响应到本地，用于分析缓存优化</p></div>
  <div class="feature-card"><div class="feature-icon">🔌</div><h3>OpenCode 厂商与忠实转发 <span class="badge-new">NEW</span></h3><p>接入 OpenCode Go 订阅；客户端请求头与上游响应头端到端转发，保留 Anthropic 缓存与上下文特性</p></div>
</div>

更多细节见[功能说明]({{ '/docs/features/' | relative_url }})与[更新日志]({{ '/docs/changelog/' | relative_url }})。

## 页面演示

<div class="gallery">
  <a class="lightbox-link" href="{{ '/assets/screenshots/switchlm_dashboard.png' | relative_url }}"><img src="{{ '/assets/screenshots/switchlm_dashboard.png' | relative_url }}" alt="主界面"><span class="caption">概览主界面</span></a>
  <a class="lightbox-link" href="{{ '/assets/screenshots/switchlm_quota.png' | relative_url }}"><img src="{{ '/assets/screenshots/switchlm_quota.png' | relative_url }}" alt="套餐用量"><span class="caption">套餐用量</span></a>
  <a class="lightbox-link" href="{{ '/assets/screenshots/switchlm_fallback.png' | relative_url }}"><img src="{{ '/assets/screenshots/switchlm_fallback.png' | relative_url }}" alt="失败转移"><span class="caption">故障转移</span></a>
  <a class="lightbox-link" href="{{ '/assets/screenshots/switchlm_timestrategy.png' | relative_url }}"><img src="{{ '/assets/screenshots/switchlm_timestrategy.png' | relative_url }}" alt="策略配置"><span class="caption">时段策略</span></a>
</div>

{% include lightbox.html %}

## 快速开始

<ol class="steps">
  <li><strong>下载安装</strong>：从 <a href="{{ site.releases_url }}">release 页面</a>下载最新版本（Windows / Linux）。</li>
  <li><strong>完成配置</strong>：添加服务商 → 添加模型 → 添加路由 → 配置失败回退，按需开启 5h 窗口保活、套餐浮窗、上下文自动同步等，详见<a href="{{ '/docs/install/' | relative_url }}">安装与快速上手</a>。</li>
  <li><strong>接入 Agent</strong>：把 Claude Code / OpenCode / Cursor / Cline 等的接口地址指向本地代理，详见<a href="{{ '/docs/agents/' | relative_url }}">接入编程 Agent</a>。</li>
</ol>

<footer class="site-footer">
  <div class="footer-grid">
    <div>
      <h4>项目</h4>
      <ul>
        <li>MIT License</li>
        <li><a href="{{ site.github_repo }}">GitHub 仓库</a></li>
        <li><a href="{{ site.releases_url }}">下载发布版</a></li>
      </ul>
    </div>
    <div>
      <h4>文档</h4>
      <ul>
        <li><a href="{{ '/docs/install/' | relative_url }}">安装与快速上手</a></li>
        <li><a href="{{ '/docs/agents/' | relative_url }}">接入编程 Agent</a></li>
        <li><a href="{{ '/docs/features/' | relative_url }}">功能说明</a></li>
        <li><a href="{{ '/docs/changelog/' | relative_url }}">更新日志</a></li>
        <li><a href="{{ '/docs/faq/' | relative_url }}">常见问题</a></li>
      </ul>
    </div>
    <div>
      <h4>Roadmap</h4>
      <ul>
        <li>套餐并发配置</li>
        <li>sk-xxx 认证（团队部署）</li>
        <li>Agent 自动化配置</li>
        <li>请求缓存</li>
      </ul>
    </div>
  </div>
</footer>

<p class="theme-credit">本站基于 <a href="https://github.com/pages-themes/cayman">Cayman</a> 主题构建（作者 <a href="https://github.com/jasonlong">Jason Long</a>，CC0 协议）</p>
