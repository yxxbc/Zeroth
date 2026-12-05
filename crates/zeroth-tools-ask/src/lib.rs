//! `AskUserQuestion` 工具的纯数据层，以及调用线程阻塞其上的闸门。
//! 规格见 `docs/tools/ask.md`。
//!
//! 模型在一轮回复中途提出 1–4 道选择题；TUI 弹出内联面板（与权限确认框同源），
//! 工具线程则**停在 [`AskGate`] 上**，直到用户提交、拒绝或选择“聊聊这个”。
//! 本模块不含渲染：问题结构由工具调用的 JSON 解析而来，用户的选择是一个决策值，
//! 每种结局各需两段文本（面板展示 + 给模型的结果）。唯一的跨线程设施是
//! [`AskGate`]——`Arc<Mutex<…>> + Condvar` 形式的握手，与
//! `zeroth_kernel::permission::PermissionGate` 同类。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
pub use zeroth_model::ask::DEFAULT_ASK_TIMEOUT;
pub use zeroth_model::ask::{AskAnswer, AskDecision, AskOption, AskQuestion, AskRequest};

/// [`AskGate::wait`] 阻塞期间复查取消条件的间隔。Esc/退出时靠它让等待中的
/// 工具线程及时退出。
const WAIT_POLL: Duration = Duration::from_millis(50);

/// 工具 schema 的边界：一次调用能问几道题、每题能列几个选项。
/// [`parse_questions`] 的校验与工具描述（`zeroth_tools::ask_spec`）必须一致。
pub const MAX_QUESTIONS: usize = 4;
pub const MIN_OPTIONS: usize = 2;
pub const MAX_OPTIONS: usize = 4;

/// 工具调用 `arguments` 的线上形状：`{"questions": […]}`。
#[derive(Debug, Clone, Deserialize)]
struct AskArgs {
    questions: Vec<AskQuestion>,
}

/// 把工具调用的原始 JSON 解析成待问的问题列表，并按 schema 校验：
/// 题数为 1–[`MAX_QUESTIONS`]，每题选项数为 [`MIN_OPTIONS`]–[`MAX_OPTIONS`]，
/// 题干与选项文案均不得为空。
///
/// # Errors
/// JSON 无法解析或越界时，返回一句给模型看的短消息（模型据此重试）。
pub fn parse_questions(arguments: &str) -> Result<Vec<AskQuestion>, String> {
    let raw = arguments.trim();
    let source = if raw.is_empty() { "{}" } else { raw };
    let args: AskArgs =
        serde_json::from_str(source).map_err(|e| format!("invalid tool arguments: {e}"))?;
    check_bounds(&args.questions)?;
    Ok(args.questions)
}

/// 校验整个问题列表。
fn check_bounds(questions: &[AskQuestion]) -> Result<(), String> {
    let count = questions.len();
    if count == 0 || count > MAX_QUESTIONS {
        return Err(format!(
            "questions must contain 1 to {MAX_QUESTIONS} entries, got {count}"
        ));
    }
    questions
        .iter()
        .enumerate()
        .try_for_each(|(index, question)| check_one(index, question))
}

/// 校验单道题：题干非空、选项数在区间内、每个选项都有文案。
fn check_one(index: usize, question: &AskQuestion) -> Result<(), String> {
    if question.question.trim().is_empty() {
        return Err(format!("questions[{index}].question must not be empty"));
    }
    let options = question.options.len();
    if options < MIN_OPTIONS || options > MAX_OPTIONS {
        return Err(format!(
            "questions[{index}].options must contain {MIN_OPTIONS} to {MAX_OPTIONS} entries, got {options}"
        ));
    }
    match question
        .options
        .iter()
        .position(|option| option.label.trim().is_empty())
    {
        Some(slot) => Err(format!(
            "questions[{index}].options[{slot}].label must not be empty"
        )),
        None => Ok(()),
    }
}

/// 提交后已定格面板的标题，渲染器会把首行提升为 `●` 标题（见
/// `docs/tools/ask.md`）。标题必须写**本产品**的名字
/// （[`zeroth_model::types::APP_NAME`]，下方测试锁定）：参考实现移植时曾把
/// 自己的产品名带进来，导致面板把用户刚回答的问题记到了另一个代理名下。
pub const ANSWERED_HEADLINE: &str = "User answered Zeroth's questions:";

/// 用户拒绝回答时的标题。
pub const DECLINED_HEADLINE: &str = "User declined to answer questions";

/// 用户选择“聊聊这个”时的标题。
pub const CHAT_HEADLINE: &str = "User wants to chat about this";

/// 空闲计时耗尽且一题未答时的标题；等待时长紧随其后
/// （`User did not answer within 10m`）。
pub const TIMED_OUT_HEADLINE: &str = "User did not answer within";

/// 用户答了一部分、随后离开时的标题。
pub const TIMED_OUT_PARTIAL_HEADLINE: &str = "User did not finish answering within";

/// 拼装面板文本：标题占首行，每个元素各占一行。
fn panel(headline: &str, rows: impl IntoIterator<Item = String>) -> String {
    let mut text = headline.to_string();
    for row in rows {
        text.push('\n');
        text.push_str(&row);
    }
    text
}

/// 已回答的一行：`· {问题} → {标签列表}`。
fn answered_row(answer: &AskAnswer) -> String {
    format!("· {} → {}", answer.question, answer.labels.join(", "))
}

/// 未回答的一行：`· {问题} ({标签} / {标签} / …)`，列出用户没有选的选项。
fn open_row(question: &AskQuestion) -> String {
    let labels: Vec<&str> = question
        .options
        .iter()
        .map(|option| option.label.as_str())
        .collect();
    format!("· {} ({})", question.question, labels.join(" / "))
}

/// 提交后的面板：标题下逐题给出 `· 问题 → 答案`。
#[must_use]
pub fn answered_display(answers: &[AskAnswer]) -> String {
    panel(ANSWERED_HEADLINE, answers.iter().map(answered_row))
}

/// 给单个答案构造 annotations 条目；既无备注也无预览时返回 `None`。
fn annotation_of(answer: &AskAnswer) -> Option<serde_json::Value> {
    let mut fields = serde_json::Map::new();
    if let Some(notes) = answer
        .notes
        .as_deref()
        .filter(|text| !text.trim().is_empty())
    {
        fields.insert(
            "notes".to_string(),
            serde_json::Value::String(notes.to_string()),
        );
    }
    if let Some(preview) = answer.preview.as_deref() {
        fields.insert(
            "preview".to_string(),
            serde_json::Value::String(preview.to_string()),
        );
    }
    if fields.is_empty() {
        None
    } else {
        Some(serde_json::Value::Object(fields))
    }
}

/// 提交后给模型的结果，即工具 schema 的形状：
/// `{"answers": {问题: 标签}, "annotations": {问题: {notes, preview}}}`；
/// 只有某个答案带备注或预览时才出现 `annotations` 键。
#[must_use]
pub fn answered_result(answers: &[AskAnswer]) -> String {
    let answer_map: serde_json::Map<String, serde_json::Value> = answers
        .iter()
        .map(|answer| {
            (
                answer.question.clone(),
                serde_json::Value::String(answer.labels.join(", ")),
            )
        })
        .collect();

    let annotations: serde_json::Map<String, serde_json::Value> = answers
        .iter()
        .filter_map(|answer| annotation_of(answer).map(|value| (answer.question.clone(), value)))
        .collect();

    let mut root = serde_json::Map::new();
    root.insert("answers".to_string(), serde_json::Value::Object(answer_map));
    if !annotations.is_empty() {
        root.insert(
            "annotations".to_string(),
            serde_json::Value::Object(annotations),
        );
    }
    serde_json::Value::Object(root).to_string()
}

/// 拒绝后的面板：标题下逐题给出 `· 问题 (选项…)`。
#[must_use]
pub fn declined_display(questions: &[AskQuestion]) -> String {
    panel(DECLINED_HEADLINE, questions.iter().map(open_row))
}

/// 拒绝后给模型的结果——与权限拒绝一样，要求停下等待用户指示。
#[must_use]
pub fn declined_result() -> String {
    "The user declined to answer the question(s). STOP what you are doing and wait for the \
     user to tell you how to proceed. Do not repeat the questions — they chose not to answer \
     them."
        .to_string()
}

/// 选择“聊聊这个”后的面板：标题换掉，题目行与拒绝时相同。
#[must_use]
pub fn chat_display(questions: &[AskQuestion]) -> String {
    panel(CHAT_HEADLINE, questions.iter().map(open_row))
}

/// 选择“聊聊这个”后给模型的结果：用户想先讨论，再作决定。
#[must_use]
pub fn chat_result() -> String {
    "The user selected \"Chat about this\" instead of answering: they want to discuss the \
     question(s) with you before deciding. STOP and wait for their next message, then \
     continue the conversation from there."
        .to_string()
}

/// 等待时长的展示形式——`10m`、`1h`、`3s`，与限额展示用同一套整单位
/// （[`zeroth_model::types::format_timeout`]）。
fn wait_text(after: Duration) -> String {
    let millis = u64::try_from(after.as_millis()).unwrap_or(u64::MAX);
    zeroth_model::types::format_timeout(millis)
}

/// 超时后的面板：标题写明等待时长（答过一部分则用“未答完”版本），
/// 每题一行——答过的显示 `· 问题 → 答案`，没答的显示拒绝时的选项行。
#[must_use]
pub fn timed_out_display(
    questions: &[AskQuestion],
    answers: &[AskAnswer],
    after: Duration,
) -> String {
    let headline = if answers.is_empty() {
        TIMED_OUT_HEADLINE
    } else {
        TIMED_OUT_PARTIAL_HEADLINE
    };
    let mut text = format!("{headline} {}", wait_text(after));
    for question in questions {
        let row = match answers
            .iter()
            .find(|answer| answer.question == question.question)
        {
            Some(answer) => answered_row(answer),
            None => open_row(question),
        };
        text.push('\n');
        text.push_str(&row);
    }
    text
}

/// 超时后给模型的结果：用户不在，代理应自行判断继续（与拒绝的“停下等待”
/// 相反），并声明所用假设。用户离开前给出的答案附在最后，即
/// [`answered_result`] 的 JSON。
#[must_use]
pub fn timed_out_result(answers: &[AskAnswer], after: Duration) -> String {
    let wait = wait_text(after);
    if answers.is_empty() {
        return format!(
            "The user did not answer within {wait} and is not available. Continue working \
             with your best judgment and state your assumptions. Do not ask again until \
             the user sends a message."
        );
    }
    let answered = answered_result(answers);
    format!(
        "The user answered some questions, then did not respond for {wait} and is not \
         available. Continue working with the answers below and your best judgment, and \
         state your assumptions. Do not ask again until the user sends a message.\n\n{answered}"
    )
}

/// [`AskTimer`] 的一次读数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AskClock {
    /// 没有等待中的问题，或等待为 `never`：不计时。
    Idle,
    /// 有题在等，剩余这么久——面板上的倒计时。
    Running(Duration),
    /// 用户整整一个等待周期都没动静，值即该周期：所有等待中的问题都按
    /// [`AskDecision::TimedOut`] 结束。
    Expired(Duration),
}

/// 等待中问题的空闲时钟（见 `docs/tools/ask.md`）。纯逻辑：时刻由持有它的
/// 边界注入（绘制 tick 读取它，按键与粘贴路径调用 [`touch`](Self::touch)），
/// 因此每条规则都能无线程、无终端地单测。
///
/// 它记录**等待从何时开始**，从不记录截止时刻，所以任何等待都不会加到
/// `Instant` 上：`ZEROTH_ASK_TIMEOUT_SECS` 设成时钟够不着的值时，读数是
/// “仍在等待”而不是溢出。一个时钟统管所有等待中的问题——无论已弹出还是
/// 排在别的模态框后面——因为它度量的是**用户**的缺席：第一次读到“有题在等”
/// 时启动，换一道题弹出时重置（每题都拿到完整的等待时间），每次按键也重置；
/// 只有整整一个周期无人碰键盘才会耗尽。
#[derive(Debug, Clone, Default)]
pub struct AskTimer {
    /// 等待最近一次（重新）开始的时刻；没有等待时为 `None`。
    since: Option<Instant>,
    /// 上次读数时打开的问题 id：换一道题就重新计时。
    open: Option<String>,
}

impl AskTimer {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 按键或粘贴：有人在键盘前，正在走的等待重新开始。没有等待时什么也
    /// 不做——之后到达的问题会自己开始计时。
    pub fn touch(&mut self, now: Instant) {
        if self.since.is_some() {
            self.since = Some(now);
        }
    }

    /// 在 `now` 读取时钟。`waiting` 表示是否有题在等（已弹出或排队），
    /// `open` 是当前打开问题的 id，`wait` 是会话的等待时长（`None` 即永不）。
    /// 到期后时钟归位：调用方会把所有等待中的问题判为超时，下一题重新计时。
    pub fn tick(
        &mut self,
        waiting: bool,
        open: Option<&str>,
        wait: Option<Duration>,
        now: Instant,
    ) -> AskClock {
        let wait = match wait {
            Some(wait) if waiting => wait,
            _ => {
                self.rest();
                return AskClock::Idle;
            }
        };

        let continues = self.since.is_some() && self.open.as_deref() == open;
        let since = if continues {
            self.since.expect("checked above")
        } else {
            self.open = open.map(str::to_string);
            self.since = Some(now);
            now
        };

        let elapsed = now.saturating_duration_since(since);
        if let Some(left) = wait.checked_sub(elapsed) {
            if !left.is_zero() {
                return AskClock::Running(left);
            }
        }
        self.rest();
        AskClock::Expired(wait)
    }

    /// 回到空闲：清掉起点与打开的问题。
    fn rest(&mut self) {
        self.since = None;
        self.open = None;
    }
}

/// 阻塞的工具线程与事件循环共享的状态。
#[derive(Debug, Default)]
struct GateInner {
    /// 事件循环投递的决策，按请求 id 存放——每个只会被一个等待线程取走。
    decisions: HashMap<String, AskDecision>,
}

/// ask 握手：工具线程提交 [`AskRequest`] 后阻塞，事件循环的决策将其唤醒。
/// 与 `zeroth_kernel::permission::PermissionGate` 同类，但没有常驻规则
/// （一次回答绝不覆盖之后的问题）。可克隆，所有克隆共享同一块决策板。
/// 见 `docs/tools/ask.md`。
#[derive(Debug, Clone, Default)]
pub struct AskGate {
    board: Arc<Mutex<GateInner>>,
    posted: Arc<Condvar>,
    next: Arc<AtomicU64>,
}

impl AskGate {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 生成一个本闸门内唯一的请求 id。
    #[must_use]
    pub fn next_id(&self) -> String {
        let serial = self.next.fetch_add(1, Ordering::Relaxed);
        format!("ask_{serial}")
    }

    /// 投递 `id` 对应的用户决策，并唤醒等待它的线程。
    pub fn resolve(&self, id: &str, decision: AskDecision) {
        self.lock().decisions.insert(id.to_string(), decision);
        self.posted.notify_all();
    }

    /// 阻塞到 `id` 有决策为止；一旦 `cancelled` 返回 true 就放弃并返回
    /// `None`，让 Esc/退出能收走等待中的工具线程。底层是带短超时的条件变量，
    /// 正因如此才能在不通知取消方的情况下反复检查谓词。
    #[must_use]
    pub fn wait(&self, id: &str, cancelled: &dyn Fn() -> bool) -> Option<AskDecision> {
        let mut guard = self.lock();
        loop {
            if let Some(decision) = guard.decisions.remove(id) {
                return Some(decision);
            }
            if cancelled() {
                return None;
            }
            let (next_guard, _) = self
                .posted
                .wait_timeout(guard, WAIT_POLL)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard = next_guard;
        }
    }

    /// 丢弃所有已投递但未被取走的决策（`/clear`、中断）：等待线程另行取消，
    /// 即使有陈旧答案抢先进来也不能被它们捡走。
    pub fn clear(&self) {
        self.lock().decisions.clear();
    }

    /// 取内部状态；互斥锁中毒时照常恢复——持锁者 panic 不会破坏数据结构，
    /// 丢掉一个决策总比卡死工具线程好。
    fn lock(&self) -> std::sync::MutexGuard<'_, GateInner> {
        self.board
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造含 `n` 道题的合法参数 JSON。
    fn args_with(n: usize) -> String {
        let question = serde_json::json!({
            "question": "Pick one?",
            "header": "Pick",
            "options": [
                {"label": "A", "description": "the first"},
                {"label": "B", "description": "the second"},
            ],
            "multiSelect": false,
        });
        serde_json::json!({ "questions": vec![question; n] }).to_string()
    }

    fn question(text: &str, labels: &[&str], multi: bool) -> AskQuestion {
        AskQuestion {
            question: text.to_string(),
            header: "H".to_string(),
            options: labels
                .iter()
                .map(|label| AskOption {
                    label: (*label).to_string(),
                    description: format!("{label} described"),
                    preview: None,
                })
                .collect(),
            multi_select: multi,
        }
    }

    fn answer(question_text: &str, labels: &[&str]) -> AskAnswer {
        AskAnswer {
            question: question_text.to_string(),
            labels: labels.iter().map(|label| (*label).to_string()).collect(),
            notes: None,
            preview: None,
        }
    }

    mod parsing {
        use super::*;

        #[test]
        fn wire_names_map_onto_the_question_shape() {
            let raw = r#"{"questions":[{
                "question":"Which style?",
                "header":"Style",
                "options":[
                    {"label":"Arrow","description":"const f = () => {}","preview":"const x = 1"},
                    {"label":"Classic","description":"function f() {}"}
                ],
                "multiSelect":true
            }]}"#;
            let questions = parse_questions(raw).expect("valid arguments");

            assert_eq!(questions.len(), 1);
            let asked = &questions[0];
            assert_eq!(asked.question, "Which style?");
            assert_eq!(asked.header, "Style");
            assert!(asked.multi_select, "multiSelect is the wire name");
            assert_eq!(asked.options.len(), 2);
            assert_eq!(asked.options[0].preview.as_deref(), Some("const x = 1"));
            assert!(asked.has_previews());

            // 缺省值：multiSelect 为 false，没有 preview 就没有预览。
            let plain = parse_questions(&args_with(1)).unwrap();
            assert!(!plain[0].multi_select);
            assert!(!plain[0].has_previews());
        }

        #[test]
        fn bounds_violations_speak_to_the_model() {
            let too_many = args_with(5);
            let cases: [(&str, &str); 4] = [
                (r#"{"questions":[]}"#, "1 to 4"),
                (too_many.as_str(), "1 to 4"),
                (
                    r#"{"questions":[{"question":"Q?","header":"H","options":[
                        {"label":"A","description":"d"}],"multiSelect":false}]}"#,
                    "2 to 4",
                ),
                (
                    r#"{"questions":[{"question":"  ","header":"H","options":[
                        {"label":"A","description":"d"},{"label":"B","description":"d"}],
                        "multiSelect":false}]}"#,
                    "question must not be empty",
                ),
            ];
            for (raw, expected) in cases {
                let error = parse_questions(raw).unwrap_err();
                assert!(error.contains(expected), "expected {expected:?} in {error}");
            }

            // 无法解析的 JSON 给出模型能反应的解析错误。
            let error = parse_questions("not json").unwrap_err();
            assert!(error.contains("invalid tool arguments"), "got {error}");
        }
    }

    mod display {
        use super::*;

        #[test]
        fn the_headline_names_this_product() {
            let expected = format!(
                "User answered {}'s questions:",
                zeroth_model::types::APP_NAME
            );
            assert_eq!(
                ANSWERED_HEADLINE, expected,
                "the cell speaks for THIS agent: the reference tool's product name \
                 must not survive the port"
            );
            assert!(
                !ANSWERED_HEADLINE.contains("Claude"),
                "got {ANSWERED_HEADLINE}"
            );
        }

        #[test]
        fn an_answered_cell_lists_question_and_labels() {
            let display = answered_display(&[
                answer("What's your favorite way to drink coffee?", &["Black"]),
                answer(
                    "Which of these tool features would you like to see demoed next? (pick any number)",
                    &["Preview panel", "Custom 'Other' input"],
                ),
            ]);
            assert_eq!(
                display,
                "User answered Zeroth's questions:\n\
                 · What's your favorite way to drink coffee? → Black\n\
                 · Which of these tool features would you like to see demoed next? (pick any \
                 number) → Preview panel, Custom 'Other' input"
            );
        }

        #[test]
        fn an_answered_result_is_the_answers_object() {
            let result = answered_result(&[
                answer("Pick a season", &["My answer"]),
                answer("Pick a snack (multiple allowed)", &["Chips", "Fruit"]),
            ]);
            let value: serde_json::Value = serde_json::from_str(&result).unwrap();
            assert_eq!(value["answers"]["Pick a season"], "My answer");
            assert_eq!(
                value["answers"]["Pick a snack (multiple allowed)"],
                "Chips, Fruit"
            );
            assert!(value.get("annotations").is_none(), "got {result}");
        }

        #[test]
        fn annotations_carry_notes_and_previews_only_when_present() {
            let annotated = AskAnswer {
                question: "Which code style?".to_string(),
                labels: vec!["Arrow function".to_string()],
                notes: Some("prefer terse".to_string()),
                preview: Some("const greet = () => {}".to_string()),
            };
            let result = answered_result(&[annotated, answer("Plain?", &["Yes"])]);
            let value: serde_json::Value = serde_json::from_str(&result).unwrap();
            assert_eq!(
                value["annotations"]["Which code style?"]["notes"],
                "prefer terse"
            );
            assert_eq!(
                value["annotations"]["Which code style?"]["preview"],
                "const greet = () => {}"
            );
            // 没有备注/预览的问题不产生 annotations 条目。
            assert!(value["annotations"].get("Plain?").is_none());

            // 只有空白字符的备注不算备注。
            let blank = AskAnswer {
                notes: Some("   ".to_string()),
                ..answer("Q?", &["A"])
            };
            let value: serde_json::Value =
                serde_json::from_str(&answered_result(&[blank])).unwrap();
            assert!(value.get("annotations").is_none());
        }

        #[test]
        fn a_decline_lists_questions_and_options() {
            let questions = [question(
                "Which code style do you prefer for a simple greeting function?",
                &["Arrow function", "Function declaration", "One-liner"],
                false,
            )];
            assert_eq!(
                declined_display(&questions),
                "User declined to answer questions\n\
                 · Which code style do you prefer for a simple greeting function? (Arrow \
                 function / Function declaration / One-liner)"
            );

            let result = declined_result();
            assert!(result.contains("declined"), "got {result}");
            assert!(result.contains("STOP"), "got {result}");
        }

        #[test]
        fn chat_about_this_asks_the_model_to_talk_first() {
            let questions = [question("Pick?", &["A", "B"], false)];
            let display = chat_display(&questions);
            assert!(display.starts_with(CHAT_HEADLINE), "got {display}");
            assert!(display.contains("· Pick? (A / B)"), "got {display}");

            let result = chat_result();
            assert!(result.contains("Chat about this"), "got {result}");
            assert!(result.contains("wait"), "got {result}");
        }

        #[test]
        fn the_default_wait_is_ten_minutes() {
            assert_eq!(DEFAULT_ASK_TIMEOUT, Duration::from_secs(10 * 60));
        }

        #[test]
        fn a_timeout_cell_names_the_wait_and_the_unanswered() {
            let questions = [
                question("Pick a season?", &["Spring", "Fall"], false),
                question("Pick a snack?", &["Chips", "Fruit"], true),
            ];
            assert_eq!(
                timed_out_display(&questions, &[], Duration::from_secs(600)),
                "User did not answer within 10m\n\
                 · Pick a season? (Spring / Fall)\n\
                 · Pick a snack? (Chips / Fruit)"
            );
        }

        #[test]
        fn a_timeout_tells_the_model_to_carry_on() {
            // 简短直接——它会进入之后每次请求的上下文。
            let result = timed_out_result(&[], Duration::from_secs(600));
            assert_eq!(
                result,
                "The user did not answer within 10m and is not available. Continue working \
                 with your best judgment and state your assumptions. Do not ask again until \
                 the user sends a message."
            );
            assert!(
                !result.contains("STOP"),
                "a timeout is the opposite of stop-and-wait: {result}"
            );
        }

        #[test]
        fn a_partial_timeout_keeps_the_answers_already_given() {
            let questions = [
                question("Pick a season?", &["Spring", "Fall"], false),
                question("Pick a snack?", &["Chips", "Fruit"], true),
            ];
            let answers = [answer("Pick a season?", &["Fall"])];
            assert_eq!(
                timed_out_display(&questions, &answers, Duration::from_secs(3)),
                "User did not finish answering within 3s\n\
                 · Pick a season? → Fall\n\
                 · Pick a snack? (Chips / Fruit)"
            );

            let result = timed_out_result(&answers, Duration::from_secs(3));
            assert!(
                result.starts_with(
                    "The user answered some questions, then did not respond for 3s and is not \
                     available. Continue working with the answers below and your best judgment, \
                     and state your assumptions. Do not ask again until the user sends a \
                     message.\n\n"
                ),
                "got {result}"
            );
            // 答案以 schema 自身的 JSON 附在最后。
            let json = result.rsplit("\n\n").next().unwrap();
            let value: serde_json::Value = serde_json::from_str(json).unwrap();
            assert_eq!(value["answers"]["Pick a season?"], "Fall");
            assert!(value["answers"].get("Pick a snack?").is_none());
        }
    }

    mod clock {
        use super::*;

        const TEN_MINUTES: Duration = Duration::from_secs(600);

        /// `start` 之后 `secs` 秒的读数。
        fn at(start: Instant, secs: u64) -> Instant {
            start + Duration::from_secs(secs)
        }

        #[test]
        fn idle_when_nothing_waits_or_the_wait_is_never() {
            let start = Instant::now();
            let mut timer = AskTimer::new();
            assert_eq!(
                timer.tick(false, None, Some(TEN_MINUTES), start),
                AskClock::Idle
            );
            assert_eq!(
                timer.tick(true, Some("ask_0"), None, at(start, 100_000)),
                AskClock::Idle,
                "`never` waits forever"
            );
        }

        #[test]
        fn counts_down_from_the_first_reading_then_expires() {
            let start = Instant::now();
            let mut timer = AskTimer::new();
            assert_eq!(
                timer.tick(true, Some("ask_0"), Some(TEN_MINUTES), start),
                AskClock::Running(TEN_MINUTES)
            );
            assert_eq!(
                timer.tick(true, Some("ask_0"), Some(TEN_MINUTES), at(start, 599)),
                AskClock::Running(Duration::from_secs(1))
            );
            assert_eq!(
                timer.tick(true, Some("ask_0"), Some(TEN_MINUTES), at(start, 600)),
                AskClock::Expired(TEN_MINUTES),
                "the expiry names the wait the cell and the model are told"
            );
        }

        #[test]
        fn a_key_press_restarts_the_wait() {
            let start = Instant::now();
            let mut timer = AskTimer::new();
            let _ = timer.tick(true, Some("ask_0"), Some(TEN_MINUTES), start);
            timer.touch(at(start, 540)); // 第九分钟时还在输入答案
            assert_eq!(
                timer.tick(true, Some("ask_0"), Some(TEN_MINUTES), at(start, 600)),
                AskClock::Running(Duration::from_secs(540))
            );
            assert_eq!(
                timer.tick(true, Some("ask_0"), Some(TEN_MINUTES), at(start, 1_140)),
                AskClock::Expired(TEN_MINUTES)
            );
        }

        #[test]
        fn a_key_press_with_nothing_waiting_arms_nothing() {
            let start = Instant::now();
            let mut timer = AskTimer::new();
            timer.touch(start);
            assert_eq!(
                timer.tick(true, Some("ask_0"), Some(TEN_MINUTES), at(start, 3_000)),
                AskClock::Running(TEN_MINUTES),
                "a question arriving later starts its own wait, not the stale key's"
            );
        }

        #[test]
        fn a_new_question_gets_the_full_wait() {
            let start = Instant::now();
            let mut timer = AskTimer::new();
            let _ = timer.tick(true, Some("ask_0"), Some(TEN_MINUTES), start);
            assert_eq!(
                timer.tick(true, Some("ask_1"), Some(TEN_MINUTES), at(start, 300)),
                AskClock::Running(TEN_MINUTES)
            );
        }

        #[test]
        fn a_question_queued_behind_another_modal_still_counts_down() {
            // 排在权限确认框之后时没有“打开的问题”，但确实有题在等——
            // 用户不在也不能把代理卡住。
            let start = Instant::now();
            let mut timer = AskTimer::new();
            let _ = timer.tick(true, None, Some(TEN_MINUTES), start);
            assert_eq!(
                timer.tick(true, None, Some(TEN_MINUTES), at(start, 600)),
                AskClock::Expired(TEN_MINUTES)
            );
        }

        #[test]
        fn rests_after_expiring_and_rearms_for_the_next_question() {
            let start = Instant::now();
            let mut timer = AskTimer::new();
            let _ = timer.tick(true, Some("ask_0"), Some(TEN_MINUTES), start);
            let _ = timer.tick(true, Some("ask_0"), Some(TEN_MINUTES), at(start, 600));
            assert_eq!(
                timer.tick(false, None, Some(TEN_MINUTES), at(start, 601)),
                AskClock::Idle
            );
            assert_eq!(
                timer.tick(true, Some("ask_1"), Some(TEN_MINUTES), at(start, 900)),
                AskClock::Running(TEN_MINUTES)
            );
        }

        #[test]
        fn a_changed_wait_applies_to_the_running_clock() {
            let start = Instant::now();
            let mut timer = AskTimer::new();
            let _ = timer.tick(true, Some("ask_0"), Some(TEN_MINUTES), start);
            let twenty = Duration::from_secs(1_200);
            assert_eq!(
                timer.tick(true, Some("ask_0"), Some(twenty), at(start, 600)),
                AskClock::Running(TEN_MINUTES)
            );
        }

        #[test]
        fn an_enormous_wait_never_overflows() {
            // `ZEROTH_ASK_TIMEOUT_SECS` 接受任意数字：`Instant` 推不到那么远时
            // 必须读作“仍在等待”，绝不能 panic。
            let start = Instant::now();
            let mut timer = AskTimer::new();
            let forever = Duration::from_secs(u64::MAX);
            assert_eq!(
                timer.tick(true, Some("ask_0"), Some(forever), start),
                AskClock::Running(forever)
            );
            assert!(matches!(
                timer.tick(true, Some("ask_0"), Some(forever), at(start, 600)),
                AskClock::Running(_)
            ));
        }
    }

    mod gate {
        use super::*;

        #[test]
        fn ids_are_unique_per_gate() {
            let gate = AskGate::new();
            let first = gate.next_id();
            let second = gate.next_id();
            assert_ne!(first, second);
            assert!(first.starts_with("ask_"), "got {first}");
        }

        #[test]
        fn a_posted_decision_wakes_the_waiter() {
            let gate = AskGate::new();
            let id = gate.next_id();
            let waiter = {
                let gate = gate.clone();
                let id = id.clone();
                std::thread::spawn(move || gate.wait(&id, &|| false))
            };
            std::thread::sleep(Duration::from_millis(30));
            gate.resolve(&id, AskDecision::Declined);
            assert_eq!(waiter.join().unwrap(), Some(AskDecision::Declined));
        }

        #[test]
        fn a_cancelled_wait_gives_up_instead_of_wedging() {
            let gate = AskGate::new();
            let id = gate.next_id();
            let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let waiter = {
                let gate = gate.clone();
                let id = id.clone();
                let flag = cancelled.clone();
                std::thread::spawn(move || gate.wait(&id, &|| flag.load(Ordering::Relaxed)))
            };
            std::thread::sleep(Duration::from_millis(30));
            cancelled.store(true, Ordering::Relaxed);
            assert_eq!(waiter.join().unwrap(), None, "the wait is not a deadlock");
        }

        #[test]
        fn an_early_decision_is_taken_immediately_and_only_once() {
            let gate = AskGate::new();
            let id = gate.next_id();
            gate.resolve(&id, AskDecision::Chat);
            assert_eq!(gate.wait(&id, &|| true), Some(AskDecision::Chat));
            // …并且每个决策只会被一个等待者取走。
            assert_eq!(gate.wait(&id, &|| true), None);
        }

        #[test]
        fn clearing_drops_unclaimed_decisions() {
            let gate = AskGate::new();
            let id = gate.next_id();
            gate.resolve(&id, AskDecision::Declined);
            gate.clear();
            assert_eq!(gate.wait(&id, &|| true), None);
        }
    }
}
