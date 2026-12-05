//! 事件的匹配串会选中哪些处理器（`docs/tools/hooks.md`）。
//!
//! 两份参考实现共用同一套规则，这里也照办：字段缺省、空串、`*` 匹配一切；
//! 若匹配串的每个字符都落在 `[A-Za-z0-9_|]` 里，就走**快速路径**——按 `|`
//! 切开、逐项做精确相等比较，完全不编译正则；其余情况一律当正则处理。
//!
//! 快速路径不是我们自创的优化，而是契约本身：精确相等意味着 `bash` 故意
//! **不**匹配假想中的 `bashoutput`，而子串或前缀规则会匹配上。

use crate::tool_names;

/// `matcher` 是否选中 `query`？
///
/// `None`（字段缺省）、空串与 `*` 都匹配一切。本意是正则却编译失败的匹配串
/// 什么都不匹配——调用方用 [`invalid_regex`] 识别这种情况并给出警告。
#[must_use]
pub fn matches(matcher: Option<&str>, query: &str) -> bool {
    match constraint(matcher) {
        // 没有约束：全部放行。
        None => true,
        // 快速路径不做 trim：该字符类本身不含空白，所以切出来的每一项都不可
        // 能带空格。正因如此 `"write | edit"` 根本不算“或”表达式——它落在
        // 字符类之外，会按正则编译，两份参考实现与这里一致。
        Some(pattern) if is_plain_alternation(pattern) => {
            pattern.split('|').any(|alternative| alternative == query)
        }
        Some(pattern) => regex::Regex::new(pattern).is_ok_and(|re| re.is_match(query)),
    }
}

/// `matcher` 是否是编译不通过的正则？
///
/// 选中流程会对这种匹配串发出警告，而不是让一个笔误悄悄关掉用户以为还在
/// 生效的守卫。
#[must_use]
pub fn invalid_regex(matcher: Option<&str>) -> bool {
    match constraint(matcher) {
        Some(pattern) if !is_plain_alternation(pattern) => regex::Regex::new(pattern).is_err(),
        _ => false,
    }
}

/// 本项目工具名在 Claude Code 里的写法。
///
/// 这样一份照着参考实现写的配置（`"matcher": "Bash"`，现实中远远最常见的
/// hook 配置）在这里也能选中同一个工具。Claude Code 自己也会在 matcher 上
/// 归一化旧别名（`Task` → 它的代理工具），这就是先例：别名是**第二个精确
/// 名字**，绝不是前缀或大小写折叠规则。`Task` 对应我们的 `agent`，因为两者
/// 都是启动子代理的工具。
#[must_use]
pub fn claude_code_alias(tool: &str) -> Option<&'static str> {
    /// 别名表；查找顺序即声明顺序。
    const ALIASES: &[(&str, &str)] = &[
        ("bash", "Bash"),
        ("read", "Read"),
        ("write", "Write"),
        ("edit", "Edit"),
        ("agent", "Task"),
        ("askuserquestion", "AskUserQuestion"),
        ("skill", "Skill"),
        // 没有可借用的参考工具：单元格标题显示的名字就是用户写的名字
        // （docs/tools/bash-tools.md）。
        (tool_names::BASH_SEND_TOOL, tool_names::BASH_SEND_DISPLAY),
        (tool_names::BASH_WAIT_TOOL, tool_names::BASH_WAIT_DISPLAY),
        (tool_names::BASH_KILL_TOOL, tool_names::BASH_KILL_DISPLAY),
        (tool_names::BASH_LIST_TOOL, tool_names::BASH_LIST_DISPLAY),
        (
            tool_names::BASH_SESSION_TOOL_NAME,
            tool_names::BASH_SESSION_TOOL_DISPLAY,
        ),
        // 代理的配套工具同理（docs/agents/agent-tools.md）。
        (tool_names::AGENT_SEND_TOOL, tool_names::AGENT_SEND_DISPLAY),
        (
            tool_names::AGENT_OUTPUT_TOOL,
            tool_names::AGENT_OUTPUT_DISPLAY,
        ),
        (tool_names::AGENT_KILL_TOOL, tool_names::AGENT_KILL_DISPLAY),
        (tool_names::AGENT_LIST_TOOL, tool_names::AGENT_LIST_DISPLAY),
    ];

    ALIASES
        .iter()
        .find(|(wire, _)| *wire == tool)
        .map(|&(_, alias)| alias)
}

/// 匹配串真正用来约束的模式。
///
/// “匹配一切”的三种写法（缺省、空串、`*`）返回 `None`；其余原样返回，
/// **不做 trim**。这既是 [`matches`](fn@matches) 选中的唯一依据，也是 hook
/// 的信任标识所记录的内容（`docs/state/config-review.md`）：` Bash` 一个工具
/// 都匹配不到，而 `Bash` 会命中每次 bash 调用，二者绝不能读成同一个 hook。
#[must_use]
pub fn constraint(matcher: Option<&str>) -> Option<&str> {
    matcher.filter(|pattern| !pattern.is_empty() && *pattern != "*")
}

/// 非正则快速路径的字符类，照抄两份参考实现的 `/^[a-zA-Z0-9_|]+$/`：
/// 要么是一个普通名字，要么是用 `|` 分隔的若干普通名字。
fn is_plain_alternation(pattern: &str) -> bool {
    !pattern.is_empty()
        && pattern
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'|')
}

#[cfg(test)]
mod tests {
    use super::{claude_code_alias, constraint, invalid_regex, matches};

    /// “匹配一切”的三种写法。
    const MATCH_ALL: [Option<&str>; 3] = [None, Some(""), Some("*")];

    #[test]
    fn an_absent_empty_or_star_matcher_matches_everything() {
        for matcher in MATCH_ALL {
            for query in ["bash", "anything"] {
                assert!(matches(matcher, query), "{matcher:?} 应当匹配 {query}");
            }
        }
    }

    #[test]
    fn a_constraint_is_the_pattern_untrimmed_or_none_for_every() {
        // 信任标识记录的就是它：三种“匹配一切”的写法都不构成约束；任何真实
        // 模式都原样保留——多一个空格就会变成另一种正则。
        for matcher in MATCH_ALL {
            assert_eq!(constraint(matcher), None, "{matcher:?}");
        }
        for pattern in ["Bash", " Bash", " "] {
            assert_eq!(constraint(Some(pattern)), Some(pattern));
        }
        assert!(!matches(Some(" Bash"), "Bash"));
    }

    #[test]
    fn a_plain_name_matches_exactly_and_not_by_prefix() {
        assert!(matches(Some("bash"), "bash"));
        // 精确相等的要点：更长的工具名不会被命中。
        for query in ["bashoutput", "ba", "write"] {
            assert!(!matches(Some("bash"), query), "{query}");
        }
    }

    #[test]
    fn pipe_alternation_matches_each_alternative_exactly() {
        let matcher = Some("write|edit");
        for query in ["write", "edit"] {
            assert!(matches(matcher, query), "{query}");
        }
        for query in ["bash", "writeedit"] {
            assert!(!matches(matcher, query), "{query}");
        }
    }

    #[test]
    fn anything_outside_the_fast_path_class_compiles_as_a_regex() {
        // `^…$` 是 Claude Code 最常见的写法，必须能用。
        assert!(matches(Some("^bash$"), "bash"));
        assert!(!matches(Some("^bash$"), "xbash"));
        assert!(matches(Some("^(write|edit)$"), "write"));
        assert!(matches(Some("bash.*"), "bashoutput"));
    }

    #[test]
    fn a_matcher_with_a_space_is_a_regex_not_an_alternation() {
        // 空格不在快速路径字符类里，于是它按正则处理——而未加锚点的正则就是
        // 子串搜索。
        assert!(matches(Some("write edit"), "a write edit b"));
    }

    #[test]
    fn an_uncompilable_regex_matches_nothing_and_is_reported() {
        assert!(!matches(Some("["), "bash"));
        assert!(invalid_regex(Some("[")));
    }

    #[test]
    fn valid_patterns_are_never_reported_as_invalid() {
        for matcher in [
            None,
            Some(""),
            Some("*"),
            Some("bash"),
            Some("^bash$"),
            Some("write|edit"),
        ] {
            assert!(!invalid_regex(matcher), "{matcher:?} 是合法的");
        }
    }

    #[test]
    fn claude_code_spellings_resolve_to_the_same_tools() {
        let expected = [
            ("bash", "Bash"),
            ("read", "Read"),
            ("write", "Write"),
            ("edit", "Edit"),
            ("agent", "Task"),
            ("askuserquestion", "AskUserQuestion"),
            ("skill", "Skill"),
            ("bashsend", "BashSend"),
            ("bashwait", "BashWait"),
            ("bashkill", "BashKill"),
            ("bashlist", "BashList"),
            ("bash_session", "BashSession"),
            ("agentsend", "AgentSend"),
            ("agentoutput", "AgentOutput"),
            ("agentkill", "AgentKill"),
            ("agentlist", "AgentList"),
        ];
        for (tool, alias) in expected {
            assert_eq!(claude_code_alias(tool), Some(alias), "{tool}");
        }
        for tool in ["Bash", "unknown", ""] {
            assert_eq!(claude_code_alias(tool), None, "{tool}");
        }
    }
}
