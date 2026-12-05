//! 一次事件里的 hook 都做了什么——会话里 `● Ran 1 Stop hook` 单元格背后的
//! 记录（`docs/tools/hooks.md` *The hook-run cell*）。
//!
//! 这里是纯数据。runner 依据每个处理器的运行结果与解析后的回答把它填好
//! （`crate::llm::hooks::hook_report`），rollout 负责保存，`ui` 则折叠着画在
//! 行内、在 Ctrl+O 里展开。每一行的文字在构造报告时就已确定并原样保留，
//! 所以 `/resume` 重放的是当时看到的记录，而不是今天的措辞——这与拒绝单元格
//! 的规则一致。

use std::borrow::Cow;

/// runner 针对某个 hook 的警告统一以它开头，后面才是标签：
/// `hook ./check.sh failed (exit 1): …`。
const WARNING_PREFIX: &str = "hook ";

/// 出错 hook 的事件名与具体问题之间放什么：`Stop hook error: …`。
const ERROR_MARKER: &str = " hook error: ";

/// 一个事件的全部 hook，以单元格的形式呈现。只在 hook 说过话时才构造：
/// 一场沉默的运行既没有报告，也没有单元格。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookReport {
    /// 运行过 hook 的事件——`Stop`、`SessionStart` 等。
    pub event: String,
    /// 实际运行过的每一个处理器，按运行顺序排列——沉默的也算在内，这样表头
    /// 统计的是“跑了几个”，Ctrl+O 也能逐条列出。
    pub hooks: Vec<RanHook>,
    /// 一路上配置出的问题——匹配串不是合法正则、处理器被跳过等，原样保留，
    /// 各自成行，而不是挂到某个 hook 名下。
    pub warnings: Vec<String>,
}

/// 运行过的一个处理器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RanHook {
    /// 记录里称呼它的命令：第一行，截断后的形式——也就是拒绝时 `Hook:` 行
    /// 给出的标签。
    pub command: String,
    /// 它配置在哪个 `hooks.json` 里，按屏幕上的写法（用户主目录下用 `~`
    /// 开头）；从无文件处读到的配置为 `None`。
    pub config: Option<String>,
    /// 运行了多久，单位毫秒。
    pub millis: u64,
    /// 它说过的、单元格要展示的内容，按发言顺序排列。
    pub said: Vec<HookSaid>,
}

/// hook 说过的一句、且单元格会展示的话，连同它所在行的文字。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookSaid {
    /// `Stop`/`SubagentStop` hook 返回的 `continue: false`——
    /// `Stopped by Stop hook: {reason}`。
    Stopped(String),
    /// 让 agent 继续跑下去的拦截——`Stop hook feedback: {reason}`，即模型
    /// 读到内容的第一行。
    Feedback(String),
    /// 给模型读的上下文：行文字（`Context added by SessionStart hook`）与
    /// hook 追加的正文，后者只有 Ctrl+O 里能看到。
    Context { row: String, text: String },
    /// 一条 `systemMessage`——hook 对用户说的话，逐字保留。
    Message(String),
    /// hook 本身坏了——`Stop hook error: {what broke}`。
    Error(String),
}

/// 一行在折叠单元格里的轻重缓急。
///
/// 折叠时最要紧的排最前：改变本轮走向的、给模型看的、给用户看的，最后才是
/// 出错。声明顺序即排序顺序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Severity {
    /// 中止了本轮。
    TurnChanging,
    /// 给模型的反馈。
    ModelFacing,
    /// 给模型的上下文。
    Contextual,
    /// 给用户的消息。
    UserFacing,
    /// 出了故障。
    Broken,
}

impl HookSaid {
    /// 出错 hook 的一行——`Stop hook error: ./check.sh failed (exit 1): …`，
    /// 也就是 Claude Code 那种点名 hook 的 `Stop hook error:` 行——由解析时
    /// 写下的警告构造。runner 的每条警告都以 `hook {label} …` 开头
    /// （`hooks::hook_label`），所以只去掉那个词、留下标签：折叠单元格不显示
    /// hook 名，行文字才是说明“是哪一个坏了”的地方。其他形状的警告则原样
    /// 接在事件名之后。
    #[must_use]
    pub fn error(event: &str, warning: &str) -> Self {
        let what = warning.strip_prefix(WARNING_PREFIX).unwrap_or(warning);
        Self::Error(format!("{event}{ERROR_MARKER}{what}"))
    }

    /// 这一行的文字。
    #[must_use]
    pub fn row(&self) -> &str {
        match self {
            Self::Stopped(row)
            | Self::Feedback(row)
            | Self::Message(row)
            | Self::Error(row)
            | Self::Context { row, .. } => row,
        }
    }

    /// 这一行是不是在报告 hook 坏了——是则画成红色，并把单元格的圆点也染红。
    #[must_use]
    pub const fn is_error(&self) -> bool {
        matches!(self, Self::Error(_))
    }

    /// 这一行的轻重级别。
    const fn severity(&self) -> Severity {
        match self {
            Self::Stopped(_) => Severity::TurnChanging,
            Self::Feedback(_) => Severity::ModelFacing,
            Self::Context { .. } => Severity::Contextual,
            Self::Message(_) => Severity::UserFacing,
            Self::Error(_) => Severity::Broken,
        }
    }
}

impl RanHook {
    /// 展开视图里，`said` 在本 hook 自己那一行下面该怎么读：点名本 hook 的
    /// 错误行会省去名字，因为上一行已经给过了——`Stop hook error: failed
    /// (exit 1): …` 出现在 `./check.sh (12ms)` 之下——免得说两遍。其余行，
    /// 以及点名别的 hook 的错误行，都按记录原样显示。
    #[must_use]
    pub fn row_under<'a>(&self, said: &'a HookSaid) -> Cow<'a, str> {
        let HookSaid::Error(row) = said else {
            return Cow::Borrowed(said.row());
        };
        let Some((event, rest)) = row.split_once(ERROR_MARKER) else {
            return Cow::Borrowed(row);
        };
        let own_label = rest
            .strip_prefix(self.command.as_str())
            .and_then(|tail| tail.strip_prefix(' '));
        match own_label {
            Some(what) => Cow::Owned(format!("{event}{ERROR_MARKER}{what}")),
            None => Cow::Borrowed(row),
        }
    }
}

impl HookReport {
    /// 只带这份报告的 hook 便签所用的标签——`Stop hook`，所有 hook 便签都
    /// 用它。
    #[must_use]
    pub fn note_label(&self) -> String {
        format!("{} hook", self.event)
    }

    /// 是否有 hook 坏了，或配置出了问题？此时圆点是红的，否则为绿——被拦截
    /// 说明 hook 正常工作。
    #[must_use]
    pub fn failed(&self) -> bool {
        !self.warnings.is_empty() || self.any_hook_broke()
    }

    /// 是否有任何一个 hook 报告了错误。
    fn any_hook_broke(&self) -> bool {
        self.hooks
            .iter()
            .flat_map(|hook| &hook.said)
            .any(HookSaid::is_error)
    }

    /// 折叠单元格里来自各 hook 的行，最要紧的在前——先中止，再是让 agent
    /// 继续的反馈，然后是上下文、消息与错误——同类之间保持各自的运行顺序。
    /// 配置的 [`warnings`](Self::warnings) 排在这些之后。
    #[must_use]
    pub fn collapsed(&self) -> Vec<&HookSaid> {
        let mut rows: Vec<&HookSaid> = self
            .hooks
            .iter()
            .flat_map(|hook| hook.said.iter())
            .collect();
        // 稳定排序：同类 hook 保持运行顺序。
        rows.sort_by_key(|said| said.severity());
        rows
    }

    /// 把 `other`——同一事件的另一次派发，例如会话打开后仍排在队列里的某个
    /// `SessionStart` 来源——并入本报告，接在已有内容之后。
    pub fn absorb(&mut self, other: Self) {
        self.hooks.extend(other.hooks);
        self.warnings.extend(other.warnings);
    }

    /// 对 `Option` 版的 [`absorb`](Self::absorb)：手头有哪些报告，就并成一份。
    #[must_use]
    pub fn joined(first: Option<Self>, second: Option<Self>) -> Option<Self> {
        match (first, second) {
            (Some(mut first), Some(second)) => {
                first.absorb(second);
                Some(first)
            }
            (first, second) => first.or(second),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 一个运行了 12ms、配置在用户级 `hooks.json` 里的处理器。
    fn ran(command: &str, said: Vec<HookSaid>) -> RanHook {
        RanHook {
            command: command.to_string(),
            config: Some("~/.zeroth/hooks.json".to_string()),
            millis: 12,
            said,
        }
    }

    fn report(hooks: Vec<RanHook>) -> HookReport {
        HookReport {
            event: "Stop".to_string(),
            hooks,
            warnings: Vec::new(),
        }
    }

    fn rows_of(report: &HookReport) -> Vec<&str> {
        report.collapsed().into_iter().map(HookSaid::row).collect()
    }

    #[test]
    fn a_hook_note_carrying_a_report_is_labelled_by_its_event() {
        assert_eq!(report(Vec::new()).note_label(), "Stop hook");
    }

    #[test]
    fn every_row_reads_as_its_words() {
        let said = [
            HookSaid::Stopped("Stopped by Stop hook: done".into()),
            HookSaid::Feedback("Stop hook feedback: tests are red".into()),
            HookSaid::Context {
                row: "Context added by SessionStart hook".into(),
                text: "on branch main".into(),
            },
            HookSaid::Message("Formatted 3 files".into()),
            HookSaid::Error("Stop hook error: failed (exit 1): boom".into()),
        ];
        let rows: Vec<&str> = said.iter().map(HookSaid::row).collect();
        assert_eq!(
            rows,
            [
                "Stopped by Stop hook: done",
                "Stop hook feedback: tests are red",
                "Context added by SessionStart hook",
                "Formatted 3 files",
                "Stop hook error: failed (exit 1): boom",
            ]
        );
        // 只有错误行算“坏”。
        let errors: Vec<bool> = said.iter().map(HookSaid::is_error).collect();
        assert_eq!(errors, [false, false, false, false, true]);
    }

    #[test]
    fn a_block_is_a_hook_working_only_an_error_or_a_config_problem_fails() {
        let blocked = report(vec![ran(
            "./check.sh",
            vec![HookSaid::Feedback(
                "Stop hook feedback: commit first".into(),
            )],
        )]);
        assert!(!blocked.failed(), "拦截是 hook 在履行职责");

        let broke = report(vec![
            ran("./notify.sh", Vec::new()),
            ran(
                "./check.sh",
                vec![HookSaid::Error(
                    "Stop hook error: did not run: timed out after 60s".into(),
                )],
            ),
        ]);
        assert!(broke.failed(), "任一 hook 坏掉，单元格就该变红");

        let misconfigured = HookReport {
            warnings: vec!["hooks.json: Stop matcher \"[\" is not a valid regex — skipped".into()],
            ..report(Vec::new())
        };
        assert!(misconfigured.failed(), "配置问题同样算失败");
    }

    #[test]
    fn the_collapsed_rows_lead_with_what_changed_the_turn() {
        // 第一个 hook 只是坏了，第二个拦截并说了话。折叠成三行时，单元格仍
        // 必须露出 agent 要照办的反馈，所以按轻重排序，而不是按谁先运行。
        let cell = report(vec![
            ran(
                "./notify.sh",
                vec![HookSaid::Error(
                    "Stop hook error: failed (exit 1): offline".into(),
                )],
            ),
            ran(
                "./check.sh",
                vec![
                    HookSaid::Message("Checked 4 files".into()),
                    HookSaid::Feedback("Stop hook feedback: commit first".into()),
                ],
            ),
            ran(
                "./other.sh",
                vec![HookSaid::Error(
                    "Stop hook error: did not run: timed out after 60s".into(),
                )],
            ),
        ]);
        assert_eq!(
            rows_of(&cell),
            [
                "Stop hook feedback: commit first",
                "Checked 4 files",
                "Stop hook error: failed (exit 1): offline",
                "Stop hook error: did not run: timed out after 60s",
            ],
            "最要紧的在前，同类保持运行顺序"
        );
    }

    #[test]
    fn a_second_dispatch_of_the_event_joins_the_first_report() {
        let fired = report(vec![ran("./startup.sh", Vec::new())]);
        let queued = HookReport {
            warnings: vec!["hooks.json: a warning".into()],
            ..report(vec![ran("./clear.sh", Vec::new())])
        };
        let joined = HookReport::joined(Some(fired.clone()), Some(queued.clone()))
            .expect("两份报告应并成一份");
        let commands: Vec<&str> = joined.hooks.iter().map(|h| h.command.as_str()).collect();
        assert_eq!(commands, ["./startup.sh", "./clear.sh"]);
        assert_eq!(joined.warnings, ["hooks.json: a warning".to_string()]);
        assert_eq!(HookReport::joined(None, Some(queued.clone())), Some(queued));
        assert_eq!(HookReport::joined(Some(fired.clone()), None), Some(fired));
        assert_eq!(HookReport::joined(None, None), None);
    }

    #[test]
    fn a_broken_hooks_row_names_it_except_under_its_own_line() {
        // runner 的警告都以 `hook {label} …` 开头（`hooks::hook_label`），
        // 所以行里保留标签、只去掉那个词：折叠单元格不显示 hook 名，行文字
        // 才是交代“哪一个坏了”的地方。
        let said = HookSaid::error("Stop", "hook ./check.sh failed (exit 1): boom");
        assert_eq!(
            said.row(),
            "Stop hook error: ./check.sh failed (exit 1): boom"
        );
        assert!(said.is_error());

        // 在展开视图里，hook 自己那一行已经点过名，这里只留问题本身。
        let hook = ran("./check.sh", vec![said.clone()]);
        assert_eq!(
            hook.row_under(&said),
            "Stop hook error: failed (exit 1): boom"
        );

        // 关于别的 hook 的行，或只是前缀相同的标签（`./check` 不是
        // `./check.sh`），都按记录原样显示——其他类型的行也一样。
        let other = HookSaid::error("Stop", "hook ./other.sh did not run: timed out");
        assert_eq!(hook.row_under(&other), other.row());
        let prefix = ran("./check", Vec::new());
        assert_eq!(prefix.row_under(&said), said.row());
        let feedback = HookSaid::Feedback("Stop hook feedback: ./check.sh is red".into());
        assert_eq!(hook.row_under(&feedback), feedback.row());

        // 没点名任何 hook 的警告，原样接在事件名之后。
        assert_eq!(
            HookSaid::error("Stop", "a warning of some other shape").row(),
            "Stop hook error: a warning of some other shape"
        );
    }
}
