# 不用分词器的 token 估算

客户端不带任何 provider 的词表（OpenAI 的 `o200k_base`、Anthropic 的、Gemini 的
SentencePiece、Llama 的、Qwen 的……十几套），所以任何本地计数都不可能同时对得上
一种以上。这个模块（`crates/zeroth-state/src/tokens.rs`）的做法是：模拟所有 BPE
分词器**共有**的行为给出一个与 provider 无关的估算，再用 provider 自己报的用量
反过来修正它。页脚的 gauge、`/context` 的每一行、自动压缩的阈值与压缩标记记录的
`before`/`after` 都走这一条链。

## 估算：一遍扫描，不分配

`estimate(text)` 的规则，全部由真实分词器的共同行为拟合而来：

| 文本 | 规则 |
| --- | --- |
| 常见词 | 连同前面的空格算一个 token |
| 长词、生僻词 | 前 6 个字母后，每多一个字母 +¼ token |
| 全大写段（`HTTP`） | 约 6 字母一个 |
| 数字 | 三个一组；**数字前的空格自成一个 token** |
| 标点串（`();`、`-->`） | 约 5 字符一个，最少一个 |
| 词首标点 | 多半并进后面的词；`/ . _ - ' @ …` 几乎一定并进去（路径、URL、标识符） |
| 缩进、行尾空格 | 整串算一个 |
| 换行 | 连同中间缩进算一个 |
| 汉字、假名、谚文 | 每个≈0.85 token |
| 西里尔 | 每个 0.3；希腊/亚美尼亚/希伯来/阿拉伯 0.5；印度系、泰、藏、缅…… 0.55 |
| 带变音符的拉丁字母 | 每个另计 0.4（会切开词） |
| emoji | 每个 2.2，序列里的 ZWJ/变体选择符再加 0.6 |
| 随机 base64 串 | 约 1.5 字符一个 token（靠大小写/数字翻转率识别） |

权重以千分之一 token 累加，最后一次性四舍五入，避免逐段舍入的误差放大。空文本
是 0，其余至少 1。曾对 `o200k_base` 与 `cl100k_base` 在代码、工具输出与十六种
语言上拟合：英语、代码、工具输出落在两者几个百分点以内，两边分歧处取中间
（偏向更密的新词表）。

## 校准：从差里学比例

`Calibration` 不学“这份文本多少 token”，而学**比值**：两个样本是两份用量报告
之间“provider 数出的增量 ÷ 估算的增量”。两份报告里都没变的东西（工具 schema、
系统提示词、对话模板的框架）因此互相抵消，剩下的只是这个分词器在这段文本上的
密度。

- 比值 = provider 之和 ÷ 估算之和，大变化权重大；估算累计过 64k token 后老样本
  折半，跟着会话当下的内容走。
- 单个样本过小（<256 token，测不出东西）或比值落在任何分词器都解释不了的
  0.4–2.5 之外，直接丢弃。
- 结果夹在 500–2000‰：现代分词器之间能差到的范围。
- 没学过样本时是 1000‰，`correct` 是恒等。

## 计量：`ContextMeter`

上下文大小始终以 **provider 的 token** 计：

- 一份报告（`measured(tokens, estimate, images)`）把上下文定在 `tokens`，同时
  记下“同一份上下文的 `estimate` 是多少”——这就是**基准**；相邻报告之差用来教
  校准。两份之间图片数变了就不学，因为图片按固定速率估算而 provider 并不这样数。
- 之后**变长**（`reading(estimate)` / `reading_after(added)`）：在基准计数上
  加上折算后的增量估算。估算从来没能看见的那部分（工具 schema、provider 自己的
  框架）因此一直留在计数里。
- **变短或被替换**（压缩、回退、`/clear`、续接会话）：把离开那部分的折算估算
  减掉（饱和，永不为负）。
- 切换模型（`model_changed`）：清空校准与上一份报告——新分词器跟旧比值无关，
  它的第一份报告也不能当上一份的样本；读数继续从基准走，直到它自己报告。

应用层的增量技巧（`crates/zeroth-app/src/app/compact.rs`）：历史**只在尾部增长**
时（同代、中间没有压缩标记），只给新加入的消息估一次，`reading_after(added)`；
否则重新估全部并 `rebase`（把“按新估算算出的读数”当作新基准）。历史签名没变时
`sync_context_used` 只做两个整数比较。

这份没有 token 的词表的代价是：单次估算可能有 ±几成的偏差；用报告学出来的比值
把这个偏差压到几分之一，而 gauge 与阈值因此在会话前几次请求之后就稳定在
provider 的真实数字附近。

## 测试对应

`crates/zeroth-state/src/tokens.rs` 的单元测试按两层：

- 估算规则：`common_words_are_a_token_each`、`numbers_are_a_token_per_three_digits`、
  `the_space_before_a_number_is_a_token_of_its_own`、`cjk_text_is_close_to_a_token_a_character`、
  `a_path_or_identifier_is_not_mistaken_for_a_blob`、`emoji_cost_more_than_letters`、
  `every_kind_of_text_estimates_without_panicking`、`the_estimate_is_deterministic`。
- 与真实词表的偏差：`every_sample_lands_within_a_quarter_of_the_reference_tokenizers`、
  `english_code_and_tool_output_land_within_a_tenth_of_the_tokenizers`。
- 校准与计量：`an_unlearned_calibration_corrects_nothing`、
  `a_provider_denser_than_the_estimate_scales_estimates_up`、
  `a_change_no_tokenizer_explains_teaches_nothing`、
  `a_shrink_takes_its_estimate_away_and_keeps_what_the_estimate_never_saw`、
  `consecutive_frames_teach_the_meter_its_providers_ratio`。
