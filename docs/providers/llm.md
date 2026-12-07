# 供应商与模型：专属行为放在哪里，怎么加新的

状态：**现状 + 扩展约定**。这一页要回答一件事：当某个供应商需要一点别人不需要的
行为时，代码把它放在哪、下一个供应商该怎么接。

## 一份配置就是一个供应商

`providers.toml` 里每个 `[providers.<id>]` 是一行：

```toml
[providers.deepseek]
name = "DeepSeek"
api_key_env = "DEEPSEEK_API_KEY"

[providers.deepseek.kwargs]
api_base = "https://api.deepseek.com"
```

- `api_base` 决定终点（`/chat/completions`、`/messages`、`/responses` 由 `WireApi`
  再分）；
- `kwargs` 原样合并进请求体（例如 `venice_parameters`），所以"这家要一个额外字段"
  通常**不需要改代码**；
- 密钥从 `api_key_env` 指的变量读，缺了就报那句"还没有配置模型"
  （`crates/zeroth-state/src/i18n.rs`）。

用户自己的 `~/.zeroth/providers.toml` 覆盖在出厂表之上：同名 id 改字段，新 id 追加。

## 三种"专属"分别住在哪

| 专属的东西 | 位置 | 例子 |
| --- | --- | --- |
| 请求体的形状 | `body.rs`、`openai/`、`anthropic.rs`、`responses.rs` | Anthropic 的 `messages` 与它的 `system` 数组 |
| 事件流的读法 | 同上 | SSE 帧、`output_item.done`、reasoning delta |
| 拒绝的解释 | `advice.rs` | Anthropic 的额度用尽、Cline 的 key 无效 |
| 模型目录与能力 | `models.rs` | 上下文长度、是否支持图片/推理 |
| 重试与退避 | `retry.rs` | 408/429/5xx 可重试 |

判据很简单：**只看 `api_base`/`wire`，不看 id。** 没有 "if provider == deepseek"
这种分支——按 id 分叉会让"换个 id 指向同一个地址"立刻失效，也会让新增供应商必须
改一处谁都不想去碰的 match。

## 加一个新供应商：清单

1. **先试零代码**：只加一条 `[providers.x]`，用 `kwargs` 补它的额外字段。多半到此
   为止。
2. **它说的是 OpenAI 的方言** → 什么都不用改（`openai.rs`）。
3. **它是 Anthropic 的 Messages 方言** → `wire = "anthropic"`（`anthropic.rs`）。
4. **它有自己的响应对象（Responses 风格）** → `wire = "responses"`（`responses.rs`）；
   Ollama 的原生 `/api/chat` 是第三个变体（`wire = "ollama"`，NDJSON、对象参数、
   `options.num_ctx`）。
5. **它的拒绝需要一句人话** → 在 `advice.rs` 加一个"按 host 判断"的入口。按 host，
   不按 id —— 参见 `is_cline_base`。
6. **它的模型目录要单独拉** → `models.rs` 的拉取路径；模型条目的能力字段（`vision`、
   `reasoning`、`context_length`）由目录给出，代码只在缺失时用保守默认值。
7. **它真的需要一个新的线格式** → 那是新文件 `wire_x.rs` + `WireApi` 的一个变体
   （现有四个：Chat Completions、Responses、Anthropic、Ollama），而不是在现有几个
   里加 `if`。

每一步都要有对应测试：`body.rs`/`openai/tests.rs` 有请求体断言，`advice.rs` 有按
host 的用例，`models.rs` 有目录解析用例。

## 模型维度的专属

同一个供应商下不同模型也有差别：推理字段的名字（`reasoning_effort` /
`thinking.budget_tokens` / `reasoning.effort`）、是否支持图片、上下文窗口。这些都在
`reasoning.rs`、`thinking.rs`、`models.rs` 里**按模型条目**表达，而不是按供应商。

## 还没做的（明说）

- 目录缓存没有过期策略：一份拉下来的模型表会一直用到进程结束。
- `advice.rs` 目前只有两个供应商；新加一个要同时加语言键（`i18n`）。
- 没有"插件式"的动态注册：新增线格式仍然要改代码、重新编译。

## 约定一句话

**专属行为按"它说的话长什么样"分派，不按"它是谁"分派。** 下一个供应商接进来时，
先问它的 `api_base` 与 `wire` 是什么；如果两者都不需要新代码，那就一行 `toml`。
