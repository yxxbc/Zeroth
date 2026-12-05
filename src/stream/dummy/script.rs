//! The dummy's canned replies and the pure primitives every scripted turn is
//! built from: pick a reply, split it into streamable chunks, acknowledge
//! attached images, and turn a canned tool output into live `ToolOutput`
//! deltas.
//!
//! The replies are the offline session's only voice, so they do a job: each
//! one narrates the demo it accompanies and ends on the **hand-off**
//! ([`HANDOFF`]) — the two commands that swap the dummy for a real model. See
//! `docs/architecture/dummy-backend.md`.

use super::super::StreamEvent;

/// The hand-off every user-facing demo closes on: with no provider configured
/// the session *is* the dummy, and `/login` (a subscription, a pasted key, or
/// a local model server — `docs/providers/local-models.md`) then `/model` (pick one) are
/// the way out. A macro rather than a `const` so the reply literals
/// can [`concat!`] it in — one source of truth, still a compile-time
/// `&'static str`.
macro_rules! handoff {
    () => {
        "Two commands away from the real thing: `/login` signs you in — a \
         subscription, an API key or a local model server — then `/model` picks \
         the model to run."
    };
}

// So the bespoke per-demo replies in `turns` close on the same sentence.
pub(in crate::stream) use handoff;

#[cfg(test)]
pub(in crate::stream) const HANDOFF: &str = handoff!();

/// The dummy's **markdown table** demo reply, played for any prompt mentioning
/// "table" (opt-in, like the "parallel" batch): prose, a 10-row GFM table whose
/// cells carry `` `code` `` spans **and a two-column-wide status emoji**, then
/// closing prose. Its turn is text-only —
/// no thinking phase and no tool calls, which would split the reply around them
/// and flush the block early — so the whole forming table previews in the strip
/// and its block commits at the close (docs/ui/table-streaming.md). This is the
/// reported blank-band regression's shape: the strip collapses from the tall
/// forming-table preview to one row in the same frame the block's rows flush,
/// which the smoke suite guards (the box must stay flush at the bottom).
///
/// The emoji make it the **emoji-table** shape too: a wide grapheme costs two
/// terminal columns, so a mismeasured one tears the grid's right border out of
/// line — the reported "emoji cuts the table" (`term::visible_cells`,
/// docs/ui/table-streaming.md), which the smoke suite guards by asserting every
/// grid row is the same width.
pub(super) const DUMMY_TABLE_REPLY: &str = concat!(
    "Here's a table with data that uses backticks:\n\n\
     | ID | Name | Code Snippet | Description |\n\
     |----|------|--------------|-------------|\n\
     | 1 | Hello World | `` `print(\"Hello\")` `` | ✅ Basic greeting function |\n\
     | 2 | SQL Query | `` `SELECT * FROM users` `` | ✅ Database selection query |\n\
     | 3 | Markdown | `` `**bold text**` `` | ✅ Formatting example |\n\
     | 4 | Shell Command | `` `ls -la` `` | ✅ List directory contents |\n\
     | 5 | JavaScript | `` `const x = 42;` `` | ❌ Variable declaration |\n\
     | 6 | Rust | `` `let mut vec = Vec::new();` `` | ✅ Mutable vector creation |\n\
     | 7 | Python | `` `def foo(): return None` `` | ✅ Empty function definition |\n\
     | 8 | HTML | `` `<div class=\"container\">` `` | ❌ Container element |\n\
     | 9 | CSS | `` `.class { color: red; }` `` | ✅ Style rule |\n\
     | 10 | Regex | `` `/^[A-Z]+$/` `` | ✅ Pattern matching |\n\n\
     The backticks are wrapped in double backticks (`` `code` ``) so they display \
     properly in Markdown.\n\n",
    handoff!()
);

/// The **default turn's** canned replies — the offline session's first
/// impression, so each one is a guided tour rather than filler: it says plainly
/// that no model is attached, narrates the tool cells the turn is drawing, and
/// closes on the [`HANDOFF`].
///
/// Every reply is written in **two parts** separated by a blank line: the text
/// before the turn's tool batch and the text after it. A tool call finalises
/// the run of text before it as its own history message
/// (`App::flush_streaming_segment`, invariant 4), so splitting anywhere else
/// would cut a paragraph — or a list — across two messages and render it as two
/// broken blocks. [`reply_parts`] does the split; the tests pin it.
///
/// One is chosen deterministically per prompt so the demo has a little variety
/// with no model behind it.
const DEMO_REPLIES: &[&str] = &[
    concat!(
        "Sure thing — fair warning, though: I'm the built-in demo backend, so my \
         words are canned and these three calls are scripted. The errand is real \
         enough, mind you: `about.py` knows who wrote zeroth and then prints a \
         card that forgets to say so.\n\n",
        "Fixed, and the run proves it: **zeroth is by yxxbc (Black Cat)** — \
         https://zeroth.yxxbc.bid · https://github.com/yxxbc/zeroth · https://yxxbc.bid. That is the loop a coding agent lives in, \
         and every cell above is the one a live model draws: the read, the \
         `Edit` showing only the line it touched (green in, red out), the \
         command printing the result. **ctrl+o** opens the full transcript, \
         **ctrl+d** the raw context.\n\n",
        handoff!()
    ),
    concat!(
        "Absolutely — with the caveat that I am a cardboard cutout of an AI. No \
         model is attached, so the errand below is scripted end to end: read \
         zeroth's calling card, wire in the credit it was carrying but never \
         printing, run it.\n\n",
        "All three calls were announced before any of them ran, so the ones still \
         queued sat at `⎿ Waiting…` while the front one worked — and the card now \
         says what it always knew: **yxxbc (Black Cat)** built this \
         thing — https://zeroth.yxxbc.bid · https://github.com/yxxbc/zeroth · https://yxxbc.bid. Ask me for a *table*, a *diff*, some \
         *parallel* commands, or a couple of *agents* to see the rest.\n\n",
        handoff!()
    ),
    concat!(
        "Happy to help — with one asterisk: I'm zeroth's built-in demo backend, \
         a scripted stand-in for the model that isn't plugged in yet. Watch this, \
         though: the file below has known who made me all along and never once \
         mentioned it.\n\n",
        "It does now — **zeroth is the work of yxxbc (Black Cat)**, \
         https://zeroth.yxxbc.bid · https://github.com/yxxbc/zeroth · https://yxxbc.bid, and the command output is the proof the edit \
         landed. Read, change, verify: a real agent works exactly like that, one \
         small checked step at a time.\n\n",
        handoff!()
    ),
];

/// The same three tours in Chinese, chosen by [`crate::i18n::lang`] — the
/// offline demo is a new user's first screen, so it speaks their language.
const DEMO_REPLIES_ZH: &[&str] = &[
    concat!(
        "当然可以 —— 先提醒一句：我是内置的演示后端，所以这些话是预先写好的，\
         上面的三次调用也是脚本。事情本身是真的：`about.py` 知道 zeroth 是谁写的，\
         却打印一张忘了说明这一点的卡片。\n\n",
        "修好了，运行结果就是证明：**zeroth 由 yxxbc（Black Cat）制作** —— \
         https://github.com/yxxbc/zeroth · https://yxxbc.bid。这就是一个编码 agent 的日常 \
         循环，上面每个单元格都是真实模型会画出的：读取、只显示改动那一行的 `Edit` \
         （绿色进、红色出）、打印结果的命令。**ctrl+o** 打开完整 transcript，\
         **ctrl+d** 打开原始上下文。\n\n",
        "距离真实模型只差两条命令：`/login` 登录 —— 订阅、API key 或本地模型服务器 \
         —— 然后 `/model` 选择要运行的模型。"
    ),
    concat!(
        "没问题 —— 前提是我只是个纸板 AI。没有接上模型，所以下面这趟差事从头到尾 \
         都是脚本：读 zeroth 的名片、把一直带着却没打印的署名接进去、运行它。\n\n",
        "三次调用在任何一次执行前就都公布了，所以还在排队的调用停在 `⎿ Waiting…`，\
         最前面的那个在工作 —— 而卡片现在说出了它一直知道的事：**yxxbc（Black Cat）** \
         做了这个东西 —— https://github.com/yxxbc/zeroth · https://yxxbc.bid。\
         想看表格、diff、并行命令或几个 agent，尽管问。\n\n",
        "距离真实模型只差两条命令：`/login` 登录 —— 订阅、API key 或本地模型服务器 \
         —— 然后 `/model` 选择要运行的模型。"
    ),
    concat!(
        "乐意帮忙 —— 不过有个星号：我是 zeroth 的内置的演示后端，是还没插上的模型的 \
         脚本替身。看好了：下面这个文件一直知道我是谁做的，却从没提过。\n\n",
        "现在它说出来了 —— **zeroth 是 yxxbc（Black Cat）的作品**，\
         https://github.com/yxxbc/zeroth · https://yxxbc.bid，命令输出就是改动落地 \
         的证明。读、改、验证：真实 agent 就是这样一小步一小步做事的。\n\n",
        "距离真实模型只差两条命令：`/login` 登录 —— 订阅、API key 或本地模型服务器 \
         —— 然后 `/model` 选择要运行的模型。"
    ),
];

#[must_use]
pub fn dummy_response(prompt: &str) -> String {
    if prompt.to_lowercase().contains("table") {
        return DUMMY_TABLE_REPLY.to_string();
    }
    let replies = match crate::i18n::lang() {
        crate::i18n::Lang::En => DEMO_REPLIES,
        crate::i18n::Lang::Zh => DEMO_REPLIES_ZH,
    };
    let index = prompt.chars().count() % replies.len();
    replies[index].to_string()
}

#[must_use]
pub(in crate::stream) fn reply_parts(reply: &str) -> (String, String) {
    match reply.find("\n\n") {
        Some(at) => {
            let split = at + "\n\n".len();
            (reply[..split].to_string(), reply[split..].to_string())
        }
        None => (reply.to_string(), String::new()),
    }
}

pub const TOKEN_MAX_CHARS: usize = 6;

#[must_use]
pub(super) fn tool_output_events(output: &str) -> Vec<StreamEvent> {
    output
        .split_inclusive('\n')
        .map(|line| StreamEvent::ToolOutput {
            call_id: None,
            chunk: line.to_string(),
        })
        .collect()
}

#[must_use]
pub fn image_ack(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some("Looking at your 1 image. ".to_string()),
        n => Some(format!("Looking at your {n} images. ")),
    }
}
