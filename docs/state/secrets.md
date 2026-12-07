# 机密：能写，读不到

用户的凭据存成**机密**：一个名字、一个值、可选一行说明。模型在
`<system-reminder>` 里只看到名字与说明，需要凭据时在工具参数里写
`<secret:NAME>`；执行器在工具运行**之前**换成真值，在工具回报**之后**再换回
占位符。于是值只存在于三处：仅属主可读的 `secrets.json`、内存里共享的
`SecretRegistry`、以及那一次需要它的工具调用参数——绝不进入消息、单元格、
rollout 或下一次请求。实现：`crates/zeroth-model/src/secrets.rs`（纯逻辑）、
`src/tui/secrets.rs`（文件）、`crates/zeroth-kernel/src/secret_exec.rs`（执行接缝）。

## 名字与值

- **名字**形如环境变量：`[A-Z_][A-Z0-9_]*`，至多 64 字符。表单逐键归一化——
  敲 `root password`、`root-password`、`root.password` 都得到 `ROOT_PASSWORD`，
  非法字符被丢弃。
- **值**首尾空白会被 trim，至少 4 个字符（`MIN_SECRET_VALUE_CHARS`）。这不是
  美观：脱敏会把输出里**每一处精确出现的值**换掉，一两个字符的值会把普通输出
  撕碎（每个 `a`、每个 `12`），却什么也藏不住。
- 编辑时**保留原值**（表单不必重填）；改名视为删除旧名 + 新建。
- 值在内存里是 `SecretValue`：`Debug` 只说 `<redacted>`，没有 `Display`，唯一的
  读取方法是 `expose`，调用方只有展开逻辑与文件写入。

## 展开：谁拿得到真值

`expands_placeholders` 只对**动手**的工具为真：`bash` 家族（含 `bashsend`、
会话工具）、`read`、`write`、`edit`。参数要展示给人或交给另一个模型的工具——
`agent`、`askuserquestion`、`skill`、任务工具——**永不展开**，否则值会跑到屏幕上
或另一个上下文里。

展开作用于 JSON 参数里的每个字符串值（键不动），按解析结果判断（`<` 会被
JSON 转义成 `\u003c`，字面搜索会错过）。出现一个**未存**的机密名时，整个调用被
拒绝并列出未知名字——不运行、不猜。已经被插进去的值不会再展开一次（不会级联）。

## 脱敏：值怎么换回去

- 扫描是贪心左到右：同一位置能对齐的**最长值**胜出；命中的每一处换成
  `<secret:NAME>`。值里含占位符形式也不会被反向往回替换。
- 长度 ≥12 的值还允许中间夹**一个换行**再匹配：工具会话是 120 列宽，终端会把
  JWT 折行，被拆开的值仍必须藏住。更短的值只做精确匹配（`12\n34` 是普通输出，
  不是折行的 PIN）。
- 流式输出用 `StreamRedactor`：一片一片喂，可能开始一个值的尾巴先**扣住**，等
  下一片证明它是不是真值；`finish` 放行剩下的。
- 被**截断**的输出用 `redact_cut_tail`：切在值中间会留下前半段，整值匹配抓不到，
  于是 ≥4 字符的尾部片段也遮成该值的占位符。
- 用户自己敲的占位符算“已知引用”，不算“被替换的值”，所以发送后的提示只点名
  真正被遮掉的机密（`masked_notice`）。

## 文件

`{config_home}/secrets.json`，每次改动是一次读-改-写（进程级锁；先写一个已
`fsync` 的临时文件再改名覆盖，任一步失败旧文件都完好；临时文件一创建就是 `0600`，
写入会穿过软链接，dotfiles 仓库链接进来的存储仍留在原处）。读不懂的文件**拒绝
加载/拒绝覆盖**并在启动时报告，而不是当成空——把它当空会静默抹掉用户的凭据。

## 界面

`/secrets` 页列出每条机密的**名字与说明**（值永远不显示，编辑时留空表示保留），
支持新增、编辑、改名、删除。模型看不到值，用户也看不到值——只有“存在”与“可用”。

## 测试对应

`crates/zeroth-model/src/secrets.rs`：

- 名字与值：`typed_names_normalize_to_environment_variable_shape`、
  `names_follow_the_variable_grammar`、`values_must_be_long_enough_to_redact_safely`、
  `every_error_reads_as_a_complete_sentence`。
- 草稿：`a_new_secret_needs_a_free_name_and_a_value`、
  `an_edit_may_keep_its_value_and_its_own_name`、
  `applying_drafts_adds_edits_renames_and_trims`、`metas_carry_everything_but_the_value`。
- 展开与脱敏：`expansion_swaps_known_placeholders_for_their_values`、
  `an_inserted_value_is_never_expanded_again`、`redaction_swaps_every_value_for_its_placeholder`、
  `redaction_prefers_the_longer_value_at_a_position`、
  `a_long_value_is_caught_across_a_terminals_row_break`、
  `a_short_value_only_matches_exactly`、`a_cut_tail_masks_the_piece_of_a_value_left_behind`、
  `expansion_then_redaction_round_trips`。
- 送达：`a_redacted_message_redacts_to_itself`、
  `a_typed_command_redacts_then_expands_back_to_itself`。

端到端：`scripts/smoke/phases/126-secrets.sh`；权限门的 `secret_exec` 往返见
`tests/live_secrets.rs`（`#[ignore]`，需要真钥匙）。
