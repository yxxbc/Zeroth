# 提示缓存：让重复的前缀只付一次

一次 agentic 回合里，请求的绝大部分是**每轮都不变的前缀**：系统提示词、工具
schema、已经发生的对话。各家缓冲方式不同，本仓库分两类处理（
`crates/zeroth-providers/src/cache.rs`）：

## 两类世界

| 类型 | 谁 | 怎么缓冲 |
| --- | --- | --- |
| **隐式** | OpenAI、DeepSeek、Grok、Gemini 2.5、Venice 转发的 Claude | 提供方自己按重复前缀缓存，请求里不需要任何东西 |
| **显式** | Anthropic，以及经 OpenRouter 风格聚合器访问的 Qwen | 只缓存**以带 `cache_control: {"type":"ephemeral"}` 的文本块结尾**的那一段 |

`needs_cache_breakpoints` 按模型 id 分类：OpenRouter 命名空间里的 `anthropic/…`、
`qwen/…` 及其 `~vendor/model-latest` 别名属于显式世界；其余（含 Venice 的裸
`claude-*`——它已经自带标记，再加可能超过四个）**原样不动**。漏分类的代价是每一轮
都付全价，所以别名也要认得。

## 三个断点

`apply_cache_breakpoints` 在**这一轮自己的**消息副本上放至多三个标记
（Anthropic 的上限是四个，硬上限 `MAX_BREAKPOINTS`）：

1. **系统消息**——最长、最稳定的前缀（人设 + 环境），每个请求共享；
2. **最后一条可缓存的宿主消息**——随对话向前走的断点：每个 agentic 轮把它之前
   的全部写进缓存，下一轮整段读回；
3. **上一轮请求的前沿**——最新一条助手回合之前的最后一条可缓存消息（可能是一条
   **工具结果**而不是用户消息）。保留这个边界，提供方即使在新后缀超出有界回看时，
   也能找到上一次的写入。

放置细节：

- 纯字符串内容变成单文本块数组（只有数组形状能带标记）；数组落在**最后一个非空
  文本块**上；图片块永不带标记，其字节是共享的，不复制进请求树。
- 空内容跳过（空的带标记文本块会被拒绝）。
- 先清掉已有标记再放，同一份副本准备两次是幂等的。
- 会话内另发一个**缓存亲和键**（`prompt_cache_key`，OpenRouter 读作 `session_id`），
  让同一会话的请求命中同一份热缓存（`crates/zeroth-providers/src/openai.rs`、
  `config.rs` 的 `cache_key`）。

## 看得见的证据

用量帧里 `cached` 是这一部分：OpenAI 的 `prompt_tokens_details.cached_tokens`、
DeepSeek 顶层的 `prompt_cache_hit_tokens`、Kimi 的顶层 `cached_tokens`、以及
Venice/Anthropic 形状的 `cache_read_input_tokens`（`crates/zeroth-model/src/events.rs`
的 `TokenUsage`）。它流进：

- 页脚 gauge 与 `/context` 的 **Cache hit** 表（`docs/architecture/context-usage.md`）；
- 回合摘要里 `↑` 的统计（缓存读算进输入，但要能分出来）；
- `UsageLedger` 的累计（**Since launch** / **This agent** 行）。

实测（记录在 `cache.rs` 的模块注释里）：在 OpenRouter 的 Anthropic 路由上，带断点
的第二个请求整段前缀从缓存读取，输入价格约为原来的十分之一。

## 缓存省的不是上传

无状态接口每次都要**把整份上下文发上去**，prompt cache 只省模型侧的 prefill。
一次几十万 token 的会话，请求体可能有几 MB；在 2 Mbit/s 的上行上就是好几秒的
"没反应"，与缓存命中率无关（实测命中 99% 仍然如此）。控制请求体积的办法见
`docs/providers/request-size.md`（按轮次分层折叠老工具输出）。

## 一条容易踩的线

标记只加在**为本次请求克隆出来的消息**上，不写回历史：缓存标记是请求属性，不是
对话内容。写回历史会让采集下来的 `HistoryItem` 带上提供方的私有字段，并在下一次
换了模型时变成无效标记。

## 测试对应

`crates/zeroth-providers/src/cache.rs`：

- 分类：`namespaced_anthropic_and_qwen_need_markers`、
  `latest_aliases_are_classified_like_their_vendor`、`implicit_caching_ids_are_left_alone`。
- 放置：`system_and_frontier_are_marked_in_between_left_plain`、
  `the_third_marker_lands_on_the_previous_user_turn`、
  `a_long_conversation_never_exceeds_three_markers`、
  `a_tool_result_frontier_is_marked_but_empty_tool_call_content_is_not`、
  `an_empty_trailing_assistant_falls_back_to_the_last_user_message`、
  `a_parts_message_takes_the_marker_on_its_last_text_part`。

用量解析：`crates/zeroth-providers/src/anthropic.rs`
（`a_delta_that_repeats_the_input_side_without_the_cache_keys_keeps_them` 等）。
