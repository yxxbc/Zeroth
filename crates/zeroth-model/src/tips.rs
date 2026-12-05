//! 旋转提示（`docs/ui/tips.md`）：轮次跑了几秒之后，状态行下方挂出的那行
//! 灰色 `⎿  Tip: …`，也就是 Claude Code 的 spinner tip。
//!
//! 这里是纯逻辑部分：提示词取自哪份目录、一轮的提示何时出现又何时换下
//! （[`tip_slot`]），以及按用户保存的 `tips.json`——它记住 **Show tips**
//! 开关，还有目录走到哪儿了（[`TipsFile`]）。真正走目录的是 `App`
//! （`App::set_status_times`）；绘制这行的是 `ui::tips`；文件读写在边界层。

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// 一轮要跑多久才浮出提示。答得快的轮次不该闪一下提示——这条是留给真的在
/// 等的用户的——而三秒正是 Ctrl+B 提示已经在等的“几秒钟”
/// （`TOOL_BACKGROUND_HINT_DELAY`，`docs/tools/background.md`），状态条上两条
/// 延迟出现的提示因此保持同一节奏。
pub const TIP_DELAY: Duration = Duration::from_secs(3);

/// 一条提示停留多久才被下一条替换，从它出现的那一刻算起。多数轮次在第一个
/// 时段内就结束了，所以用户看到的多是下一轮换上的新提示；跑得久的 agentic
/// 轮次则每隔几分钟换一条——慢到不会把视线从上方正在流出的回复上拉走
/// （动词本身每 30 秒动一次）。
pub const TIP_ROTATION: Duration = Duration::from_secs(3 * 60);

/// 提示目录，顺序就是行走顺序（`docs/ui/tips.md` *The catalog*）。
///
/// 每条一句话，句末不加句号；每条都点出应用里真实存在的按键、命令或命令行
/// 形式——按键按 `?` 面板的写法（`ctrl+o`、`shift+tab`、`alt+↑`）。顺序上
/// 各类交错，让相邻两条不一样，并且从 `?` 开始，因为这条会带出其余所有按键。
/// 测试要求每条在 80 列内只占一行，且只提调色板里列出的 `/commands`。
///
/// **提示不得解释常驻的界面元素。** `ctrl+o`、`shift+tab` 和 `ctrl+t` 已经在
/// 它们起作用的地方标出来了——折叠脚注、权限标签的邻居、模型旁的思考模式——
/// 再给它们转提示，只是把屏幕上已有的字重复一遍
/// （`docs/ui/redesign.md` §1.12）。提示是给那些用户不知道就不存在的功能的。
pub const TIPS: &[&str] = &[
    "Press ? on an empty prompt to see the keyboard shortcuts",
    "Send a message while the model works to steer it in real time",
    "Run /resume to reopen a past conversation",
    "Type @ to insert a file path from this directory",
    "Run /compact to summarize the conversation and free up context",
    "Start a message with ! to run a shell command yourself",
    "Press tab while the model works to queue a follow-up turn",
    "Run zeroth --continue to resume the last session here",
    "Ask for a task list on bigger jobs to track progress right here",
    "Press ctrl+v to paste an image from the clipboard",
    "Run /init to write an AGENTS.md guide for this project",
    "Press ctrl+b to move a running command to the background",
    "Type $ to mention a skill and have the model load it",
    "Double-tap esc on an empty prompt to rewind and edit a message",
    "Run /diff to review this repository's Git changes",
    "Press shift+enter or ctrl+j to start a new line",
    "Turn on Checkpoints in /settings so a rewind restores files too",
    "Press ctrl+r to search the messages you have sent before",
    "Ask the model to write a skill for a workflow you repeat",
    "Press ctrl+d to see the exact context the model receives",
    "Run /copy to copy the last reply, or /export for the whole chat",
    "Press alt+↑ to pull your last queued message back to edit it",
    "Run /model to switch models, or /login to add a provider",
    "Start a session with a prompt: zeroth \"fix the failing test\"",
    "Run /theme to change the colour theme",
    "Press ↑ on an empty prompt to recall a message you sent before",
    "Define your own subagent types in .zeroth/agents/<name>.md",
    "Run /spinner to restyle the spinner above this tip",
    "Run /skills to turn individual skills on or off",
    "Run /hooks to browse configured lifecycle hooks",
    "Run zeroth update to install the latest release",
    "Run /settings to change retries, temperature, tools and more",
];

/// 配置目录下这个文件的名字：`{config_home}/tips.json`——和 `update.json`
/// 一样，是**按用户**的独立文件（`docs/state/per-directory-state.md`）。
pub const TIPS_FILE_NAME: &str = "tips.json";

/// 为一次运行给 **Show tips** 行播下初值（`0`/`false`/`no`/`off` 表示关，
/// 与所有 `ZEROTH_*` 开关同一套语法）——从不写回文件。冒烟测试用它关掉提示，
/// 好让某个把轮次拖过延迟的阶段看到它断言的那条状态条。
pub const TIPS_ENV: &str = "ZEROTH_TIPS";

/// 一轮进入 `elapsed` 之后落在第几个提示时段：早于 [`TIP_DELAY`] 是 `None`，
/// 之后第一个 [`TIP_ROTATION`] 内是 `0`，再下一个是 `1`，依此类推。一个时段
/// 显示一条提示（`App::set_status_times` 在它所在时段首次上屏的那一帧画出来）。
#[must_use]
pub fn tip_slot(elapsed: Duration) -> Option<u64> {
    let after = elapsed.checked_sub(TIP_DELAY)?;
    let index = after.as_millis() / TIP_ROTATION.as_millis();
    Some(u64::try_from(index).unwrap_or(u64::MAX))
}

/// 目录中 `index` 位置的那条，**会绕回**——这样一份针对更长目录写下的游标
/// （旧版或新版的 `tips.json`）仍然能落在某条提示上。
#[must_use]
pub fn tip(index: usize) -> &'static str {
    TIPS[index % TIPS.len()]
}

/// `tips.json` 的内容：**Show tips** 开关，加上目录行走到的位置。
///
/// 每次保存都会写出所有字段——这是用户可能打开看的文件——而读入时每个字段
/// 都是可选的（[`Self::parse`] 很宽容），所以残缺的、手改过的或损坏的文件
/// 都读成默认值。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TipsFile {
    /// 用户长期的选择——默认 `true`，直到被关掉（`/settings` → Show tips）。
    /// [`TIPS_ENV`] 能在一次运行里覆盖它，但不改动它。
    pub enabled: bool,
    /// 下一条提示开始时打开的目录下标——行走跨会话延续，因此每条都轮到一遍
    /// 才会重复。使用时对目录长度取模（[`tip`]）。
    pub next: usize,
}

impl Default for TipsFile {
    fn default() -> Self {
        Self {
            enabled: true,
            next: 0,
        }
    }
}

impl TipsFile {
    /// 尽力解析一份 `tips.json` 内容：格式错、为空或类型不对的 JSON 都给出
    /// 默认值——提示开着、从第一条开始——这样坏文件最多让人多看一次重复的
    /// 提示。
    #[must_use]
    pub fn parse(text: &str) -> Self {
        serde_json::from_str(text).unwrap_or_default()
    }

    /// 序列化成便于写回的 pretty JSON——永远写出全部字段。
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn a_tip_waits_a_few_seconds_and_stays_three_minutes() {
        // 设计里点明的两个数字（docs/ui/tips.md）：Ctrl+B 提示的“几秒钟”，
        // 以及用户要求的轮换间隔。
        assert_eq!(TIP_DELAY, Duration::from_secs(3));
        assert_eq!(TIP_ROTATION, Duration::from_secs(3 * 60));
    }

    #[test]
    fn no_slot_is_open_before_the_delay() {
        for before in [Duration::ZERO, TIP_DELAY - MS] {
            assert_eq!(tip_slot(before), None, "{before:?} is too early");
        }
    }

    #[test]
    fn the_first_slot_opens_at_the_delay_and_the_next_one_rotation_later() {
        let cases = [
            (TIP_DELAY, 0),
            (TIP_DELAY + TIP_ROTATION - MS, 0),
            (TIP_DELAY + TIP_ROTATION, 1),
            (TIP_DELAY + TIP_ROTATION * 2 + MS, 2),
        ];
        for (elapsed, slot) in cases {
            assert_eq!(tip_slot(elapsed), Some(slot), "at {elapsed:?}");
        }
    }

    #[test]
    fn a_cursor_past_the_end_of_the_catalog_wraps() {
        // 一份按更长目录写下的 `tips.json` 也必须落到某条提示上，不能 panic。
        let n = TIPS.len();
        assert_eq!(tip(0), TIPS[0]);
        assert_eq!(tip(n), TIPS[0]);
        assert_eq!(tip(n * 3 + 1), TIPS[1]);
    }

    #[test]
    fn the_walk_opens_on_the_tip_that_leads_to_the_others() {
        // `?` 会列出所有按键——初次使用的用户最该先看到这条提示
        // （docs/ui/tips.md *The catalog*）。
        assert!(TIPS[0].contains("?"), "{}", TIPS[0]);
    }

    #[test]
    fn the_catalog_has_no_blank_duplicate_or_full_stopped_tips() {
        assert!(TIPS.len() >= 20, "a catalog worth walking");
        for (i, entry) in TIPS.iter().enumerate() {
            assert_eq!(entry.trim(), *entry, "#{i} carries stray whitespace");
            assert!(!entry.is_empty(), "#{i} is empty");
            assert!(!entry.ends_with('.'), "#{i} ends in a full stop: {entry}");
            assert!(
                !TIPS[..i].contains(entry),
                "#{i} repeats an earlier tip: {entry}"
            );
        }
    }

    #[test]
    fn the_file_and_the_switch_have_their_documented_names() {
        assert_eq!(TIPS_FILE_NAME, "tips.json");
        assert_eq!(TIPS_ENV, "ZEROTH_TIPS");
    }

    #[test]
    fn a_missing_or_corrupt_tips_file_reads_as_on_from_the_first_tip() {
        let bodies = ["", "not json", "[]", "{\"next\": \"seven\"}"];
        for body in bodies {
            let file = TipsFile::parse(body);
            assert!(file.enabled, "{body:?}");
            assert_eq!(file.next, 0, "{body:?}");
        }
    }

    #[test]
    fn a_partial_tips_file_keeps_the_defaults_it_does_not_name() {
        let only_next = TipsFile::parse(r#"{"next": 5}"#);
        assert_eq!(
            only_next,
            TipsFile {
                enabled: true,
                next: 5
            }
        );
        let only_switch = TipsFile::parse(r#"{"enabled": false}"#);
        assert_eq!(
            only_switch,
            TipsFile {
                enabled: false,
                next: 0
            }
        );
    }

    #[test]
    fn the_tips_file_writes_every_field_and_reads_back_the_same() {
        let saved = TipsFile {
            enabled: false,
            next: 7,
        };
        let json = saved.to_json();
        assert!(json.contains("\"enabled\": false"), "{json}");
        assert!(json.contains("\"next\": 7"), "{json}");
        assert_eq!(TipsFile::parse(&json), saved);
    }
}
