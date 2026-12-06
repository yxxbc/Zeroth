<div align="center">

<img src="assets/logo.png" alt="Zeroth" width="76" />

# Zeroth

**终端里的 AI 编程助手** —— 读代码、改文件、跑命令、验结果。

<p>
  <a href="https://github.com/yxxbc/Zeroth/actions/workflows/ci.yml"><img src="https://github.com/yxxbc/Zeroth/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-A6E3A1?style=flat-square&labelColor=181825" alt="License: Apache 2.0"></a>
  <a href="#安装"><img src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS-89B4FA?style=flat-square&labelColor=181825" alt="Platforms: Linux and macOS"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/rust-1.100.1-F5A97F?style=flat-square&logo=rust&logoColor=white&labelColor=181825" alt="Rust"></a>
  <a href="https://github.com/yxxbc/Zeroth/releases"><img src="https://img.shields.io/badge/Version-0.0.0--dev-89DCEB?style=flat-square&labelColor=181825" alt="Version: 0.0.0-dev"></a>
</p>

<p>
  <a href="https://zeroth.yxxbc.bid">官网</a> &nbsp;·&nbsp;
  <a href="#安装">安装</a> &nbsp;·&nbsp;
  <a href="#快捷键">快捷键</a> &nbsp;·&nbsp;
  <a href="#赞助">赞助</a>
</p>

</div>

## 安装

```bash
curl -fsSL https://zeroth.yxxbc.bid/install.sh | sh
```


<img src="assets/web/shots/demo.gif" alt="Zeroth 演示：工具调用、子代理、Web 搜索" width="100%" />

启动后三步：

1. **`/login`** 接入提供商或本地模型 —— 没有密钥也能进离线演示模式，界面可以直接体验。
2. **`/model`** 选模型。
3. 用一句话说清任务，确认权限提示，跟着输出看结果。

凭证与会话记录在 `~/.zeroth/`，不写进代码仓库。

## 它是什么

一个用 Rust 写的终端 agent。默认把每一步都摊开：读了哪个文件、改了什么、命令输出了什么。想介入随时介入，不想管就让它跑完。

- **看得见** —— 命令输出实时流式，代码变更带语法高亮与字符级 diff，多步任务附实时清单。
- **管得住** —— 四档权限模式，执行前可预览，可按会话放行。`Enter` 纠偏，`Esc` 中断，`Esc Esc` 回退到任意历史消息。
- **不锁模型** —— 云端 API、本地模型、任意 OpenAI 兼容端点都能接。
- **可扩展** —— Subagents、Skills、Hooks，以及 `AGENTS.md` 项目规范。
- **轻** —— 单个二进制，空闲时零 CPU、内存约 3 MB。

> **Why "Zeroth"?**  
> 在计算机里，起点不是 `1`，而是 `0`；在物理学里，比第一定律更晚被写下、却比一切定律更底层的公理，被称为“第零定律”。  
> **Zeroth** 诞生于一次彻底的归零。我们放弃了在既有图纸上修修补补的惯性，把历史包袱、臃肿抽象和多余的遥测一并清零，从第 `0` 行代码开始重新构建二十余个独立模块——只为让终端里的 Agent 回到最本真的状态：极轻、极静、空闲如零，且从第一行起便完全属于自己。

## 模型接入

`/login` 接入，`/model` 切换；底栏显示当前模型、思考档位与上下文占用。

| 类型 | 提供商 |
| --- | --- |
| 云端 API | DeepSeek、OpenRouter、Anthropic、Cline、OpenCode Go、Ollama Cloud |
| 本地模型 | Ollama、LM Studio、llama.cpp |
| 自定义 | 任意 OpenAI 兼容服务 |

视觉模型自动识别图片输入，支持 Prompt Caching 的服务自动启用缓存，`Ctrl+T` 切换思考深度。

<details>
<summary>接入自定义 OpenAI 兼容提供商</summary>

在 `~/.zeroth/providers.toml` 追加（与内置列表合并，不覆盖）：

```toml
[providers.groq]
name = "Groq"
api_key_url = "https://console.groq.com/keys"

[providers.groq.kwargs]
api_base = "https://api.groq.com/openai/v1"
```

保存后在应用内 `/login` 与 `/model` 即可生效，无需重启。

</details>

## 快捷键

| 想做什么 | 怎么做 | | 想做什么 | 怎么做 |
| --- | --- | --- | --- | --- |
| 浏览命令 | `/` | | 中断当前轮次 | `Esc` |
| 查看快捷键 | `?` | | 回退到历史消息 | `Esc Esc` |
| 引用文件 | `@` | | 切换权限模式 | `Shift+Tab` |
| 引用 Skill | `$` | | 展开完整对话 | `Ctrl+O` |
| 执行 Shell | `!` | | 查看上下文占用 | `Ctrl+D` |
| 运行中纠偏 | `Enter` | | 切换思考深度 | `Ctrl+T` |
| 把追问排队 | `Tab` | | 粘贴图片 | `Ctrl+V` |
| 搜索输入历史 | `Ctrl+R` | | 切到后台运行 | `Ctrl+B` |

更细的说明直接在对话里问 —— 内置的 `zeroth-project` 技能会结合当前构建回答。

## 无界面模式

适合脚本、定时任务与 CI：

```bash
zeroth -p "解释这个报错并给出修复建议"
git diff origin/main | zeroth -p --output-format json "审查这个改动"
```

`--output-format` 支持 `text`、`json`、`stream-json`；`--max-turns` 限制轮数，`--verbose` 输出运行日志。完整参数见 `zeroth --help`。

## 更新与版本渠道

```bash
zeroth update              # 跟随当前构建所在的渠道
zeroth update --channel rc # 显式切到预览版
```

版本号只有三种形态，`zeroth update` 认的就是它们：

| 渠道 | 版本形态 | 含义 |
| --- | --- | --- |
| `latest` | `0.4.2` | 正式版，默认 |
| `rc` | `0.4.2-rc.1` | 预览版，候选发布 |
| `dev` | `0.4.2-dev.20261205.1` | 开发版，两轮之间 |

`latest` 只升正式版，不会跳进预发布；`rc` 与 `dev` 也会收正式版。环境变量
`ZEROTH_UPDATE_CHANNEL` 可覆盖，`ZEROTH_UPDATE_CHECK=0` 关闭检查。

<details>
<summary>从源码构建</summary>

需要 [rustup](https://rustup.rs) 与 C 编译器：

```bash
git clone https://github.com/yxxbc/Zeroth.git
cd Zeroth
cargo install --path .
```

</details>

## 赞助

永久免费、开源，无广告、无遥测。想支持的话：

- **[爱发电](https://afdian.com/a/xynrin)** —— 单次或按月。
- **微信** —— 扫码，或应用内 `/donate` 复制各链地址。
- **商务合作** —— [xynrin@icloud.com](mailto:xynrin@icloud.com?subject=%5BZeroth%5D%20Sponsorship)。

<table>
  <tr>
    <td align="center" width="200">
      <img src="assets/wechat-donate.jpg" alt="微信赞赏码" width="160" /><br />
      <sub>微信扫码支持</sub>
    </td>
  </tr>
</table>

## 协议

[Apache License 2.0](LICENSE)，Copyright 2026 BlackCat。

感谢 [litemiyu](https://github.com/miyu-agent/litemiyu) 在低内存设计上的启发，以及 [ratatui](https://ratatui.rs) 与 [crossterm](https://github.com/crossterm-rs/crossterm) 提供的终端 UI 基础。

第三方依赖的许可证与署名见 [THIRD_PARTY.md](THIRD_PARTY.md)。
