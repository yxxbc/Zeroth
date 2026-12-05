//! 模型思考模式：能力推断与持久化状态清理。

use super::*;

/// loop 跟踪的模型能力：它的 reasoning 支持（以及 Ctrl+T 循环从哪个
/// 模式开始）、它能否看图、以及它的 context window 有多大。
/// 任意处为 `None` 表示"未知"——启动探测会发现真相，在此之前 loop
/// 保持乐观。
pub(super) type Thinking = (ReasoningSupport, Option<ThinkingMode>);

/// 为已验证的路由丢弃过时的持久化模式或 ladder。当先前获取的
///（更窄的）能力彼此一致时优先采用它们。
pub(super) fn verified_thinking(
    cfg: &ModelConfig,
    saved: Option<Option<Thinking>>,
) -> Option<Thinking> {
    let Some(model) = cfg.known_chat_model() else {
        return saved.flatten();
    };
    let known = model.reasoning();
    match saved {
        None => Some((known, None)),
        Some(None) => None,
        Some(Some((mut support, mode))) => {
            support
                .efforts
                .retain(|effort| known.efforts.contains(effort));
            if support.efforts.is_empty() {
                return None;
            }
            support.can_disable &= known.can_disable;
            let mode = mode.filter(|&mode| support.supports(mode));
            Some((support, mode))
        }
    }
}
