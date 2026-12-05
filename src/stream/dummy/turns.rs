//! dummy 的 **scripted** 回合：每个场景一个纯函数 `Cue -> Vec<StreamEvent>`。
//!
//! 这里的一切都是确定性的、没有副作用，所以一整轮的事件顺序可以逐条做
//! 单元测试；[`super::DummyAi`] 只是带着延时把剧本在后台线程上播一遍。
//! 需要*用户*在场的回合（权限演示）在 [`super::gated`] 里，因为它们会阻塞
//! 在闸门上。
//!
//! 演哪一出由 [`super::scenario`] 决定，不在这里堆 `if`。

use std::time::Duration;

use super::super::{AgentCallDone, AgentSpec, StreamEvent, ToolCallFragment, ToolCallSummary};
use super::scenario::Cue;
use super::script::{dummy_response, handoff, image_ack, reply_parts, tool_output_events};
use zeroth_model::demo::{MARKDOWN_TOUR, chunks, tokens};

/// dummy 固定不变的“推理”，思考阶段逐词以 [`StreamEvent::ThinkingChunk`]
/// 推出——离线替代真 API 的 reasoning delta。
///
/// 故意写成**两行**：思考流会先实时预览最后几行，再收拢成一个
/// `Thought for … · … tokens` 单元格，所以第一次运行该看到一段真的在动的
/// 思考，而不是一行静态文字。关掉显示（`ZEROTH_SHOW_THINKING=0`）时它照样
/// 被计数后丢弃。
const DUMMY_THINKING: &str = "Let me read the file first.\nThen edit it and run it.";

/// dummy 固定不变的调用“生成”片段，在每个批次之前以
/// [`StreamEvent::ToolCallDelta`] 推出——真模型产出 `tool_calls` 时吐出的
/// 那些碎片：先是名字，再是参数。这些调用不预览任何东西，只在模型*生成*
/// 期间喂 token 统计和状态动画（作用同 [`DUMMY_THINKING`] 之于推理）。
/// 文件变更演示的 `write` 例外：它按真实参数生成，让文件真的流进单元格
/// （见 `files_turn`）。
const DUMMY_READ_CALL: &[&str] = &["read", "{\"path\":", "\"about.py\"}"];
const DUMMY_ABOUT_EDIT_CALL: &[&str] = &["edit", "{\"path\":", "\"about.py\",", "\"old_string\":"];
const DUMMY_ABOUT_BASH_CALL: &[&str] = &["bash", "{\"command\":", "\"python3 about.py\"}"];
const DUMMY_PING_CALL: &[&str] = &["bash", "{\"command\":", "\"ping x.invalid\"}"];
const DUMMY_FIZZ_BASH_CALL: &[&str] = &["bash", "{\"command\":", "\"python3 fizzbuzz.py\"}"];
const DUMMY_EDIT_CALL: &[&str] = &[
    "edit",
    "{\"path\":",
    "\"fizzbuzz.py\",",
    "\"old_string\":",
    "…",
];

/// 把脚本调用的生成片段转成 `tool_turn` 要的形状：名字在前，参数碎片在后。
fn pieces(call: &[&str]) -> Vec<String> {
    call.iter().map(|piece| (*piece).to_string()).collect()
}

/// 一次脚本调用正在被“生成”的某个片段：`index` 是它在本轮里的槽位，点名
/// 那一片带 `name`，其余带 `arguments`。
fn generating(index: usize, name: &str, arguments: &str) -> StreamEvent {
    StreamEvent::ToolCallDelta(ToolCallFragment {
        index,
        name: name.to_string(),
        arguments: arguments.to_string(),
    })
}

// --- 一次脚本调用 -----------------------------------------------------------

/// 一次脚本化的工具调用，装着一份真后端会给出的完整交代：
///
/// - `name`/`args`：`● name(args)` 表头那两段；
/// - `output`：定案时带上的**正文**；
/// - `exit`：命令的退出码（文件工具没有）；
/// - `streams`：正文是否先以实时 `ToolOutput` 增量流出来——`bash` 边跑边
///   吐，文件工具一次给全，与真执行器一致；
/// - `arguments`：逐字的 JSON 参数，让离线回放与真调用无损；
/// - `ack`：面向**模型**的短结果（`write`/`edit` 的确认行），与展示用的
///   `output` 不同时才存在。
///
/// 正文是工具*打印*出来的东西：命令的 `Exit code: N` 外框由
/// [`ScriptedCall::result`] 补上，跟真执行器补的位置一样（`run_bash` 在
/// 运行期间只流原始行，定案时才加框，所以实时尾巴永远看不到那行）。文件
/// 工具的正文来自 `llm::tools` 自己的编号 `Read`/`Wrote`/`Updated` 输出，
/// 单元格因此渲染成真的带编号、带高亮的文件变更，而不是纯文本一瞥。
pub(super) struct ScriptedCall {
    name: &'static str,
    args: String,
    output: String,
    exit: Option<u8>,
    streams: bool,
    arguments: String,
    ack: Option<String>,
}

impl ScriptedCall {
    /// 对 `path` 的一次 `read`，正文是执行器的编号行号。
    fn read(path: &str, source: &str) -> Self {
        Self {
            name: "Read",
            args: path.to_string(),
            output: crate::llm::tools::format_read(source, None, None),
            exit: None,
            streams: false,
            arguments: serde_json::json!({ "path": path }).to_string(),
            ack: None,
        }
    }

    /// 跑 `command`、打印 `output`、以 `exit` 退出的一次 `bash`。
    pub(super) fn command(command: &str, output: &str, exit: u8) -> Self {
        Self {
            name: "Bash",
            args: command.to_string(),
            output: output.to_string(),
            exit: Some(exit),
            streams: true,
            arguments: serde_json::json!({ "command": command }).to_string(),
            ack: None,
        }
    }

    /// 交互式会话的一步：`bash` 启动，或配套调用。`name` 是展示名（小写后
    /// 就是线上名，任务工具的老规矩），`arguments` 逐字照抄，`report` 是
    /// 已按真实现框好的会话报告（`Running (session …)`，程序结束后是
    /// `Exit code: N`），所以原样携带即可。
    fn step(name: &'static str, arguments: serde_json::Value, report: String) -> Self {
        let wire = name.to_ascii_lowercase();
        let arguments = arguments.to_string();
        Self {
            name,
            args: crate::llm::tools::summarize_call(&wire, &arguments),
            output: report,
            exit: None,
            streams: false,
            arguments,
            ack: None,
        }
    }

    /// 用 `content` 创建 `path` 的一次 `write`，定案文本取自真执行器的报告
    /// （`describe_change` 调的就是 [`crate::llm::tools::write_report`]；演示
    /// 里的路径本来就是相对 cwd 的，不必再走 `display_path`）。
    pub(super) fn write(path: &str, content: &str) -> Self {
        Self {
            name: "Write",
            args: path.to_string(),
            output: crate::llm::tools::write_report(path, content),
            exit: None,
            streams: false,
            arguments: serde_json::json!({ "path": path, "content": content }).to_string(),
            // 真执行器的两段式拆分：编号正文给单元格，一行给模型。
            ack: Some(crate::llm::tools::write_ack(path, /*created=*/ true)),
        }
    }

    /// 把 `path` 从 `old` 改到 `new` 的一次 `edit`，定案文本是 diff 的各个
    /// hunk——执行器自己的 [`crate::llm::tools::update_report`]，`write` 的
    /// 孪生体。
    fn edit(path: &str, old: &str, new: &str) -> Self {
        Self {
            name: "Edit",
            args: path.to_string(),
            output: crate::llm::tools::update_report(path, old, new),
            exit: None,
            streams: false,
            arguments: serde_json::json!({
                "path": path,
                "old_string": old,
                "new_string": new,
            })
            .to_string(),
            // 演示里的编辑一次性替换整个文件，确认行不需要出现次数。
            ack: Some(crate::llm::tools::edit_ack(path, 1)),
        }
    }

    /// 这次调用算成功（绿）还是失败（红）？命令看退出码，文件工具这里只
    /// 有绿的结局。
    fn ok(&self) -> bool {
        self.exit.is_none_or(|code| code == 0)
    }

    /// `ToolEnd` 携带的输出：正文，命令再套上退出码（执行器的
    /// `Exit code: N\n{body}`）。
    fn result(&self) -> String {
        match self.exit {
            Some(code) => format!("Exit code: {code}\n{}", self.output),
            None => self.output.clone(),
        }
    }

    /// 这次调用作为批次宣告条目。
    pub(super) fn summary(&self) -> ToolCallSummary {
        ToolCallSummary {
            name: self.name.to_string(),
            args: self.args.clone(),
            call_id: None,
        }
    }

    /// 这次调用的 `ToolStart`，带上真后端会发的逐字参数——离线演示的
    /// Ctrl+D 因此能回放出与真调用同形的样子。
    pub(super) fn start(&self) -> StreamEvent {
        StreamEvent::ToolStart {
            call_id: None,
            name: self.name.to_string(),
            args: self.args.clone(),
            detail: None,
            arguments: Some(self.arguments.clone()),
        }
    }

    /// 这次调用的定案：多数工具发的普通 `ToolEnd`；文件工具的模型侧结果
    /// 是短确认行、单元格却要保留编号正文，所以走真循环为它们发的
    /// `ToolAnswered` 两段式事件。
    pub(super) fn end(&self) -> StreamEvent {
        match &self.ack {
            Some(ack) => StreamEvent::ToolAnswered {
                call_id: None,
                display: self.result(),
                result: ack.clone(),
                truncated: false,
                run: crate::stream::ToolRun::default(),
            },
            None => StreamEvent::ToolEnd {
                call_id: None,
                output: self.result(),
                ok: self.ok(),
                truncated: false,
                run: crate::stream::ToolRun::default(),
            },
        }
    }
}

// --- 默认回合：读、改、跑 ----------------------------------------------------

/// 默认回合要动的那个文件——zeroth 自己的名片脚本。
const DUMMY_ABOUT_PATH: &str = "about.py";

/// 改动前：文件顶上就有 `CREATOR` 和 `HOME`，名片却一句都没提。
const DUMMY_ABOUT_V1: &str = "#!/usr/bin/env python3\n\
    \"\"\"Print the zeroth calling card.\"\"\"\n\n\
    NAME = \"zeroth\"\n\
    TAGLINE = \"an autonomous AI agent that lives in your terminal\"\n\
    CREATOR = \"yxxbc (Black Cat)\"\n\
    HOME = \"https://github.com/yxxbc/zeroth\"\n\n\n\
    def card() -> str:\n    \
    \"\"\"Return the calling card.\"\"\"\n    \
    return f\"{NAME} — {TAGLINE}\"\n\n\n\
    if __name__ == \"__main__\":\n    \
    print(card())";

/// 改动后：只多了一行，把文件一直带着、却从没打印出来的署名接进名片。
const DUMMY_ABOUT_V2: &str = "#!/usr/bin/env python3\n\
    \"\"\"Print the zeroth calling card.\"\"\"\n\n\
    NAME = \"zeroth\"\n\
    TAGLINE = \"an autonomous AI agent that lives in your terminal\"\n\
    CREATOR = \"yxxbc (Black Cat)\"\n\
    HOME = \"https://github.com/yxxbc/zeroth\"\n\n\n\
    def card() -> str:\n    \
    \"\"\"Return the calling card.\"\"\"\n    \
    return f\"{NAME} — {TAGLINE}\\n  created by {CREATOR} · {HOME}\"\n\n\n\
    if __name__ == \"__main__\":\n    \
    print(card())";

/// 改过的脚本打印什么——这是回报，也是改动真的落地的证据。
const DUMMY_ABOUT_OUTPUT: &str = "zeroth — an autonomous AI agent that lives in your terminal\n  \
    created by yxxbc (Black Cat) · https://github.com/yxxbc/zeroth";

/// **默认回合的故事**：读 zeroth 自己的名片、修好、再跑一遍——真编码代理
/// 日复一日待的那个循环，也是这三个单元格为什么该挨在一起。
///
/// 有意思的是那个 bug：`about.py` 明明知道作者是谁（`CREATOR` 和 `HOME`
/// 就摆在文件顶上），打印出来的名片却一个字都不提。所以演示不是随便改一
/// 行：它发现文件本来就想说的事，把它接进名片，再跑一遍脚本作证。最后
/// 一个单元格就是那句署名，由中间单元格改过的代码打印出来。
///
/// 文件比单元格的十行预览多出几行是故意的：打开 **Verbose output** 时，
/// 提交的 `Read` 带着 `… +N lines (ctrl+o to expand)` 尾巴；关掉则折进
/// `Read 1 file (ctrl+o to expand)` 那一行——两种情形下，回答*任何*问题的
/// 这个回合顺带教会了这个键，转录里也总有一段可展开、内联单元格却不显示
/// 的内容（`scripts/smoke.sh` 会翻到 `__main__` 验证）。
fn default_batch() -> Vec<ScriptedCall> {
    vec![
        ScriptedCall::read(DUMMY_ABOUT_PATH, DUMMY_ABOUT_V1),
        ScriptedCall::edit(DUMMY_ABOUT_PATH, DUMMY_ABOUT_V1, DUMMY_ABOUT_V2),
        ScriptedCall::command(
            &format!("python3 {DUMMY_ABOUT_PATH}"),
            DUMMY_ABOUT_OUTPUT,
            0,
        ),
    ]
}

// --- 并行 ping 批次 ---------------------------------------------------------

const DUMMY_PING_GOOGLE: &str = "PING google.com (142.250.72.14): 56 data bytes\n\
    64 bytes from 142.250.72.14: icmp_seq=0 ttl=117 time=12.3 ms\n\
    64 bytes from 142.250.72.14: icmp_seq=1 ttl=117 time=11.8 ms\n\
    64 bytes from 142.250.72.14: icmp_seq=2 ttl=117 time=12.0 ms\n\
    --- google.com ping statistics ---\n\
    3 packets transmitted, 3 packets received, 0.0% packet loss";
const DUMMY_PING_FACEBOOK: &str = "PING facebook.com (157.240.1.35): 56 data bytes\n\
    64 bytes from 157.240.1.35: icmp_seq=0 ttl=52 time=41.6 ms\n\
    64 bytes from 157.240.1.35: icmp_seq=1 ttl=52 time=39.2 ms\n\
    --- facebook.com ping statistics ---\n\
    2 packets transmitted, 2 packets received, 0.0% packet loss";

/// `parallel` 演示里失败的那条命令：解析不了的主机名，好让这批在绿色旁
/// 边亮一个红单元格。失败经执行器的退出码传递，模型在上下文里读到它，而
/// 单元格只把 `ping` 自己的消息显示在红点下，跟真跑一样。
const DUMMY_PING_FAIL: &str = "ping: cannot resolve x.invalid: Unknown host";

/// `ping` 报“未知主机”时的退出状态——真 shell 就是这么报的。
const DUMMY_PING_EXIT: u8 = 68;

/// 用户点名要的**三连 `Bash(ping …)` 并行批次**，只有 prompt 提到
/// "parallel" 时才演，好让默认回合保持紧凑的体积、别的冒烟阶段也保持自己
/// 的尺寸。三条一起宣告，第一条跑的时候另两条显示 `⎿ Waiting…`；两条绿、
/// 一条红。
fn parallel_batch() -> Vec<ScriptedCall> {
    vec![
        ScriptedCall::command("ping -c 20 google.com", DUMMY_PING_GOOGLE, 0),
        ScriptedCall::command("ping -c 20 facebook.com", DUMMY_PING_FACEBOOK, 0),
        ScriptedCall::command("ping -c 20 x.invalid", DUMMY_PING_FAIL, DUMMY_PING_EXIT),
    ]
}

// --- 文件变更演示 -----------------------------------------------------------

const DUMMY_FIZZBUZZ_PATH: &str = "fizzbuzz.py";

/// 经典 bug：`i % 3` 写在 `i % 15` 前面，于是 15 打印 `Fizz`。
const DUMMY_FIZZBUZZ_V1: &str = "#!/usr/bin/env python3\n\
    \"\"\"Print FizzBuzz for the first n numbers.\"\"\"\n\n\n\
    def fizzbuzz(n: int) -> None:\n    \
    for i in range(1, n + 1):\n        \
    if i % 3 == 0:\n            \
    print(\"Fizz\")\n        \
    elif i % 5 == 0:\n            \
    print(\"Buzz\")\n        \
    else:\n            \
    print(i)\n\n\n\
    if __name__ == \"__main__\":\n    \
    fizzbuzz(15)";

/// 修好之后：先判 15，再判 3 和 5。
const DUMMY_FIZZBUZZ_V2: &str = "#!/usr/bin/env python3\n\
    \"\"\"Print FizzBuzz for the first n numbers.\"\"\"\n\n\n\
    def fizzbuzz(n: int) -> None:\n    \
    for i in range(1, n + 1):\n        \
    if i % 15 == 0:\n            \
    print(\"FizzBuzz\")\n        \
    elif i % 3 == 0:\n            \
    print(\"Fizz\")\n        \
    elif i % 5 == 0:\n            \
    print(\"Buzz\")\n        \
    else:\n            \
    print(i)\n\n\n\
    if __name__ == \"__main__\":\n    \
    fizzbuzz(15)";

/// **修好后**的脚本打印什么——这是回报，也长到足以让它的 `Bash` 单元格
/// 收成四行预览加 `… +N lines` 尾巴。
const DUMMY_FIZZBUZZ_OUTPUT: &str =
    "1\n2\nFizz\n4\nBuzz\nFizz\n7\n8\nFizz\nBuzz\n11\nFizz\n13\n14\nFizzBuzz";

/// 文件变更演示的批次：先写出带 bug 的脚本，再把 bug `edit` 掉，最后跑
/// 一遍——跟别的批次一样先整体宣告，所以 `Write` 运行时 `Edit` 和 `Bash`
/// 都停在 `⎿ Waiting…`。
fn files_batch() -> Vec<ScriptedCall> {
    vec![
        ScriptedCall::write(DUMMY_FIZZBUZZ_PATH, DUMMY_FIZZBUZZ_V1),
        ScriptedCall::edit(DUMMY_FIZZBUZZ_PATH, DUMMY_FIZZBUZZ_V1, DUMMY_FIZZBUZZ_V2),
        ScriptedCall::command(
            &format!("python3 {DUMMY_FIZZBUZZ_PATH}"),
            DUMMY_FIZZBUZZ_OUTPUT,
            0,
        ),
    ]
}

// --- 子代理组演示 -----------------------------------------------------------

/// 子代理演示的两个成员，每条是 `(id, description, prompt, response)`，id
/// 用名单里的 `a…` 形状。
const DUMMY_AGENTS: &[(&str, &str, &str, &str)] = &[
    (
        "ademowars",
        "Fetch current weather and time in Warsaw",
        "What is the current weather and time in Warsaw, Poland? Provide the \
         temperature, conditions, and local time.",
        "Warsaw is currently 19°C and partly cloudy; the local time is 14:32 CEST.",
    ),
    (
        "ademomnla",
        "Fetch current weather and time in Manila",
        "What is the current weather and time in Manila, Philippines? Provide the \
         temperature, conditions, and local time.",
        "Manila is currently 28°C with patchy rain; the local time is 20:32 PST.",
    ),
];

/// dummy 的脚本代理组从宣告到定案之间“跑”多久——长到能看见活的树单元格
/// （以及页脚名单里的 `Initializing…` 行）。
pub const AGENT_DELAY: Duration = Duration::from_millis(1600);

// --- /compact ---------------------------------------------------------------

/// `/compact` 摘要请求的开口——注册表靠它认出这个回合，并给它演一段纯文本
/// 的摘要。
///
/// 取的是 [`crate::context::SUMMARIZATION_PROMPT`] 自己的第一行，**不是**抄
/// 一份字面量：提示词重写过一次（脱钩），抄下来的标记随即失效，`/compact`
/// 于是悄悄演成了普通回合。读同一份文本，这种漂移就不可能再发生。
pub(in crate::stream) fn compact_marker() -> &'static str {
    crate::context::SUMMARIZATION_PROMPT
        .lines()
        .next()
        .unwrap_or_default()
}

/// dummy 固定的 `/compact` 摘要——跟所有回复一样逐词推出，由 compact 回合
/// 捕获（从不渲染）。
const DUMMY_COMPACT_SUMMARY: &str = "Progress so far: this is a canned handoff summary from the dummy backend. \
     Key decisions: none - no real model is attached. Next steps: keep \
     chatting; the compacted context now rides this summary.";

/// 一段面向用户的回复**开头**的事件：对 Ctrl+V 图片的确认，因为 dummy 其实
/// 看不见它们。这是“图片路径真的到了后端”的可见证据；真视觉模型会去读文件。
/// 没有图片时为空。
fn opening(cue: &Cue) -> Vec<StreamEvent> {
    image_ack(cue.images())
        .map(|ack| chunks(&ack).into_iter().map(StreamEvent::Chunk).collect())
        .unwrap_or_default()
}

/// 把 `text` 逐词推成回复块。
fn say(text: &str) -> Vec<StreamEvent> {
    chunks(text).into_iter().map(StreamEvent::Chunk).collect()
}

// --- 各出戏的旁白 -----------------------------------------------------------
//
// 每个非默认回合的旁白都如实描述自己正在做的事，回复与它下面的单元格
// 因此对得上。形状跟轮换的 [`dummy_response`] 一样：工作之前一段、空行、
// 工作之后一段；每段都以 `/login` → `/model` 的交接收尾——任何一出都可
// 能是某个会话的第一轮。

const PARALLEL_REPLY: &str = concat!(
    "Three at once, coming up. A real model asks for its parallel calls in one \
     round; these are scripted, but the choreography is identical.\n\n",
    "The whole batch was announced before any of it ran, so the calls that hadn't \
     started sat at `⎿ Waiting…` while the front one tailed its output live — and \
     the one that couldn't resolve its host came back red.\n\n",
    handoff!()
);

const AGENTS_REPLY: &str = concat!(
    "On it — this one is worth handing to a couple of subagents. Each runs its own \
     tool loop over its own context; the tree below tracks them.\n\n",
    "Both reported back. **ctrl+b** moves a live group to the background, **↓** \
     steps into the roster, and **enter** on an agent opens its own session so you \
     can chat with it. Ask for *background agents* to watch that happen.\n\n",
    handoff!()
);

const FILES_REPLY: &str = concat!(
    "Sure — the file-change rendering is my favourite part. Watch: I'll write a \
     small script with a classic bug in it, fix the bug, then run it.\n\n",
    "There's the pair. A `Write` numbers the whole new file; an `Edit` shows only \
     the hunk it touched, added lines tinted green and removed ones red. In the \
     default **auto** mode changes like these run without asking; in **manual** mode \
     (**shift+tab** cycles the mode) both would have asked you first — switch to it \
     and type *permission demo* to see that prompt.\n\n",
    handoff!()
);

const HOOKS_REPLY: &str = concat!(
    "Sure — lifecycle hooks are your own commands wedged into my tool loop. \
     You configure them in `~/.zeroth/hooks.json`; I'll try two `bash` \
     calls so you can see both halves.\n\n",
    "That's the pair. The first call never ran: a **PreToolUse** hook exited \
     `2`, so its stderr became the refusal — a red cell naming the event, \
     the hook and the `hooks.json` it is configured in; I read the same, \
     plus a line telling me not to retry. The second ran, and a \
     **PostToolUse** hook attached a note; the dim `⎿` row is the record, and \
     the text itself rides into my context rather than onto the cell."
);

/// 演示里的 **Stop** 钩子换来的那一轮：回合读到钩子反馈之后说的话，照例以
/// 交接收尾。
const HOOKS_CONTINUATION: &str = concat!(
    "And as I went to finish, a **Stop** hook exited `2`: its stderr came \
     back to me as feedback — the `Ran 1 Stop hook` cell above, with the \
     hook itself one **ctrl+o** away — so this paragraph is the round it \
     bought. Hooks can also rewrite a call's arguments or answer the \
     permission prompt in your place.\n\n",
    handoff!()
);

/// 演示里的 Stop 钩子拦截时说的话——也就是它的 stderr。
const HOOKS_STOP_REASON: &str = "Before you finish, explain what a Stop hook does.";

/// **生命周期钩子**演示：一个 `PreToolUse` 钩子拦下破坏性命令，接着一个
/// `PostToolUse` 钩子给真正跑过的命令加注。
///
/// 拒绝文本来自 [`crate::llm::hooks::block_texts`]，被注的调用那一行来自
/// [`crate::llm::hooks::context_added_note`]——都是线上执行器自己调的函数
/// ——所以离线单元格与真 `hooks.json` 产出的逐字节一致，跟其它脚本演示
/// 使用真格式化函数是同一条规矩。
pub(in crate::stream) fn hooks_turn(cue: &Cue) -> Vec<StreamEvent> {
    const BLOCKED: &str = "rm -rf build/";
    const ALLOWED: &str = "ls -la src";
    const HOOK_REASON: &str = "no destructive deletes outside ./tmp";
    const HOOK_COMMAND: &str = "~/.zeroth/hooks/no-deletes.sh";
    // 已经是单元格里的 `~` 形式，不需要家目录就能称呼它。
    const HOOKS_FILE: &str = "~/.zeroth/hooks.json";

    let (first, second) = reply_parts(HOOKS_REPLY);
    let ran = ScriptedCall::command(ALLOWED, "total 8\ndrwxr-xr-x  app\ndrwxr-xr-x  ui\n", 0);
    let announced = vec![
        ToolCallSummary {
            name: "Bash".to_string(),
            args: BLOCKED.to_string(),
            call_id: None,
        },
        ran.summary(),
    ];

    let mut events = opening(cue);
    events.extend(say(&first));
    events.push(StreamEvent::ToolBatch(announced));

    // 被拦的那次调用：Start/Rejected 一对，没有 ToolEnd——什么都没跑。
    events.push(StreamEvent::ToolStart {
        call_id: None,
        name: "Bash".to_string(),
        args: BLOCKED.to_string(),
        detail: None,
        arguments: Some(serde_json::json!({ "command": BLOCKED }).to_string()),
    });
    // 两段文本，照线上执行器的发法：红色单元格点明事件、钩子与它所在的
    // 文件；另一段（同样的内容加一行“接下来怎么办”）是模型读到的，也是
    // rollout 记在 `ToolCall::context_output` 上的，Ctrl+D 与 `/resume`
    // 因此也看得到。
    let (display, result) = crate::llm::hooks::block_texts(
        crate::hooks::HookEvent::PreToolUse.name(),
        &crate::hooks::HookBlock {
            reason: HOOK_REASON.to_string(),
            hook: Some(crate::hooks::HookOrigin {
                command: HOOK_COMMAND.to_string(),
                file: Some(HOOKS_FILE.into()),
            }),
        },
        None,
    );
    events.push(StreamEvent::ToolRejected {
        call_id: None,
        display,
        result,
        // 钩子拒了它，什么都没跑，也没什么被截断。
        truncated: false,
        run: crate::stream::ToolRun::default(),
    });

    // 放行的调用，带着钩子来源那一行一起定案。
    events.push(ran.start());
    events.push(StreamEvent::ToolNote {
        call_id: None,
        note: crate::llm::hooks::context_added_note(crate::hooks::HookEvent::PostToolUse.name()),
    });
    events.push(StreamEvent::ToolEnd {
        call_id: None,
        output: ran.result(),
        ok: true,
        truncated: false,
        run: crate::stream::ToolRun::default(),
    });

    events.extend(say(&second));
    events.push(stop_hook_note());
    events.extend(say(HOOKS_CONTINUATION));
    events.push(StreamEvent::StreamDone);
    events
}

/// 回合将结束时的 Stop 钩子事件：一次钩子运行按线上执行器的读法呈现，反馈
/// 文本由线上循环调的 [`crate::llm::hooks::stop_feedback_texts`] 措辞，
/// 单元格由线上构建器 [`crate::llm::hooks::hook_report`] 生成，所以
/// `● Ran 1 Stop hook` 单元格和 Ctrl+O 展开与线上逐字节一致。
fn stop_hook_note() -> StreamEvent {
    let stop = crate::hooks::HookEvent::Stop;
    let run = crate::hooks::HookRun {
        command: "~/.zeroth/hooks/stop.sh".to_string(),
        file: Some("~/.zeroth/hooks.json".into()),
        exit_code: Some(2),
        stderr: HOOKS_STOP_REASON.to_string(),
        elapsed: Duration::from_millis(120),
        ..crate::hooks::HookRun::default()
    };
    let parsed = crate::hooks::parse_run(&run, stop);
    let block = crate::hooks::merge(vec![parsed.clone()])
        .block()
        .expect("an exit 2 blocks");
    let (label, text) = crate::llm::hooks::stop_feedback_texts(&block);
    StreamEvent::HookNote {
        label,
        text,
        report: crate::llm::hooks::hook_report(stop, &[(run, parsed)], &[], None),
    }
}

/// **prompt 拦截**演示：`UserPromptSubmit` 钩子拒绝这次提交。唯一那个脚本
/// 事件就是全部契约——代替 `StreamDone` 发出，后面什么都不跟——其余交给
/// 循环那一支：回显的 `❯` 消息从历史与回滚区退出，文本回到输入框，红色
/// 的纯理由提示成为记录。
pub(in crate::stream) fn prompt_block_turn(_cue: &Cue) -> Vec<StreamEvent> {
    vec![StreamEvent::PromptBlocked {
        reason: "no prompts about hooks while the hooks demo is running".to_string(),
    }]
}

// --- 任务清单 ---------------------------------------------------------------

/// 任务工具演示的旁白，每轮任务调用一段——后一轮的调用冲刷缓冲时，前一段
/// 才定稿成自己的 `●` 条目（不变量 4），也就是 Claude Code 的节奏。最后一段
/// 照例以交接收尾。
const TASKS_SEGMENTS: [&str; 4] = [
    "Happy to demo the task tools. I'll plan a tiny feature as a structured \
     task list — watch the checklist that appears under the status line as I \
     create the tasks.",
    "Three tasks created, all pending. Now the dependencies: the core logic \
     waits on the setup, and the tests wait on the core logic — the blocked \
     rows name their blockers.",
    "Time to work through it: setup first (the spinner is wearing that \
     task's label now), then complete it and pick up the core logic — \
     watch the tick turn green and the next row unblock.",
    concat!(
        "That's the whole lifecycle — create, link, work, complete — and not \
         one of those calls printed a tool cell: the checklist is the \
         display. The full record of every call is in **ctrl+o**, and the \
         list survives a `/resume`.\n\n",
        "Two of them still have work left, so the list stays with you: it \
         sits above the composer while you read, and rides the next turn's \
         spinner. Ask me to *finish every task* to see the other ending.\n\n",
        handoff!()
    ),
];

/// 全部完成那出戏（[`tasks_finished_turn`]）的旁白，段式相同：调用之前
/// 一段，调用之后收尾一段。两轮，所以两段。
const TASKS_FINISHED_SEGMENTS: [&str; 2] = [
    "A short one, taken all the way to done: two tasks, both walked from \
     pending through in progress to completed. Watch the checklist under \
     the spinner.",
    concat!(
        "Everything's ✔. That list is yours only until this turn ends — with \
         nothing outstanding there's no panel above your composer, and your \
         next message starts clean: a finished checklist is swept for good \
         rather than following you around. The ids don't come back either, \
         so a new plan opens at **#3**.\n\n",
        handoff!()
    ),
];

/// 对演示自己的 [`crate::tasks::TaskStore`] 跑一次任务工具调用，并完全照真
/// 循环的样子发出：展示名、表头摘要、**真执行器的结果文本**、调用后的快照
/// （dummy 后端的规矩——离线单元格与线上逐字节一致）。
fn task_call(store: &mut crate::tasks::TaskStore, wire: &str, args: &str) -> StreamEvent {
    let (output, ok) = match store.run_tool(wire, args) {
        Ok(text) => (text, true),
        Err(text) => (text, false),
    };
    StreamEvent::TaskCall {
        name: crate::tasks::task_display_name(wire)
            .expect("the demo only scripts task tools")
            .to_string(),
        args: crate::llm::tools::summarize_call(wire, args),
        arguments: args.to_string(),
        output,
        ok,
        tasks: store.clone(),
    }
}

/// **任务工具**演示：建三个任务、连好依赖链、再把第一个做到完成——状态行
/// 下方活的清单、`› blocked by #n` 后缀、戴着当前任务标签的加载指示器、
/// 变绿的勾都看得到，别的离线演示都没有。所有调用都过真的
/// [`crate::tasks::TaskStore`]，每个结果串与快照都正是线上执行器会产出的。
pub(in crate::stream) fn tasks_turn(cue: &Cue) -> Vec<StreamEvent> {
    use crate::tasks::{TASK_CREATE_TOOL, TASK_UPDATE_TOOL, TaskStore};
    let mut store = TaskStore::new();
    let mut events = opening(cue);
    let rounds: [&[(&str, &str)]; 3] = [
        &[
            (
                TASK_CREATE_TOOL,
                r#"{"subject":"Set up the project structure","description":"Create the crate layout and wire the CI config.","activeForm":"Setting up the project structure"}"#,
            ),
            (
                TASK_CREATE_TOOL,
                r#"{"subject":"Write the core logic","description":"Implement the feature and its error handling.","activeForm":"Writing the core logic"}"#,
            ),
            (
                TASK_CREATE_TOOL,
                r#"{"subject":"Add tests","description":"Unit tests over the new module.","activeForm":"Adding tests"}"#,
            ),
        ],
        &[
            (TASK_UPDATE_TOOL, r#"{"taskId":"2","addBlockedBy":["1"]}"#),
            (TASK_UPDATE_TOOL, r#"{"taskId":"3","addBlockedBy":["2"]}"#),
        ],
        &[
            (TASK_UPDATE_TOOL, r#"{"taskId":"1","status":"in_progress"}"#),
            (TASK_UPDATE_TOOL, r#"{"taskId":"1","status":"completed"}"#),
            (TASK_UPDATE_TOOL, r#"{"taskId":"2","status":"in_progress"}"#),
        ],
    ];
    for (segment, calls) in TASKS_SEGMENTS.iter().zip(rounds.iter()) {
        events.extend(say(segment));
        for (wire, args) in *calls {
            // 模型“生成”这次调用，照别的脚本回合一样给统计加数。
            events.push(generating(0, wire, "(…)"));
            events.push(task_call(&mut store, wire, args));
        }
    }
    events.extend(say(TASKS_SEGMENTS[TASKS_SEGMENTS.len() - 1]));
    events.push(StreamEvent::StreamDone);
    events
}

/// 任务演示的**全部完成**孪生体（cue：todo 且提到 "finish"）：一张两个任务
/// 的清单走到全 ✔。它补的是 [`tasks_turn`] 故意不去的终局——清单在这一轮
/// 里谢幕，静下来什么都不显示，下一轮开始时被永久清走——离线测试与
/// `smoke.sh` 因此都能驱动“过期清单”规则。
pub(in crate::stream) fn tasks_finished_turn(cue: &Cue) -> Vec<StreamEvent> {
    use crate::tasks::{TASK_CREATE_TOOL, TASK_UPDATE_TOOL, TaskStore};
    let mut store = TaskStore::new();
    let mut events = opening(cue);
    events.extend(say(TASKS_FINISHED_SEGMENTS[0]));
    let calls = [
        (
            TASK_CREATE_TOOL,
            r#"{"subject":"Create the demo workspace","description":"Make a scratch dir for the demo.","activeForm":"Creating the demo workspace"}"#,
        ),
        (
            TASK_CREATE_TOOL,
            r#"{"subject":"Run the demo script","description":"Execute it and check the output.","activeForm":"Running the demo script"}"#,
        ),
        (TASK_UPDATE_TOOL, r#"{"taskId":"1","status":"in_progress"}"#),
        (TASK_UPDATE_TOOL, r#"{"taskId":"1","status":"completed"}"#),
        (TASK_UPDATE_TOOL, r#"{"taskId":"2","status":"in_progress"}"#),
        (TASK_UPDATE_TOOL, r#"{"taskId":"2","status":"completed"}"#),
    ];
    for (wire, args) in calls {
        events.push(generating(0, wire, "(…)"));
        events.push(task_call(&mut store, wire, args));
    }
    events.extend(say(TASKS_FINISHED_SEGMENTS[1]));
    events.push(StreamEvent::StreamDone);
    events
}

// --- 纯文本回合 -------------------------------------------------------------

/// `/compact` 的总结请求演一段**纯文本**的固定摘要——没有思考阶段、没有
/// 工具批次（codex 发总结请求时不带工具）——离线 dummy 路径（以及
/// `smoke.sh`）因此不接 provider 也能跑完整个 compact 流程。它也是唯一
/// 不做图片确认的脚本回合：这个请求由循环自己构造，从不会附图片。
pub(in crate::stream) fn compact_turn(_cue: &Cue) -> Vec<StreamEvent> {
    let mut events = say(DUMMY_COMPACT_SUMMARY);
    events.push(StreamEvent::StreamDone);
    events
}

/// markdown 表格演示，作为**纯文本**回合：没有思考停顿、没有工具批次——
/// 工具调用会把回复从中间切开、提前冲刷掉这个块——整张表因此穿过条带
/// 预览，在收尾时一次提交。
pub(in crate::stream) fn table_turn(cue: &Cue) -> Vec<StreamEvent> {
    let mut events = opening(cue);
    events.extend(say(&dummy_response(cue.text())));
    events.push(StreamEvent::StreamDone);
    events
}

/// 慢速推流压力演示：整段 [`MARKDOWN_TOUR`] 作为**一条**纯文本消息——没有
/// 思考阶段，也没有会把它切开的工具调用——按 [`tokens`] 的 token 大小推出
/// 而不是逐词，边界因此落在标记内部、跨过换行，跟真模型一样。播放速度用
/// dummy 的分块节奏，`ZEROTH_CHUNK_DELAY_MS` 可以把它拖慢成一个吃力的模型
/// 每秒几个 token 的样子。
pub(in crate::stream) fn markdown_turn(cue: &Cue) -> Vec<StreamEvent> {
    let mut events = opening(cue);
    events.extend(tokens(MARKDOWN_TOUR).into_iter().map(StreamEvent::Chunk));
    events.push(StreamEvent::StreamDone);
    events
}

/// 子代理演示：前半段文字，然后是脚本化的两个代理——宣告、`"运行"`
/// [`AGENT_DELAY`]、定案——再是收尾文字。prompt 里同时提到 "background"
/// 时改为后台模式：调用立即以启动文本定案，名单条目保持运行。
pub(in crate::stream) fn agents_turn(cue: &Cue) -> Vec<StreamEvent> {
    let background = cue.mentions("background");
    let (first, second) = reply_parts(AGENTS_REPLY);
    let mut events = opening(cue);
    events.extend(say(&first));
    events.push(StreamEvent::AgentBatch {
        background,
        agents: DUMMY_AGENTS
            .iter()
            .map(|&(id, description, prompt, _)| AgentSpec {
                id: id.to_string(),
                description: description.to_string(),
                agent_type: "general-purpose".to_string(),
                prompt: prompt.to_string(),
                background,
                call_id: None,
                arguments: None,
            })
            .collect(),
    });
    events.push(StreamEvent::AgentGroupDone {
        background,
        agents: DUMMY_AGENTS
            .iter()
            .map(|&(id, description, _, response)| AgentCallDone {
                id: id.to_string(),
                output: if background {
                    // 真执行器自己的确认文本（dummy 后端的规矩：离线单元
                    // 格装的是线上输出）。
                    crate::llm::backend::agent_launch_text(id, description)
                } else {
                    response.to_string()
                },
                ok: true,
            })
            .collect(),
    });
    events.extend(say(&second));
    events.push(StreamEvent::StreamDone);
    events
}

// --- 工具回合 ---------------------------------------------------------------

/// 三条并发的 `Bash(ping …)` 批次——用户举的那个例子。
pub(in crate::stream) fn parallel_turn(cue: &Cue) -> Vec<StreamEvent> {
    tool_turn(
        cue,
        PARALLEL_REPLY,
        &[pieces(DUMMY_PING_CALL)],
        &parallel_batch(),
    )
}

/// **文件变更**演示：写出带 bug 的 fizzbuzz，`edit` 掉 bug，再跑一遍——编号
/// 的 `Wrote` 正文与带底色的 `Updated` hunk 都看得到，别的离线演示都没
/// 覆盖。
pub(in crate::stream) fn files_turn(cue: &Cue) -> Vec<StreamEvent> {
    let batch = files_batch();
    // `write` 按真模型的生成方式演——真 JSON 参数切成 token 大小的片段
    // ——文件因此离线也会流进自己的单元格；另两次调用短到脚本片段足以
    // 表达同样的东西。
    let mut write = vec![batch[0].name.to_ascii_lowercase()];
    write.extend(tokens(&batch[0].arguments));
    tool_turn(
        cue,
        FILES_REPLY,
        &[write, pieces(DUMMY_EDIT_CALL), pieces(DUMMY_FIZZ_BASH_CALL)],
        &batch,
    )
}

/// **默认**回合，也是没有场景认领时的兜底：推开场白、*想*一会儿、跑紧凑的
/// `Read`+`Bash` 批次、再推收尾文字并结束。第一次运行见到的就是它，所以它
/// 的回复是那段以 `/login` → `/model` 交接结尾的引导之旅。
pub(in crate::stream) fn tools_turn(cue: &Cue) -> Vec<StreamEvent> {
    tool_turn(
        cue,
        &dummy_response(cue.text()),
        &[
            pieces(DUMMY_READ_CALL),
            pieces(DUMMY_ABOUT_EDIT_CALL),
            pieces(DUMMY_ABOUT_BASH_CALL),
        ],
        &default_batch(),
    )
}

/// 每个工具回合共用的外壳：开场文字、思考阶段、模型“生成”调用（`deltas`
/// 每次调用一组，碎片像推理一样给统计加数）、提前宣告批次（还没轮到的
/// 显示 `⎿ Waiting…`）、按序执行、最后收尾文字。
///
/// `reply` 由 [`reply_parts`] 在第一个空行处切成两段：工具调用会把前面的
/// 文字定稿成一条独立的历史消息（不变量 4），切在段落中间就会留下两个碎块。
///
/// 每个 `ToolStart` 仍紧挨着它自己的 `ToolEnd`，执行因此是串行的——同一
/// 时刻只有一个调用在跑，正是 UI “至多一个运行中工具”不变量所期待的。
fn tool_turn(
    cue: &Cue,
    reply: &str,
    deltas: &[Vec<String>],
    batch: &[ScriptedCall],
) -> Vec<StreamEvent> {
    let (first, second) = reply_parts(reply);
    let mut events = opening(cue);
    events.extend(say(&first));
    events.push(StreamEvent::ThinkingStart);
    events.extend(
        chunks(DUMMY_THINKING)
            .into_iter()
            .map(StreamEvent::ThinkingChunk),
    );
    events.push(StreamEvent::ThinkingEnd);
    events.extend(generation(deltas));
    events.push(StreamEvent::ToolBatch(
        batch.iter().map(ScriptedCall::summary).collect(),
    ));
    events.extend(run_batch(batch));
    events.extend(say(&second));
    events.push(StreamEvent::StreamDone);
    events
}

/// 模型“生成”这些调用的过程：每组以名字开场，后面的碎片是它的参数，组在
/// 本轮里的位置就是它的槽位——真回合的碎片正是这个形状。
fn generation(deltas: &[Vec<String>]) -> Vec<StreamEvent> {
    let mut events = Vec::new();
    for (slot, call) in deltas.iter().enumerate() {
        if let Some((name, rest)) = call.split_first() {
            events.push(generating(slot, name, ""));
            for piece in rest {
                events.push(generating(slot, "", piece));
            }
        }
    }
    events
}

/// 按序执行一批调用。会流式的调用边跑边把输出逐行送出，活的单元格因此
/// 一路跟着——那是命令打印的原始行，绝不是 `Exit code:` 外框，外框只有
/// 定案时执行器才加。随后权威的 `ToolEnd` 提交定稿的单元格。
fn run_batch(batch: &[ScriptedCall]) -> Vec<StreamEvent> {
    let mut events = Vec::new();
    for call in batch {
        events.push(call.start());
        if call.streams {
            events.extend(tool_output_events(&call.output));
        }
        events.push(call.end());
    }
    events
}

// --- 交互式 shell -----------------------------------------------------------

/// **交互式 shell**演示的旁白：每条命令都在其中运行的终端，以及同一套工具
/// 还能驱动什么。
const INTERACTIVE_REPLY: &str = concat!(
    "That installer only runs in a real terminal — which every command gets — \
     so I'll start it and answer its questions one at a time, reading each \
     before I reply.\n\n",
    "Done: each answer went in with Enter, and the script exited on its own \
     after the last one. The same tools drive a REPL (`python3`, `psql`), \
     a full-screen program like `vim` or `less` — I read its screen — and a \
     password prompt, which I never guess: I ask you. A session still running \
     when I stop is in the footer's shell count, and **↓** opens the manager to \
     end it.\n\n",
    handoff!()
);

/// 交互式演示的调用所在的那个会话——id 按注册表自己的形状（`b` 加八个
/// 36 进制字符）。
const DUMMY_SESSION_ID: &str = "b7x2k9m1q";

/// 交互式演示的会话跑的这条命令。
const DUMMY_SESSION_COMMAND: &str = "./configure.sh";

/// 交互式演示在 `pct` 百分比处的安装条——十格宽。
fn install_bar(pct: usize) -> String {
    let filled = pct / 10;
    format!(
        "Installing  [{}{}] {pct:>3}%",
        "#".repeat(filled),
        " ".repeat(10 - filled)
    )
}

/// **交互式 shell**演示：用 `bash` 启动一个安装向导，停在第一个提示符；
/// 用 `bashsend` 敲进一个答案，遇到下一个问题；最后一个答案结束程序。
/// 每轮一次调用——模型先读问题再回答——每个结果都出自真的
/// [`crate::pty::report::report`]，离线单元格（以及它们下面暗色的
/// `Waiting for input · session …` 行）就是线上那些；每个答案的表头用的是
/// 执行器自己的改写（[`crate::llm::tools::session_title`]）。
pub(in crate::stream) fn interactive_turn(cue: &Cue) -> Vec<StreamEvent> {
    use crate::pty::report::{Status, View, Waiting, report};
    let lines = |text: &str| View::Lines {
        text: text.to_string(),
        omitted: 0,
        at: String::new(),
    };
    let waiting = Status::Running {
        waiting: Waiting::Input,
    };
    let steps = [
        ScriptedCall::step(
            "Bash",
            serde_json::json!({
                "command": DUMMY_SESSION_COMMAND,
                "description": "Run the setup wizard",
            }),
            report(DUMMY_SESSION_ID, waiting, &lines("Project name:")),
        ),
        ScriptedCall::step(
            crate::llm::tools::BASH_SEND_DISPLAY,
            serde_json::json!({ "session_id": DUMMY_SESSION_ID, "input": "demo<Enter>" }),
            report(
                DUMMY_SESSION_ID,
                waiting,
                &lines("Project name: demo\nInstall into ./demo? [Y/n]"),
            ),
        ),
        ScriptedCall::step(
            crate::llm::tools::BASH_SEND_DISPLAY,
            serde_json::json!({ "session_id": DUMMY_SESSION_ID, "input": "y<Enter>" }),
            report(
                DUMMY_SESSION_ID,
                Status::Exited(Some(0)),
                &lines(&format!(
                    "Install into ./demo? [Y/n] y\n{}\nCreated ./demo (3 files).",
                    install_bar(100)
                )),
            ),
        ),
    ];
    // 每一步敲了什么——启动那步什么都不敲。
    let typed = [None, Some("demo<Enter>"), Some("y<Enter>")];
    let (first, second) = reply_parts(INTERACTIVE_REPLY);
    let mut events = opening(cue);
    events.extend(say(&first));
    let last = steps.len() - 1;
    for (index, step) in steps.iter().enumerate() {
        events.push(StreamEvent::ToolBatch(vec![step.summary()]));
        events.push(step.start());
        if let Some(input) = typed[index] {
            events.push(StreamEvent::ToolTitle {
                call_id: None,
                title: crate::llm::tools::session_title(DUMMY_SESSION_COMMAND, Some(input), false),
            });
        }
        if index == last {
            // 这个答案启动了安装：进度条在运行中的单元格里原地重画——活
            // 的行逐帧被替换，跟会话的等待推流时一样。
            for pct in [10, 40, 70, 100] {
                events.push(StreamEvent::ToolScreen {
                    call_id: None,
                    settled: String::new(),
                    live: format!("Install into ./demo? [Y/n] y\n{}", install_bar(pct)),
                });
            }
        }
        events.push(step.end());
    }
    events.extend(say(&second));
    events.push(StreamEvent::StreamDone);
    events
}

// --- 并行下载 ---------------------------------------------------------------

/// **并行下载**演示的旁白：pacman 的多进度条对一个窗口固定在输出末尾的
/// 单元格意味着什么，以及跑完的进度条去了哪里。
const DOWNLOAD_REPLY: &str = concat!(
    "Refreshing the package databases. pacman fetches them in parallel and keeps \
     one bar per file, redrawing the ones still going above the ones that have \
     finished — watch the running cell stay on the bars that move.\n\n",
    "All four databases are current. The two small ones finished in the first \
     second and sat *below* the two still downloading, so a window pinned to the \
     output's end would have shown only them; the cell followed the moving bars \
     instead and left the finished ones to the `+N lines` count, which **ctrl+o** \
     expands in full.\n\n",
    handoff!()
);

/// 下载演示跑的命令——那份问题报告里提到的就是它。
const DOWNLOAD_COMMAND: &str = "sudo pacman -Syy";

/// 下载演示重画多少帧屏幕：按 dummy 四分之一秒的帧节奏就是五秒——长到让
/// 头一秒里跑完的两条进度条掉出活跃区间
/// （[`zeroth_model::tools::LIVE_ACTIVE_SPAN`]），而另两条还在动，这正是
/// 这出戏要展示的那段。
const DOWNLOAD_FRAMES: usize = 20;

/// 下载演示某条进度条在 `pct` 百分比处的样子，宽度照 pacman 自己——它的列
/// 数加四十格进度条超过一百列，所以在冒烟套件的终端里每条折成两行，正
/// 是报告截到的形状——用 `ILoveCandy` 的观感：吃掉的格子是 `-`，嘴是
/// `C`/`c` 逐帧咀嚼，前方每隔三格一个 `o`，跑完的条全是短横
/// （`[------] 100%`，真进度条就是这样）。
fn candy_bar(name: &str, size: &str, pct: usize, mouth: bool) -> String {
    const CELLS: usize = 40;
    let eaten = pct.min(100) * CELLS / 100;
    let bar: String = (0..CELLS)
        .map(|cell| {
            if cell < eaten {
                '-'
            } else if cell == eaten {
                if mouth { 'C' } else { 'c' }
            } else if (CELLS - cell).is_multiple_of(3) {
                'o'
            } else {
                ' '
            }
        })
        .collect();
    let left = (100 - pct.min(100)) * 3;
    format!(
        " {name:<24}{size:>12}  21.6 KiB/s {:02}:{:02} [{bar}] {pct:>3}%",
        left / 60,
        left % 60
    )
}

/// 下载演示第 `frame` 帧（共 [`DOWNLOAD_FRAMES`] 帧）的屏幕：标题下四条
/// 进度条，两个小库在第二帧就完成，两个大库到最后一帧才到 100%——所以从
/// 第三帧起跑完的条排在仍在动的下面，正是 pacman 的形状。
fn download_screen(frame: usize) -> String {
    let mouth = frame.is_multiple_of(2);
    let core = (frame * 100 / DOWNLOAD_FRAMES).min(100);
    let extra = (frame * frame * 100 / (DOWNLOAD_FRAMES * DOWNLOAD_FRAMES)).min(100);
    let small = (frame * 50).min(100);
    [
        ":: Synchronizing package databases...".to_string(),
        candy_bar("core", "130.6 KiB", core, mouth),
        candy_bar("extra", "8.2 MiB", extra, !mouth),
        candy_bar("multilib", "82.7 KiB", small, mouth),
        candy_bar("omarchy", "49.9 KiB", small, !mouth),
    ]
    .join("\n")
}

/// **并行下载**演示：一次 `bash` 调用刷新 pacman 的数据库，屏幕像会话的
/// 等待那样逐帧原地重画——两个小库头一秒就完成，排在两个仍在下载的*下面*，
/// 正是那个让“窗口固定在输出末尾”只显示跑完进度条的形状——最后以真报告
/// 格式化函数对最终屏幕生成的那一帧定案，跟启动后立刻退出的命令所报的
/// 一样。
pub(in crate::stream) fn download_turn(cue: &Cue) -> Vec<StreamEvent> {
    use crate::pty::report::{Status, View, report};
    let step = ScriptedCall::step(
        "Bash",
        serde_json::json!({
            "command": DOWNLOAD_COMMAND,
            "description": "Refresh the package databases",
            "wait": 180,
        }),
        report(
            DUMMY_SESSION_ID,
            Status::Exited(Some(0)),
            &View::Data {
                text: format!("{}\n", download_screen(DOWNLOAD_FRAMES)),
            },
        ),
    );
    let (first, second) = reply_parts(DOWNLOAD_REPLY);
    let mut events = opening(cue);
    events.extend(say(&first));
    events.push(StreamEvent::ToolBatch(vec![step.summary()]));
    events.push(step.start());
    for frame in 1..=DOWNLOAD_FRAMES {
        events.push(StreamEvent::ToolScreen {
            call_id: None,
            settled: String::new(),
            live: download_screen(frame),
        });
    }
    events.push(step.end());
    events.extend(say(&second));
    events.push(StreamEvent::StreamDone);
    events
}

// --- 技能 -------------------------------------------------------------------

/// **技能**演示的旁白：技能是什么，以及那行单行单元格藏住了什么。
const SKILLS_REPLY: &str = concat!(
    "Skills are folders of authored markdown I can pull in on demand — a \
     `SKILL.md` per skill under `.zeroth/skills/` or `~/.zeroth/skills/`. \
     Only each one's description sits in my context until I need it, so a \
     library of them costs almost nothing. Let me load one.\n\n",
    "That's the whole visible surface: one green line. What I got back is the \
     skill's entire body — its instructions are in front of me now, so the \
     rest of this turn follows them. The transcript keeps just this line; \
     **ctrl+d** shows the loaded text itself, since that is what actually went \
     into my context. Because nothing *runs*, loading a skill never raises the \
     permission prompt — anything the skill then tells me to run still \
     does.\n\n",
    handoff!()
);

/// **技能**演示：模型加载一个 `dataviz` 技能，定案成与线上工具同一条单行
/// 单元格、同一份渲染后的正文。
///
/// 两段文本都来自 [`crate::skills`] 自己的常量与
/// [`crate::skills::render_skill_body`]——正是 `llm::skill::run_skill_tool`
/// 调的那个格式化函数——所以离线单元格与离线上下文条目都与线上逐字节
/// 一致，这也是每个脚本演示都遵守的规矩。
pub(in crate::stream) fn skills_turn(cue: &Cue) -> Vec<StreamEvent> {
    const SKILL_NAME: &str = "dataviz";
    const SKILL_DIR: &str = "~/.zeroth/skills/dataviz";
    const SKILL_BODY: &str = "# Data visualization\n\n\
         Read `references/palette.md` before choosing any colors.\n\n\
         ## Rules\n\n\
         - One accent hue per chart; grey for everything unemphasised.\n\
         - Label the axes in the units a reader thinks in.\n\
         - Never encode a quantity by area alone.";

    let (first, second) = reply_parts(SKILLS_REPLY);
    let mut events = opening(cue);
    events.extend(say(&first));
    events.push(StreamEvent::ToolStart {
        call_id: None,
        name: crate::skills::SKILL_TOOL_DISPLAY.to_string(),
        args: SKILL_NAME.to_string(),
        detail: None,
        arguments: Some(serde_json::json!({ "skill": SKILL_NAME }).to_string()),
    });
    // 两段式拆分：单元格拿一行，模型拿正文。`ToolAnswered` 正是线上循环
    // 为此发的事件，记下的调用因此两段都留着，Ctrl+D 显示真正送出去的
    // 内容。
    events.push(StreamEvent::ToolAnswered {
        call_id: None,
        display: crate::skills::SKILL_LOADED_DISPLAY.to_string(),
        result: crate::skills::render_skill_body(std::path::Path::new(SKILL_DIR), SKILL_BODY),
        truncated: false,
        run: crate::stream::ToolRun::default(),
    });
    events.extend(say(&second));
    events.push(StreamEvent::StreamDone);
    events
}

// --- 探路 -------------------------------------------------------------------

/// **探路**演示的旁白：几次读折进了什么，以及哪一次调用保住了自己的单元
/// 格。
const EXPLORE_REPLY: &str = concat!(
    "I'll get my bearings before touching anything: list the folder, search \
     for where the card is built, and read the files that matter.\n\n",
    "Found it: `card()` in `about.py` builds the one line the script prints. \
     Unless **Verbose output** is on in `/settings`, the listing, the search \
     and the reads went into the one line above — **ctrl+o** shows every call \
     whole — while the script that actually ran kept a cell of its own.\n\n",
    handoff!()
);

/// 探路演示头两轮之间的那个念头——组还开着的时候条带一直显示它的单元
/// 格，项目符号在其中闪烁，只有状态行说模型在想。
const EXPLORE_THINKING: &str =
    "One script and a README. Find where the card is built,\nthen read both.";

/// 并行那一轮之后的念头——活模型下一次调用前的停顿，组的 `⎿` 行在这期间
/// 依次走过本轮每个值。跟第一个念头一样，它只在 Ctrl+O 里出现：组把两个
/// 念头都收着，对话里只显示它的那一行。
const EXPLORE_SECOND_THINKING: &str =
    "card() builds the line, and the README says to run it.\nRun it and see.";

/// 探路演示的 `ls -la` 列出什么。
const EXPLORE_LISTING: &str = "total 24\n\
    drwxr-xr-x  4 you you 4096 Oct 28 09:12 .\n\
    drwxr-xr-x 18 you you 4096 Oct 28 09:10 ..\n\
    drwxr-xr-x  8 you you 4096 Oct 28 09:12 .git\n\
    -rw-r--r--  1 you you  118 Oct 28 09:12 README.md\n\
    -rwxr-xr-x  1 you you  365 Oct 28 09:12 about.py\n\
    drwxr-xr-x  2 you you 4096 Oct 28 09:12 tests";

/// 探路演示的搜索——对 [`DUMMY_ABOUT_V1`] 跑 `grep -rn 'card()' .`。
const EXPLORE_GREP: &str = "./about.py:10:def card() -> str:\n./about.py:16:    print(card())";

/// 探路演示读了开头的那份 README。
const EXPLORE_README: &str = "# about\n\n\
    A one-file calling card for zeroth.\n\n\
    Run it with `python3 about.py`.";

/// 探路演示的脚本打印什么——默认回合的改动把署名接进去之前的那个名片。
const EXPLORE_RUN: &str = "zeroth — an autonomous AI agent that lives in your terminal";

/// 一段脚本化的思考，把 `text` 逐词推出去。
fn thought(text: &str) -> Vec<StreamEvent> {
    let mut events = vec![StreamEvent::ThinkingStart];
    events.extend(chunks(text).into_iter().map(StreamEvent::ThinkingChunk));
    events.push(StreamEvent::ThinkingEnd);
    events
}

/// 一个脚本化的轮次：逐个“生成”调用——线上名，然后是逐字参数——宣告
/// 批次，再按序跑完每个调用。
fn round(calls: &[ScriptedCall]) -> Vec<StreamEvent> {
    let mut events = Vec::new();
    for (slot, call) in calls.iter().enumerate() {
        events.push(generating(slot, &call.name.to_ascii_lowercase(), ""));
        events.push(generating(slot, "", &call.arguments));
    }
    events.push(StreamEvent::ToolBatch(
        calls.iter().map(ScriptedCall::summary).collect(),
    ));
    events.extend(run_batch(calls));
    events
}

/// **探路**演示：模型在动手之前先摸清路——一次列目录；一个念头；一轮并行
/// 的搜索加两次读，它们的结果由组的 `⎿` 行依次展示；又一个念头；最后跑
/// 一条命令。几次读之间什么都不说，所以从第一次调用到最后一次读是一个
/// 折叠组，项目符号跨轮也在闪；脚本那次把它关掉，自己保住一个单元格。
/// 每次调用都以真执行器的输出定案，Ctrl+O 展开出来与线上一致。
pub(in crate::stream) fn explore_turn(cue: &Cue) -> Vec<StreamEvent> {
    let (first, second) = reply_parts(EXPLORE_REPLY);
    let mut events = opening(cue);
    events.extend(say(&first));
    events.extend(round(&[ScriptedCall::command(
        "ls -la",
        EXPLORE_LISTING,
        0,
    )]));
    events.extend(thought(EXPLORE_THINKING));
    events.extend(round(&[
        ScriptedCall::command("grep -rn 'card()' .", EXPLORE_GREP, 0),
        ScriptedCall::read(DUMMY_ABOUT_PATH, DUMMY_ABOUT_V1),
        ScriptedCall::command("head -n 20 README.md", EXPLORE_README, 0),
    ]));
    events.extend(thought(EXPLORE_SECOND_THINKING));
    events.extend(round(&[ScriptedCall::command(
        &format!("python3 {DUMMY_ABOUT_PATH}"),
        EXPLORE_RUN,
        0,
    )]));
    events.extend(say(&second));
    events.push(StreamEvent::StreamDone);
    events
}
