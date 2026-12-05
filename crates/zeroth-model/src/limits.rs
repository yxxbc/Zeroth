//! Shared numeric limits that a frontend, the provider gateway and the
//! retry policy all quote (`docs/architecture/workspace-crates.md`).

/// provider 请求失败时的默认重试次数。`/settings` 行从这里开始，
/// gateway 最多重试到这个次数。
pub const MAX_RETRIES: u32 = 3;

/// agent 循环对单回合工具轮数的兜底 —— `/settings` 提供的
/// **Max tool calls** 上限之一。
pub const MAX_TOOL_ITERATIONS: usize = 20;

/// Chat Completions / Responses 请求在模型没有给出更小上限时使用的输出上限。
/// 模型声明的 `max_output` 是上界，不是目标值：向网关请求 384K 会让它为一个
/// 永远用不到的回复预留（甚至拒绝）额度。16K 既给长文件写入留出空间，
/// 又不会超过小账户的预算。见 `experiments/provider-matrix/report.md`。
pub const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 16_000;
