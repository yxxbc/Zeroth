//! The dummy's canned replies, plus the primitives every scripted turn is built
//! from: choose a reply, split it for streaming, acknowledge attached images,
//! and convert a canned tool output into `ToolOutput` deltas.
//!
//! These replies are the only voice an offline session has, so they earn their
//! place: each narrates the demo it belongs to and closes on the hand-off
//! ([`HANDOFF`]) — the two commands that replace the dummy with a real model
//! (`docs/architecture/dummy-backend.md`).

use super::super::StreamEvent;

/// The closing sentence of every user-facing demo: with no provider
/// configured, the dummy *is* the session, and the way out is `/login` (a
/// subscription, a pasted key, or a local model server —
/// `docs/providers/local-models.md`) followed by `/model`.
///
/// It is a macro rather than a `const` so the reply literals can pull it in with
/// [`concat!`]: one source of truth that is still a `&'static str` at compile
/// time.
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

/// The markdown-table demo, played for a prompt that says "table" (opt-in, the
/// way "parallel" opts into the batch demo): prose, a ten-row GFM table whose
/// cells carry `` `code` `` spans beside a two-column-wide status emoji, then
/// closing prose.
///
/// Its turn is text only. A thinking phase or a tool call would split the reply
/// and flush the block early, and the point is to watch the whole table form in
/// the strip and commit once at the close
/// (`docs/ui/table-streaming.md`). That is also the shape of the reported
/// blank-band regression — the strip drops from the tall forming table to a
/// single row in the same frame the block flushes — which the smoke suite
/// guards by requiring the box to stay flush at the bottom.
///
/// The emoji make it the emoji-table case as well: a wide grapheme costs two
/// terminal columns, so measuring one wrong tears the grid's right border out of
/// line — the reported "emoji cuts the table". The smoke suite therefore
/// asserts every grid row has the same width.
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

/// The one prompt word that switches to the table demo — opt-in, like
/// "parallel" switches to the batch.
const TABLE_CUE: &str = "table";

/// The demo for `prompt`: the table reply when it asks for one, else one of the
/// three tours picked by the prompt's length, so an offline session has a little
/// variety without a model behind it.
#[must_use]
pub fn dummy_response(prompt: &str) -> String {
    if prompt.to_lowercase().contains(TABLE_CUE) {
        return DUMMY_TABLE_REPLY.to_string();
    }
    let tours = match crate::i18n::lang() {
        crate::i18n::Lang::En => DEMO_REPLIES,
        crate::i18n::Lang::Zh => DEMO_REPLIES_ZH,
    };
    let which = prompt.chars().count() % tours.len();
    tours[which].to_string()
}

/// Splits `reply` at its first blank line: everything up to and including the
/// separator is the text before the turn's tool batch, the rest is the text
/// after it. A reply with no blank line is all "before".
#[must_use]
pub(in crate::stream) fn reply_parts(reply: &str) -> (String, String) {
    const BLANK_LINE: &str = "\n\n";
    let Some(at) = reply.find(BLANK_LINE) else {
        return (reply.to_string(), String::new());
    };
    let (before, after) = reply.split_at(at + BLANK_LINE.len());
    (before.to_string(), after.to_string())
}

pub const TOKEN_MAX_CHARS: usize = 6;

#[must_use]
pub(super) fn tool_output_events(output: &str) -> Vec<StreamEvent> {
    // One event per line, newline kept, so the cell shows the dump growing line
    // by line instead of appearing whole.
    let mut events = Vec::new();
    for line in output.split_inclusive('\n') {
        events.push(StreamEvent::ToolOutput {
            call_id: None,
            chunk: line.to_string(),
        });
    }
    events
}

/// The dummy's acknowledgement of `count` attached images — `None` for none, so
/// the caller prepends nothing. One image reads naturally in the singular.
#[must_use]
pub fn image_ack(count: usize) -> Option<String> {
    const ONE: &str = "Looking at your 1 image. ";
    if count == 0 {
        return None;
    }
    if count == 1 {
        return Some(ONE.to_string());
    }
    Some(format!("Looking at your {count} images. "))
}
