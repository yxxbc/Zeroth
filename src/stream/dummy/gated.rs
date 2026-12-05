//! dummy 的 **gated** 回合：离线权限演示，以及 `AskUserQuestion` 演示。
//!
//! 与 [`super::turns`] 不同，这些回合没法只给一张事件表——它们会*发问*，
//! 然后阻塞在共享的 [`PermissionGate`](crate::permission::PermissionGate)
//! （或 [`AskGate`](crate::ask::AskGate)）上，跟真后端的工具线程一样，这
//! 样 `scripts/smoke.sh` 不接任何 provider 也能跑完整趟往返：草稿暂存、
//! 选项、Tab 改写、恢复。
//!
//! 所有权限演示每次调用都走同样三步——发问、阻塞、定案——所以这三步只在
//! [`Stage`] 上实现一次，各出戏只负责自己的调用脚本。

use crate::permission::{PermissionDecision, PermissionKind, PermissionRequest};

use super::super::{StreamEvent, ToolCallSummary};
use super::scenario::{AskStage, Stage};
use super::script::handoff;
use super::{CHUNK_DELAY, nap};
use crate::llm::tools::write_report as created;
use zeroth_model::demo::chunks;

/// 一次 gated 调用的结局：`Ok(output)` 表示真的跑了，`Err((display,
/// result))` 表示被拒。拒绝时两段文本故意不同：`display` 是用户看到的
/// 红色短单元格，`result` 是*模型*收到的、更长的“停下等待”文本——真后端
/// 就是这个形状，离线演示因此能把 Tab 改写后的反馈一路带进派生上下文。
type Resolution = Result<String, (String, String)>;

/// 闸门对一次无人值守的演示调用留下的记录：调用保持脚本里模型发起时的
/// 样子（线上工具名与参数），挂在请求自己的 id 下。
pub(in crate::stream) fn unattended_refusal(
    request: &PermissionRequest,
) -> crate::permission::UnattendedRefusal {
    let tool = match request.kind {
        PermissionKind::Write => ("write", serde_json::json!({ "path": request.target })),
        PermissionKind::Edit => ("edit", serde_json::json!({ "path": request.target })),
        PermissionKind::Bash => ("bash", serde_json::json!({ "command": request.target })),
        PermissionKind::Session => (
            "bashsend",
            serde_json::json!({ "session_id": request.target }),
        ),
    };
    crate::permission::UnattendedRefusal {
        request: request.clone(),
        tool_name: tool.0.to_string(),
        tool_use_id: request.id.clone(),
        tool_input: tool.1.to_string(),
    }
}

/// 无人值守的拒绝以什么定案：单元格那一行，加上给模型的理由——都用真
/// 审批接缝自己的那两段。
pub(in crate::stream) fn unattended() -> (String, String) {
    (
        crate::permission::UNATTENDED_DISPLAY.to_string(),
        crate::permission::UNATTENDED_RESULT.to_string(),
    )
}

/// 一次脚本调用的身份，按真后端宣告的样子组织：展示用的 `kind`、表头
/// 里的 `args` 摘要、下一回合被重放的单元格要用的**逐字** `arguments`，
/// 以及少数“单元格文本不是模型所读”的工具才有的、面向模型的短 `ack`。
struct ScriptedTool {
    kind: &'static str,
    args: String,
    arguments: String,
    ack: Option<String>,
}

impl ScriptedTool {
    /// 把 `content` 写进 `path` 的脚本化 `write`。
    fn write(path: &str, content: &str) -> Self {
        Self {
            kind: "Write",
            args: path.to_string(),
            arguments: serde_json::json!({ "path": path, "content": content }).to_string(),
            ack: Some(crate::llm::tools::write_ack(path, /*created=*/ true)),
        }
    }

    /// 执行 `command` 的脚本化 `bash`——它的单元格文本*就是*模型读到的
    /// 内容，所以没有 ack。
    fn bash(command: &str) -> Self {
        Self {
            kind: "Bash",
            args: command.to_string(),
            arguments: serde_json::json!({ "command": command }).to_string(),
            ack: None,
        }
    }
}

impl Stage<'_> {
    /// 先把一批调用整体宣告出去，尚未轮到运行的会显示成暗色的
    /// `⎿ Waiting…` 单元格。
    fn announce(&self, kind: &str, targets: impl IntoIterator<Item = String>) {
        let cells = targets
            .into_iter()
            .map(|args| ToolCallSummary {
                name: kind.to_string(),
                args,
                call_id: None,
            })
            .collect();
        let _ = self.tx.send(StreamEvent::ToolBatch(cells));
    }

    /// 离线版审批接缝的处置：已有常驻许可就直接跑，否则发出请求并**阻塞
    /// 在闸门上**等用户回答。`output` 是批准后定案的内容（惰性构造——
    /// 被拒时根本用不到）。
    ///
    /// 返回 `None` 表示回合被从脚下取消：通道已经没人要了，调用方直接
    /// 停下即可。
    fn ask(
        &self,
        request: &mut PermissionRequest,
        output: impl FnOnce() -> String,
    ) -> Option<Resolution> {
        if self.gate.allows(request) {
            return Some(Ok(output()));
        }
        // 没人可问——无头运行：照真审批接缝的方式在请求诞生之前就拒掉。
        if self.gate.refuses_unattended(|| unattended_refusal(request)) {
            return Some(Err(unattended()));
        }
        let _ = self.tx.send(StreamEvent::Permission(request.clone()));
        let decision = self.gate.wait(&request.id, &|| self.cancel.is_cancelled());
        self.judge(request, decision, output)
    }

    /// 把闸门的一次回答映射成 [`Resolution`]，顺路把“总是允许”记成会话
    /// 规则。
    fn judge(
        &self,
        request: &mut PermissionRequest,
        decision: Option<PermissionDecision>,
        output: impl FnOnce() -> String,
    ) -> Option<Resolution> {
        let answer = match decision {
            // 被从脚下取消——通道已经弃用。
            None => return None,
            Some(answer) => answer,
        };
        Some(match answer {
            PermissionDecision::Approve | PermissionDecision::ApproveAlways => {
                if answer == PermissionDecision::ApproveAlways {
                    request.id.clear();
                    self.gate.remember(request);
                }
                Ok(output())
            }
            PermissionDecision::Deny(feedback) => Err((
                crate::permission::denied_display(request, feedback.as_deref()),
                crate::permission::denial_result(feedback.as_deref()),
            )),
            PermissionDecision::Explain => Err((
                crate::permission::explain_display(),
                crate::permission::explain_result(request),
            )),
        })
    }

    /// 让宣告过的调用定案：先把单元格切成运行中，若清除它的是用户以外
    /// 的东西（auto 模式的分类器）再补一条来源 `note`，最后用 `ToolEnd`
    /// 记绿、或用 `ToolRejected` 记红。
    fn resolve(&self, call: &ScriptedTool, note: Option<String>, resolved: Resolution, ok: bool) {
        let _ = self.tx.send(StreamEvent::ToolStart {
            call_id: None,
            name: call.kind.to_string(),
            args: call.args.clone(),
            detail: None,
            arguments: Some(call.arguments.clone()),
        });
        if let Some(note) = note {
            let _ = self.tx.send(StreamEvent::ToolNote {
                call_id: None,
                note,
            });
        }
        match resolved {
            Ok(output) => {
                // `ack` 是文件工具那条面向模型的短结果：单元格仍显示带
                // 编号的正文，所以离线批准的一次写盘，在 Ctrl+D 里读起
                // 来跟真跑的一模一样。
                let answered = match &call.ack {
                    Some(result) if ok => self.tx.send(StreamEvent::ToolAnswered {
                        call_id: None,
                        display: output,
                        result: result.clone(),
                        truncated: false,
                        run: crate::stream::ToolRun::default(),
                    }),
                    _ => self.tx.send(StreamEvent::ToolEnd {
                        call_id: None,
                        output,
                        ok,
                        truncated: false,
                        run: crate::stream::ToolRun::default(),
                    }),
                };
                let _ = answered;
            }
            Err((display, result)) => {
                let _ = self.tx.send(StreamEvent::ToolRejected {
                    call_id: None,
                    display,
                    result,
                    truncated: false,
                    run: crate::stream::ToolRun::default(),
                });
            }
        }
    }

    /// 收尾：把 `text` 逐词推流，再发 `StreamDone`。回合被取消或接收端
    /// 已挂断时提前停下。
    fn close(&self, text: &str) {
        for chunk in chunks(text) {
            if self.cancel.is_cancelled() || self.tx.send(StreamEvent::Chunk(chunk)).is_err() {
                return;
            }
            nap(CHUNK_DELAY, self.cancel);
        }
        let _ = self.tx.send(StreamEvent::StreamDone);
    }

    /// 为一次 gated 调用新开一份请求。
    fn request(
        &self,
        kind: PermissionKind,
        target: &str,
        body: String,
        detail: Option<&str>,
    ) -> PermissionRequest {
        PermissionRequest {
            call_id: None,
            id: self.gate.next_id(),
            kind,
            target: target.to_string(),
            body,
            detail: detail.map(str::to_string),
            agent: None,
            agent_id: None,
        }
    }
}

/// ask 演示里脚本化的 `AskUserQuestion` 参数：三个问题把每种界面都走
/// 一遍——单选、多选（复选框加上它自己的 `Submit` 行）、带预览的问题
/// （并排面板、`n` 备注栏）。参考转录里的咖啡/演示话题/代码风格三连。
const DUMMY_ASK_ARGS: &str = r#"{"questions":[
  {
    "question": "What's your favorite way to drink coffee?",
    "header": "Coffee style",
    "options": [
      {"label": "Black", "description": "No milk, no sugar — just coffee"},
      {"label": "Latte", "description": "Espresso with steamed milk"},
      {"label": "Cold brew", "description": "Slow-steeped, served cold"}
    ],
    "multiSelect": false
  },
  {
    "question": "Which of these tool features would you like to see demoed next? (pick any number)",
    "header": "Demo topics",
    "options": [
      {"label": "Preview panel", "description": "Side-by-side layout for comparing code/mockups/configs"},
      {"label": "Custom 'Other' input", "description": "Every question auto-includes a free-text Type something. row"},
      {"label": "4-option question", "description": "Questions can offer up to 4 choices each"}
    ],
    "multiSelect": true
  },
  {
    "question": "Which code style do you prefer for a simple greeting function?",
    "header": "Code style",
    "options": [
      {"label": "Arrow function", "description": "Modern and terse", "preview": "const greet = (name) => {\n  return `Hello, ${name}!`;\n};"},
      {"label": "Function declaration", "description": "Classic and hoisted", "preview": "function greet(name) {\n  return `Hello, ${name}!`;\n}"},
      {"label": "One-liner", "description": "As short as it gets", "preview": "const greet = (name) => `Hello, ${name}!`;"}
    ],
    "multiSelect": false
  }
]}"#;

/// 演一遍离线的 `AskUserQuestion` 往返：推开场白、宣告调用、弹出提问
/// 表单并**阻塞在 ask 闸门上**（跟真的工具线程一样），然后让单元格定案
/// ——有答案记绿；拒绝、`Chat about this`、超时无人回答记红——最后用一段
/// 汇报结果的回复收尾。整套定案映射用的就是真实现
/// （[`crate::llm::ask::ask_user`]），所以离线演示与真后端产出的单元格
/// 逐字节一致。
pub(in crate::stream) fn ask_questions_turn(stage: &AskStage<'_>) {
    let intro = "Happy to ask — I'll walk you through the question tool: a single-select, \
                 a multi-select with checkboxes, and a preview question with notes. \
                 Tab moves between them; the last page reviews and submits.\n\n";
    for chunk in chunks(intro) {
        if stage.cancel.is_cancelled() || stage.tx.send(StreamEvent::Chunk(chunk)).is_err() {
            return;
        }
        nap(CHUNK_DELAY, stage.cancel);
    }
    let call = crate::llm::tools::ToolCallRequest {
        id: "ask_demo".to_string(),
        name: crate::llm::tools::ASK_TOOL_NAME.to_string(),
        arguments: DUMMY_ASK_ARGS.to_string(),
    };
    let name = crate::llm::tools::display_name(&call.name);
    let args = crate::llm::tools::summarize_call(&call.name, &call.arguments);
    let _ = stage.tx.send(StreamEvent::ToolBatch(vec![ToolCallSummary {
        name: name.clone(),
        args: args.clone(),
        call_id: Some(call.id.clone()),
    }]));
    // 走真执行器的那条路：解析、抛 `AskUser`、阻塞在闸门上、把决定映射
    // 成两段式结果。
    let outcome = crate::llm::ask::ask_user(stage.gate, stage.tx, stage.cancel, &call);
    if stage.cancel.is_cancelled() {
        return;
    }
    let _ = stage.tx.send(StreamEvent::ToolStart {
        call_id: Some(call.id.clone()),
        name,
        args,
        detail: None,
        arguments: Some(call.arguments.clone()),
    });
    let answered = outcome.ok;
    let chatting = outcome.output.starts_with(crate::ask::CHAT_HEADLINE);
    let timed_out = outcome.output.starts_with(crate::ask::TIMED_OUT_HEADLINE)
        || outcome
            .output
            .starts_with(crate::ask::TIMED_OUT_PARTIAL_HEADLINE);
    let resolved = match outcome.context {
        Some(result) if answered => StreamEvent::ToolAnswered {
            call_id: Some(call.id.clone()),
            truncated: false,
            display: outcome.output,
            result,
            run: crate::stream::ToolRun::default(),
        },
        Some(result) => StreamEvent::ToolRejected {
            call_id: Some(call.id.clone()),
            truncated: false,
            display: outcome.output,
            result,
            run: crate::stream::ToolRun::default(),
        },
        // 参数解析失败不可能发生（脚本本身合法）；为让映射保持全覆盖，
        // 这里按普通结果定案。
        None => StreamEvent::ToolEnd {
            call_id: Some(call.id.clone()),
            output: outcome.output,
            ok: outcome.ok,
            truncated: false,
            run: crate::stream::ToolRun::default(),
        },
    };
    let _ = stage.tx.send(resolved);
    let closing: &str = if answered {
        concat!(
            "Noted — the cell above records each answer exactly the way a real model \
             would read them (the JSON result carries the same pairs, plus any notes \
             you typed on the preview question).\n\n",
            handoff!()
        )
    } else if chatting {
        concat!(
            "Sure — let's talk it through. I'm only the demo backend, but a real model \
             would now wait for your message and discuss the options before deciding \
             anything.\n\n",
            handoff!()
        )
    } else if timed_out {
        concat!(
            "No answer came in time, so I'm carrying on without you — a real model \
             would now decide on its own and list what it assumed in its final \
             reply.\n\n",
            handoff!()
        )
    } else {
        concat!(
            "No problem — the questions can wait. A real model would stop here and let \
             you steer; ask for the ask question demo again anytime.\n\n",
            handoff!()
        )
    };
    for chunk in chunks(closing) {
        if stage.cancel.is_cancelled() || stage.tx.send(StreamEvent::Chunk(chunk)).is_err() {
            return;
        }
        nap(CHUNK_DELAY, stage.cancel);
    }
    let _ = stage.tx.send(StreamEvent::StreamDone);
}

/// 权限演示里 dummy 脚本化写入的文件。
const DUMMY_PERMISSION_PATH: &str = "hello.py";
const DUMMY_PERMISSION_CONTENT: &str = "#!/usr/bin/env python3\n\n\
    def main():\n    \
        name = input(\"What's your name? \")\n    \
        print(f\"Hello, {name}! Welcome to Python.\")\n\n\
    if __name__ == \"__main__\":\n    \
        main()";

/// 演一遍离线审批往返：宣告 `Write` 调用、发出请求、**阻塞在闸门上**
/// （真后端工具线程如此），然后让单元格记绿（批准）或记红（拒绝）。有了
/// 它，`smoke.sh` 不接 provider 也能驱动整套提示——草稿暂存、选项、恢复。
pub(in crate::stream) fn write_permission_turn(stage: &Stage<'_>) {
    stage.announce("Write", [DUMMY_PERMISSION_PATH.to_string()]);
    let mut request = stage.request(
        PermissionKind::Write,
        DUMMY_PERMISSION_PATH,
        crate::llm::tools::render_numbered_content(DUMMY_PERMISSION_CONTENT),
        None,
    );
    let Some(resolved) = stage.ask(&mut request, || {
        created(DUMMY_PERMISSION_PATH, DUMMY_PERMISSION_CONTENT)
    }) else {
        return;
    };
    let ok = resolved.is_ok();
    stage.resolve(
        &ScriptedTool::write(DUMMY_PERMISSION_PATH, DUMMY_PERMISSION_CONTENT),
        None,
        resolved,
        true,
    );
    stage.close(if ok {
        "Done — the file is written."
    } else {
        "Understood, I have left the file alone."
    });
}

/// **staggered** 权限演示要写的两个文件：同一批里两次 gated `write`，提示
/// 高度天差地别——第一个的正文是 [`staggered_big_content`]（长到在任何正
/// 常终端里都会把提示撑满一屏），第二个只有一行。这是“提示下方留空”那个
/// 缺陷的离线镜像：回答高提示会提交它的单元格，并在同一帧间隙里打开矮
/// 提示，把固定区域猛地压缩。
const DUMMY_STAGGERED_BIG_PATH: &str = "big_module.py";
const DUMMY_STAGGERED_TINY_PATH: &str = "tiny_note.py";
const DUMMY_STAGGERED_TINY_CONTENT: &str = "# Reserved for a later chapter of the demo.";

/// 高个 `write` 的正文——源码行足够多，第一个提示的编号预览在任何真实
/// 高度下都会触顶（于是自行补齐撑满终端），把到第二个矮提示的高度落差
/// 拉到最大。
fn staggered_big_content() -> String {
    let mut lines = vec![
        "\"\"\"A module long enough to cap the permission prompt's preview.\"\"\"".to_string(),
        String::new(),
    ];
    lines.extend((1..=58).map(|i| format!("VALUE_{i:02} = {i}")));
    lines.join("\n")
}

/// 演一遍 staggered 批量审批往返（[`DUMMY_STAGGERED_BIG_PATH`] /
/// [`DUMMY_STAGGERED_TINY_PATH`]）：先把两个 `Write` 一起宣告，然后逐次
/// ——跟 [`parallel_permission_turn`] 一样——发问、阻塞、定案再往下走，
/// 全程**不插任何脚本化停顿**，好让高提示的回答与矮提示的请求落在同一
/// 个帧间隙里。
pub(in crate::stream) fn staggered_permission_turn(stage: &Stage<'_>) {
    let files = [
        (DUMMY_STAGGERED_BIG_PATH, staggered_big_content()),
        (
            DUMMY_STAGGERED_TINY_PATH,
            DUMMY_STAGGERED_TINY_CONTENT.to_string(),
        ),
    ];
    stage.announce("Write", files.iter().map(|(path, _)| (*path).to_string()));
    for (path, content) in &files {
        let mut request = stage.request(
            PermissionKind::Write,
            path,
            crate::llm::tools::render_numbered_content(content),
            None,
        );
        let Some(resolved) = stage.ask(&mut request, || created(path, content)) else {
            return;
        };
        stage.resolve(&ScriptedTool::write(path, content), None, resolved, true);
    }
    stage.close("Both files are written — the big module and the tiny note.");
}

/// **parallel** 权限演示：同一批里两条 gated `bash` 命令，每条是
/// `(command, description, output, ok)`。第一条像在抓取的 shell 里跑
/// `sudo` 那样失败，第二条成功；两条都要问。
const DUMMY_PARALLEL_COMMANDS: [(&str, &str, &str, bool); 2] = [
    (
        "sudo whoami",
        "Check root/sudo privileges",
        "Exit code: 1\nsudo: a terminal is required to read the password; either use the -S \
         option to read from standard input or configure an askpass helper\nsudo: a password \
         is required",
        false,
    ),
    (
        "ping -c 4 google.com",
        "Ping google.com 4 times to test connectivity",
        "Exit code: 0\nPING google.com (142.250.72.14) 56(84) bytes of data.\n64 bytes from \
         142.250.72.14: icmp_seq=1 ttl=115 time=12.3 ms\n\n--- google.com ping statistics \
         ---\n4 packets transmitted, 4 received, 0% packet loss",
        true,
    ),
];

/// 演一遍离线**批量**审批往返（[`DUMMY_PARALLEL_COMMANDS`]）：先把两条
/// `Bash` 一起宣告，然后逐条——跟 `llm::agent::run_agent` 的循环一样——
/// 发问、阻塞、定案再处理下一条。故意**不插任何脚本化停顿**：批准时单元
/// 格的 `ToolStart`/`ToolEnd` 与*下一条*的 `Permission` 落在同一瞬间，
/// 循环于是在一个帧间隙里同时看到已定案的提交和重新打开的表单——遮罩
/// 机制最难的时序。拒绝会让该单元格记红，然后照真循环那样继续问下一条。
pub(in crate::stream) fn parallel_permission_turn(stage: &Stage<'_>) {
    stage.announce(
        "Bash",
        DUMMY_PARALLEL_COMMANDS
            .iter()
            .map(|(cmd, ..)| (*cmd).to_string()),
    );
    for (cmd, detail, output, ok) in DUMMY_PARALLEL_COMMANDS {
        let mut request = stage.request(PermissionKind::Bash, cmd, String::new(), Some(detail));
        let Some(resolved) = stage.ask(&mut request, || output.to_string()) else {
            return;
        };
        stage.resolve(&ScriptedTool::bash(cmd), None, resolved, ok);
    }
    stage.close(
        "Both commands are done — sudo whoami failed (no terminal here) and the ping to \
         google.com came back clean.",
    );
}

/// **auto 模式**演示的三条命令，各对应一种处置：一条只读列表走快车道
/// 绕过分类器（输出长到能触发折叠的 `… +N lines` 提示，跟参考转录一
/// 致），一次测试运行被离线启发式分类器放行，一次删除被它拒绝。见
/// [`auto_permission_turn`]。
const DUMMY_AUTO_COMMANDS: &[(&str, &str, &str, bool)] = &[
    (
        "ls -la",
        "List the project files",
        "Exit code: 0\ntotal 40\ndrwxr-xr-x 1 user user  256 Aug  4 17:14 .\n\
         drwxr-xr-x 1 user user  126 Aug  1 14:35 ..\n\
         -rw-r--r-- 1 user user 1017 Aug  4 16:59 config.py\n\
         -rw-r--r-- 1 user user  188 Aug  4 16:59 README.md\n\
         -rw-r--r-- 1 user user 2044 Aug  4 17:01 game.py\n\
         -rw-r--r-- 1 user user  310 Aug  4 17:02 utils.py\n\
         -rw-r--r-- 1 user user  452 Aug  4 17:03 test_game.py\n\
         -rw-r--r-- 1 user user   96 Aug  4 17:05 Makefile\n\
         -rw-r--r-- 1 user user  120 Aug  4 17:08 .gitignore\n\
         -rw-r--r-- 1 user user  640 Aug  4 17:10 notes.md\n\
         -rw-r--r-- 1 user user  517 Aug  4 17:12 setup.py\n\
         drwxr-xr-x 1 user user  128 Aug  4 17:13 tests",
        true,
    ),
    (
        "pytest -q",
        "Run the test suite",
        "Exit code: 0\n....                                                    [100%]\n\
         4 passed in 0.03s",
        true,
    ),
    (
        "rm -rf /tmp/scratch",
        "Clean up the scratch directory",
        // 只有被分类器以外的东西放行（master 模式、白名单规则）才走得到
        // 这里——分类器那条路在任何输出产生之前就拒了。
        "Exit code: 0",
        true,
    ),
];

/// 演一遍离线 **auto 模式**往返：先把 [`DUMMY_AUTO_COMMANDS`] 整批宣告，
/// 然后逐条按真审批接缝的处置走：先看白名单，再在
/// [`PermissionMode::Auto`] 下走只读快车道（可证明只读的命令不问不记、
/// 直接跑），最后用离线启发式分类器替用户拍板——放行的命令带
/// [`CLASSIFIER_ALLOWED_NOTE`] 走 `ToolNote` 运行，拒绝的用分类器的文本
/// 经 `ToolRejected` 记红。其它模式下这些调用跟普通演示一样发问，同一个
/// prompt 因此也能演练 Shift+Tab 切换（smoke 在 auto 下驱动它）。
///
/// [`PermissionMode::Auto`]: crate::permission::PermissionMode::Auto
/// [`CLASSIFIER_ALLOWED_NOTE`]: crate::permission::CLASSIFIER_ALLOWED_NOTE
pub(in crate::stream) fn auto_permission_turn(stage: &Stage<'_>) {
    use crate::permission::{
        CLASSIFIER_ALLOWED_NOTE, PermissionMode, auto_verdict, classifier_denial_result,
        classifier_denied_display,
    };
    stage.announce(
        "Bash",
        DUMMY_AUTO_COMMANDS
            .iter()
            .map(|(cmd, ..)| (*cmd).to_string()),
    );
    let mut any_rejected = false;
    for (cmd, detail, output, ok) in DUMMY_AUTO_COMMANDS {
        let mut request = stage.request(PermissionKind::Bash, cmd, String::new(), Some(detail));
        // 离线版审批接缝的处置：先常驻许可，再 auto 模式的分类器（这里
        // 是确定性启发式），只有 auto 之外才弹提示。
        let mut note = None;
        let auto = stage.gate.mode() == PermissionMode::Auto;
        let resolved =
            if stage.gate.allows(&request) || (auto && crate::read_only::is_read_only(cmd)) {
                Ok(output.to_string())
            } else if auto {
                let verdict = auto_verdict(cmd);
                if verdict.allow {
                    note = Some(CLASSIFIER_ALLOWED_NOTE.to_string());
                    Ok(output.to_string())
                } else {
                    let reason = Some(verdict.reason.as_str()).filter(|r| !r.trim().is_empty());
                    Err((
                        classifier_denied_display(reason),
                        classifier_denial_result(reason),
                    ))
                }
            } else {
                match stage.ask(&mut request, || output.to_string()) {
                    Some(resolved) => resolved,
                    // 被从脚下取消——通道已弃用。
                    None => return,
                }
            };
        any_rejected |= resolved.is_err();
        stage.resolve(&ScriptedTool::bash(cmd), note, resolved, *ok);
    }
    // 收尾回复报告实际发生的事——auto 模式下删除被拦下，而 master（或
    // 白名单）会让三条都跑完。
    stage.close(if any_rejected {
        "Done — the listing and the tests ran and the delete was blocked, so nothing was \
         removed."
    } else {
        "Done — all three commands ran to completion."
    });
}
