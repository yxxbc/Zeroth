<div align="center">

<img src="assets/banner-v2.jpg" alt="Zeroth" width="100%">

<br />

<img src="assets/logo.png" alt="Zeroth Logo" width="72" />

<h1>Zeroth</h1>

<p><strong>住在终端里的开源 AI 编程助手</strong></p>

<p>
  读代码、改文件、跑命令、验结果。<br />
  像一位懂你项目的搭档，全程陪你完成工作。
</p>

<p>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/Built_with-Rust-F5A97F?style=for-the-badge&amp;logo=rust&amp;logoColor=white&amp;labelColor=181825" alt="Built with Rust" height="30"></a>
  <a href="#快速开始"><img src="https://img.shields.io/badge/Platforms-Linux_%7C_macOS-89B4FA?style=for-the-badge&amp;logo=linux&amp;logoColor=white&amp;labelColor=181825" alt="Platforms: Linux and macOS" height="30"></a>
  <a href="https://github.com/yxxbc/zeroth/releases"><img src="https://img.shields.io/badge/Version-0.0.0--dev-89DCEB?style=for-the-badge&amp;logo=github&amp;logoColor=white&amp;labelColor=181825" alt="Version: 0.0.0-dev" height="30"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-A6E3A1?style=for-the-badge&amp;logo=apache&amp;logoColor=white&amp;labelColor=181825" alt="License: Apache 2.0" height="30"></a>
</p>

<p>
  <a href="https://zeroth.yxxbc.bid">官方网站</a> &nbsp;·&nbsp;
  <a href="#快速开始">快速开始</a> &nbsp;·&nbsp;
  <a href="#为什么选择-zeroth">核心亮点</a> &nbsp;·&nbsp;
  <a href="#模型接入">模型接入</a> &nbsp;·&nbsp;
  <a href="#上手速查">上手速查</a> &nbsp;·&nbsp;
  <a href="#赞助支持">赞助支持</a>
</p>

</div>

---

## 为什么选择 Zeroth

Zeroth 是一个用 Rust 编写的开源终端 AI 编程助手，直接在你的项目目录里工作。它把每一步都摆在终端里：读了哪些文件、改了什么、命令输出了什么、结果对不对。你可以全程跟着看，也可以随时接手。

<table>
  <tr>
    <td width="50%" valign="top">
      <strong>🔍 每一步都看得见</strong><br />
      命令输出实时流式呈现，代码变更带语法高亮与字符级 diff，多步任务附实时清单。
    </td>
    <td width="50%" valign="top">
      <strong>🛡️ 边界由你决定</strong><br />
      四档权限模式、执行前预览、会话级放行；<code>Enter</code> 纠偏，<code>Esc</code> 中断，<code>Esc Esc</code> 回退。
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <strong>🔌 不锁定模型</strong><br />
      云端 API、Ollama / LM Studio / llama.cpp 本地模型，或任意 OpenAI 兼容端点。
    </td>
    <td width="50%" valign="top">
      <strong>🧩 按你的方式扩展</strong><br />
      Subagents 子代理、Skills 技能、Hooks 生命周期钩子与 <code>AGENTS.md</code> 项目规范。
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <strong>💾 进度与上下文都在</strong><br />
      会话恢复、按目录记忆、检查点、上下文压缩与占用可视化。
    </td>
    <td width="50%" valign="top">
      <strong>⚡ 终端原生体验</strong><br />
      单个 Rust 二进制，启动快、占用低；支持 Markdown、表格、图片渲染与全键盘操作。
    </td>
  </tr>
</table>

<p align="center">
  <img src="assets/web/shots/session.png" alt="Zeroth 终端界面" width="92%" /><br />
  <sub>对话、工具调用、命令输出与权限提示，都在同一个终端界面里。</sub>
</p>

---

## 快速开始

支持 **Linux**（x86_64 / arm64）与 **macOS**（Intel / Apple Silicon）。Windows 用户建议在 **WSL2** 中运行 Linux 版本。

### 一键安装

```bash
curl -fsSL https://zeroth.yxxbc.bid/install.sh | sh
```

安装脚本会自动识别平台、校验 SHA-256，并将 `zeroth` 安装到 `~/.local/bin`。

### 三步开始

1. 输入 **`/login`**，接入 API 提供商或本地模型服务。
2. 输入 **`/model`**，选择要使用的模型。
3. 用一句话描述任务，确认权限提示，然后实时跟进执行结果。

> **还没有配置密钥？** Zeroth 会以离线演示模式启动，界面和交互都可以直接体验。
>
> 凭证与会话记录保存在 `~/.zeroth/`，不会写入你的代码仓库。

<details>
<summary><strong>从源码构建</strong></summary>

需要 [rustup](https://rustup.rs) 与 C 编译器：

```bash
git clone https://github.com/yxxbc/zeroth.git
cd zeroth
cargo install --path .
zeroth
```

</details>

---

## 能帮你做什么

| 场景 | 可以这样问 |
| --- | --- |
| **编码与调试** | 「定位这个测试失败的原因，修复根因并重跑相关测试。」 |
| **源码调研** | 「梳理这个项目的鉴权流程，说明权限校验是在哪里完成的。」 |
| **安全审计** | 「检查仓库中的潜在安全漏洞，追踪到具体代码位置并给出修复建议。」 |
| **自动化** | 「写一个脚本汇总这些日志，并标出反复出现的错误。」 |

---

## 模型接入

通过 `/login` 接入，通过 `/model` 切换。底部状态栏会显示当前模型、思考档位与上下文占用。

| 类型 | 提供商 |
| --- | --- |
| **云端 API** | DeepSeek、OpenRouter、Anthropic、Cline、OpenCode Go、Ollama Cloud |
| **本地模型** | Ollama、LM Studio、llama.cpp |
| **自定义端点** | 任意 OpenAI 兼容服务，写入 `~/.zeroth/providers.toml` 即可接入 |

支持视觉的模型会自动识别图片输入；支持 Prompt Caching 的服务会自动启用缓存。按 **Ctrl+T** 可切换模型支持的思考深度。

<details>
<summary><strong>接入自定义 OpenAI 兼容提供商</strong></summary>

在 `~/.zeroth/providers.toml` 中追加配置（会与内置列表合并，而非覆盖）：

```toml
[providers.groq]
name = "Groq"
api_key_url = "https://console.groq.com/keys"

[providers.groq.kwargs]
api_base = "https://api.groq.com/openai/v1"
```

保存后在应用内执行 `/login` 与 `/model` 即可生效，无需重启。

</details>

---

## 上手速查

| 想做什么 | 怎么做 |
| --- | --- |
| 浏览全部命令 | 输入 `/` |
| 查看快捷键 | 空输入框按 `?` |
| 引用文件 | `@` |
| 引用 Skill | `$` |
| 执行 Shell 命令 | `!` |
| 运行中纠偏 | `Enter` |
| 把追问排队 | `Tab` |
| 中断当前轮次 | `Esc` |
| 回退到历史消息 | `Esc Esc` |
| 切换权限模式 | `Shift+Tab` |
| 展开完整对话 | `Ctrl+O` |
| 查看模型上下文 | `Ctrl+D` |
| 切换思考深度 | `Ctrl+T` |
| 粘贴图片 | `Ctrl+V` |
| 搜索输入历史 | `Ctrl+R` |
| 切到后台运行 | `Ctrl+B` |

> 更完整的命令说明、配置方式与排障建议，可以直接在对话里问 Zeroth。内置的 `zeroth-project` 技能会结合当前构建回答。

---

## 无界面模式

适合脚本、定时任务与 CI：

```bash
zeroth -p "解释这个报错并给出修复建议"
git diff origin/main | zeroth -p --output-format json "审查这个改动"
```

`--output-format` 支持 `text`、`json` 与 `stream-json`；`--max-turns` 限制回复轮数，`--verbose` 输出运行日志。更多参数见 `zeroth --help`。

---

## 赞助支持

Zeroth 永久免费、开源，无广告、无遥测追踪。如果它为你的日常开发提供了帮助，欢迎通过以下方式支持项目持续维护：

- **[爱发电（Afdian）](https://afdian.com/a/xynrin)** —— 支持单次打赏或按月赞助。
- **微信赞赏** —— 扫描下方二维码。
- **其他** —— 在应用内执行 `/donate` 即可查看并一键复制对应链的地址。

<table>
  <tr>
    <td align="center" width="240" valign="top">
      <img src="assets/wechat-donate.jpg" alt="微信赞赏码" width="180" /><br />
      <b>微信扫码支持</b>
    </td>
  </tr>
</table>

项目级合作或商务咨询可联系：[xynrin@icloud.com](mailto:xynrin@icloud.com?subject=%5BZeroth%5D%20Sponsorship)。

---

## 开源协议与致谢

Zeroth 基于 [Apache License 2.0](LICENSE) 协议开源。Copyright 2026 BlackCat.

感谢以下优秀项目带来的灵感与基础能力支持：

- [litemiyu](https://github.com/miyu-agent/litemiyu) —— 提供了低内存占用的启发。
- [ratatui](https://ratatui.rs) 与 [crossterm](https://github.com/crossterm-rs/crossterm) —— 提供了坚实的终端 UI 基础。

第三方依赖许可证与署名详情见 [THIRD_PARTY.md](THIRD_PARTY.md)。
