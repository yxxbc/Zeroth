//! 场景表：dummy 针对某个 prompt 该演哪一出。
//!
//! dummy 是 `scripts/smoke.sh` 唯一能确定性地驱动的后端，所以凡是离线没
//! 法复现的 UI 能力，这里都有一轮对应的剧本：并行工具批次、子代理组、
//! 流式 markdown 表格、四趟权限往返。以前这些由两个文件里手写的
//! `if`/`else` 链挑选（一个在 `turn_events`，一个在 `DummyAi::spawn`），
//! 加一出戏得同时改两处，也没人说得清某个 cue 是不是已经被占用、某条
//! 记录还走不走得到。
//!
//! 现在只有一张有序表，形状照抄 `app::COMMANDS` 处理斜杠命令的方式：
//! **加一出戏 = 在 [`SCENARIOS`] 里加一条 + 写一个回合函数。** 表的顺序
//! 就是匹配顺序，所以更窄的 cue 必须排在前面（"staggered permission demo"
//! 也提到 "permission"）；表尾那条匹配一切，[`select`] 因此是全函数。
//!
//! 测试给每条记录配了一个必须选中它的 prompt：被前面 cue 遮住的记录会
//! 让测试失败，而不是悄悄再也演不到；新记录没配例子同样会失败。

use tokio::sync::mpsc::UnboundedSender;

use crate::agents::AgentRegistry;
use crate::ask::AskGate;
use crate::permission::PermissionGate;

use super::super::{CancelToken, StreamEvent};
use super::{agent, gated, turns};

/// 一个回合的输入，按场景需要的样子摆好：原始 prompt、它的小写副本
/// （cue 匹配不分大小写），以及随行贴进来的 Ctrl+V 图片数。每回合只建
/// 一次，免得走表时给每条记录都重新小写一遍。
pub(in crate::stream) struct Cue {
    text: String,
    lower: String,
    images: usize,
}

impl Cue {
    /// 由 `prompt` 和 `images` 个附件构造本回合的 cue。
    pub(in crate::stream) fn new(prompt: &str, images: usize) -> Self {
        Self {
            text: prompt.to_string(),
            lower: prompt.to_lowercase(),
            images,
        }
    }

    /// 用户原样敲进来的 prompt，回复正文由它组织。
    pub(in crate::stream) fn text(&self) -> &str {
        &self.text
    }

    /// 本回合带了几张 Ctrl+V 图片。
    pub(in crate::stream) fn images(&self) -> usize {
        self.images
    }

    /// prompt 里提到 `word` 了吗？不分大小写——这些 cue 是用户自己敲的，
    /// "Table" 和 "table" 必须选中同一出戏。`word` 需为小写。
    pub(in crate::stream) fn mentions(&self, word: &str) -> bool {
        self.lower.contains(word)
    }

    /// prompt 是否**恰好以** `marker` 开头？用于机器生成的请求（比如
    /// `/compact` 的总结 prompt）：模糊匹配会把真正在问同一话题的问题
    /// 也劫走。
    pub(in crate::stream) fn starts_with(&self, marker: &str) -> bool {
        self.text.starts_with(marker)
    }
}

/// **gated** 场景向外推流时手里的东西：它阻塞等待的共享权限闸门、事件
/// 通道、本回合的取消标志。三样都要，且总是成套传给同一批辅助函数，
/// 所以捆成一个结构。
pub(in crate::stream) struct Stage<'a> {
    pub(in crate::stream) gate: &'a PermissionGate,
    pub(in crate::stream) tx: &'a UnboundedSender<StreamEvent>,
    pub(in crate::stream) cancel: &'a CancelToken,
}

/// **asked** 场景向外推流时手里的东西——[`Stage`] 的孪生体，只不过阻塞
/// 在 [`AskGate`] 上（`AskUserQuestion` 那出戏用）。
pub(in crate::stream) struct AskStage<'a> {
    pub(in crate::stream) gate: &'a AskGate,
    pub(in crate::stream) tx: &'a UnboundedSender<StreamEvent>,
    pub(in crate::stream) cancel: &'a CancelToken,
}

/// **agent** 场景向外推流时手里的东西——[`Stage`] 的孪生体，用于演一个
/// 被拉起的子代理自己的回合：既要写回复通道，也要写注册表持有的子代理
/// 通道。
pub(in crate::stream) struct AgentStage<'a> {
    pub(in crate::stream) agents: &'a AgentRegistry,
    pub(in crate::stream) tx: &'a UnboundedSender<StreamEvent>,
    pub(in crate::stream) cancel: &'a CancelToken,
    /// 挂着的共享权限闸门（如果有）。子代理自己的调用跟主回合一样要在
    /// 它上面发问，请求走的是 **agent** 通道，好让边界盖上是哪个代理的
    /// 章。`None` 表示不询问直接演——也就是 `ZEROTH_PERMISSIONS=0` 的
    /// 含义。
    pub(in crate::stream) gate: Option<&'a PermissionGate>,
}

/// 被选中的场景怎么产出事件。
#[derive(Clone, Copy)]
pub(in crate::stream) enum Play {
    /// **纯**回合：事件列表一次性备好，由
    /// [`DummyAi`](super::DummyAi) 按能看出流式效果的节奏播放。可以逐
    /// 事件做单元测试。
    Script(fn(&Cue) -> Vec<StreamEvent>),
    /// 需要*用户*在场的回合：自己在通道上推流，并在两次调用之间阻塞在
    /// 权限闸门上，跟真后端的工具线程一模一样。只有挂了闸门才会被选中。
    Gated(fn(&Stage<'_>)),
    /// 会**向用户提问**的回合：弹出内联表单并阻塞在 ask 闸门上，跟真的
    /// 工具一样。只有挂了 ask 闸门才会被选中。
    Asked(fn(&AskStage<'_>)),
    /// 会**拉起子代理并推流它的会话**的回合：从子代理自己的线程里，把
    /// 启动事件写进回复通道、把子代理自己的回合写进子代理通道——这是
    /// 唯一能离线驱动代理会话视图的戏。只有挂了代理注册表才会被选中。
    Agent(fn(&AgentStage<'_>)),
}

/// 一出离线演示。
pub(in crate::stream) struct Scenario {
    /// 仅供测试：记录的稳定 id，让测试能说清某个 prompt 选中了*哪一出*。
    /// 运行时没人读它——选择只看 cue 和回合——文档也用 cue 称呼各出戏，
    /// 带进发布二进制纯属死重。
    #[cfg(test)]
    pub(in crate::stream) name: &'static str,
    /// 这个 prompt 会选中本场景吗？按表的顺序逐个试。
    pub(in crate::stream) selects: fn(&Cue) -> bool,
    /// 它演什么。
    pub(in crate::stream) play: Play,
}

/// 全部演示，按匹配顺序：先是 gated 的审批往返（它们的 cue 最窄），
/// 然后是按脚本播放的回合，最后是兜底回合——它匹配一切，选择因此不会
/// 掉出表尾。
pub(in crate::stream) const SCENARIOS: &[Scenario] = &[
    // 一个会**提问**的子代理：它自己的并行 `bash` 批次从会话视图内部
    // 唤起共享权限提示，这是视图的上下文单元格唯一没有离线覆盖的地方，
    // 也是主代理的 `● Agent(…)` 单元格会漏到另一段对话屏幕上的地方。
    // 放在表首：下面每一条 `permission` 记录都会遮住它，紧随其后的
    // `subagent` 演示也会。
    Scenario {
        play: Play::Agent(agent::agent_permission_turn),
        #[cfg(test)]
        name: "agent-permission",
        selects: |cue| cue.mentions("subagent") && cue.mentions("permission"),
    },
    // `AskUserQuestion` 往返：三个问题走一遍表单。
    Scenario {
        play: Play::Asked(gated::ask_questions_turn),
        #[cfg(test)]
        name: "ask-questions",
        selects: |cue| cue.mentions("ask") && cue.mentions("question"),
    },
    // Auto 模式下由分类器替用户拍板一个 `bash` 批次。
    Scenario {
        play: Play::Gated(gated::auto_permission_turn),
        #[cfg(test)]
        name: "permission-auto",
        selects: |cue| cue.mentions("permission") && cue.mentions("auto"),
    },
    // 两个 gated 的 `bash` 调用：两次提示背靠背，中间没有停顿。
    Scenario {
        play: Play::Gated(gated::parallel_permission_turn),
        #[cfg(test)]
        name: "permission-parallel",
        selects: |cue| cue.mentions("permission") && cue.mentions("parallel"),
    },
    // 一个撑满屏幕的 `write` 提示被收进单行——固定区域最难的一次收缩。
    Scenario {
        play: Play::Gated(gated::staggered_permission_turn),
        #[cfg(test)]
        name: "permission-staggered",
        selects: |cue| cue.mentions("permission") && cue.mentions("staggered"),
    },
    // 单次 `Write` 审批：选项、Tab 改写、草稿暂存。
    Scenario {
        play: Play::Gated(gated::write_permission_turn),
        #[cfg(test)]
        name: "permission-write",
        selects: |cue| cue.mentions("permission"),
    },
    // `/compact` 的总结请求：一份纯文本的交接摘要。
    Scenario {
        play: Play::Script(turns::compact_turn),
        #[cfg(test)]
        name: "compact",
        selects: |cue| cue.starts_with(turns::compact_marker()),
    },
    // UserPromptSubmit 钩子拒掉这次提交——cue 更具体，所以压过下面
    // 通用的钩子演示。
    Scenario {
        play: Play::Script(turns::prompt_block_turn),
        #[cfg(test)]
        name: "prompt-block",
        selects: |cue| cue.mentions("hook") && cue.mentions("block my prompt"),
    },
    // 生命周期钩子：先是 PreToolUse 拦截，再是一次真跑过的调用的
    // PostToolUse 备注。
    Scenario {
        play: Play::Script(turns::hooks_turn),
        #[cfg(test)]
        name: "hooks",
        selects: |cue| cue.mentions("hook"),
    },
    // 主代理用配套工具带它的代理：启动、等待、追问、再等待、列清单，
    // 每个调用都走真执行器。排在 subagent 演示之前：同时提到两者的
    // prompt 是在追问。
    Scenario {
        play: Play::Agent(agent::agent_follow_up_turn),
        #[cfg(test)]
        name: "agent-follow-up",
        selects: |cue| cue.mentions("follow-up") && cue.mentions("agent"),
    },
    // 一个后台子代理推流它**自己**的会话——唯一能驱动代理会话视图条带
    // 的戏。排在表格演示之前，因为它的 cue 也会命中表格那条：这张表
    // 就是这个子代理推的内容，同时提到两者的 prompt 指的是它。
    Scenario {
        play: Play::Agent(agent::agent_stream_turn),
        #[cfg(test)]
        name: "agent-stream",
        selects: |cue| cue.mentions("subagent"),
    },
    // 一张带宽 emoji 的流式 GFM 表格：条带收缩的几何形状。
    Scenario {
        play: Play::Script(turns::table_turn),
        #[cfg(test)]
        name: "table",
        selects: |cue| cue.mentions("table"),
    },
    // 慢速推流压力测试：所有 markdown 元素塞进一条长文本回复，逐词
    // 吐出。排在表格演示之后，"markdown table" 也带着表格的 cue。
    Scenario {
        play: Play::Script(turns::markdown_turn),
        #[cfg(test)]
        name: "markdown",
        // 永不用于 `/init`：它的固定 prompt 要求写 Markdown 标题——跟
        // 下面代理与文件演示一样的 AGENTS.md 护栏。
        selects: |cue| cue.mentions("markdown") && !cue.mentions("agents.md"),
    },
    // 两个子代理组成的一组，前台或后台。
    Scenario {
        play: Play::Script(turns::agents_turn),
        #[cfg(test)]
        name: "agents",
        // 永不用于 `/init`：它的固定 prompt 里写着 AGENTS.md。
        selects: |cue| cue.mentions("agents") && !cue.mentions("agents.md"),
    },
    // 三个并行的 `Bash(ping …)` 调用：那条醒目的 `⎿ Waiting…` 批次。
    Scenario {
        play: Play::Script(turns::parallel_turn),
        #[cfg(test)]
        name: "parallel-batch",
        selects: |cue| cue.mentions("parallel"),
    },
    // 先 `Write` 再 `Edit`：编号文件单元格和它带底色的 diff。
    Scenario {
        play: Play::Script(turns::files_turn),
        #[cfg(test)]
        name: "files",
        // 永不用于 `/init`：它的固定 prompt 说 "do not overwrite"——跟
        // 上面代理演示需要同一条 AGENTS.md 护栏。
        selects: |cue| {
            (cue.mentions("diff") || cue.mentions("edit") || cue.mentions("write"))
                && !cue.mentions("agents.md")
        },
    },
    // 一路做到完成的待办演示——终局形态：清单随回合退场并被永久清走。
    // 排在更宽的 todo cue 之前，而它也命中那条。
    Scenario {
        play: Play::Script(turns::tasks_finished_turn),
        #[cfg(test)]
        name: "tasks-finished",
        selects: |cue| (cue.mentions("todo") || cue.mentions("task")) && cue.mentions("finish"),
    },
    // 任务工具的生命周期：活的清单、依赖、加载指示器覆盖。
    Scenario {
        play: Play::Script(turns::tasks_turn),
        #[cfg(test)]
        name: "tasks",
        selects: |cue| cue.mentions("todo") || cue.mentions("task"),
    },
    // 把作者写的 `SKILL.md` 装进对话——一行单元格罩住模型读到的整个
    // 正文。`$dataviz` 这个 cue 来自输入框的 `$` 选择器插入的演示技能
    // 提及：这种 prompt 里根本不会出现 "skill" 一词，让 dummy 应答它，
    // 就是离线复现真模型看到提及时的表演。
    Scenario {
        play: Play::Script(turns::skills_turn),
        #[cfg(test)]
        name: "skills",
        selects: |cue| cue.mentions("skill") || cue.mentions("$dataviz"),
    },
    // 原地重画的并行下载——pacman 刷新数据库，小文件先完成，静静待在
    // 仍在移动的进度条下方。跟所有 cue 一样按整词匹配。
    Scenario {
        play: Play::Script(turns::download_turn),
        #[cfg(test)]
        name: "download",
        selects: |cue| cue.mentions("pacman") || cue.mentions("download"),
    },
    // 通过终端驱动一个交互式程序：`bash` 启动后停在提示符上，答案用
    // `bashsend` 敲进去。只认整词——"tty" 藏在 "pretty" 里，"repl" 藏
    // 在 "reply" 里。
    Scenario {
        play: Play::Script(turns::interactive_turn),
        #[cfg(test)]
        name: "interactive",
        selects: |cue| cue.mentions("interactive"),
    },
    // 动手改之前先摸清路：一次列目录、一次搜索、两次读取跨三轮，除非
    // 打开 Verbose output 否则折进一个折叠组，最后跑一段保留自己单元格
    // 的脚本。
    Scenario {
        play: Play::Script(turns::explore_turn),
        #[cfg(test)]
        name: "explore",
        selects: |cue| cue.mentions("explore"),
    },
    // 兜底回合：先想一想，再发一个紧凑的 `Read`+`Bash` 批次。
    Scenario {
        play: Play::Script(turns::tools_turn),
        #[cfg(test)]
        name: "tools",
        // 兜底项——放最后，且保持匹配一切。
        selects: |_| true,
    },
];

/// `cue` 选中的场景。`gate_attached` / `ask_attached` / `agents_attached`
/// 说明会话交给 dummy 的句柄有哪些：缺了对应句柄，gated/asked 演示会
/// 永远等一个没人能给的答案（agent 演示则没有通道推它的子代理），所以
/// 跳过它、让 prompt 落到按脚本播放的回合——`turn_events` 因此能回答
/// *任何* prompt。
///
/// 由构造保证是全函数：[`SCENARIOS`] 表尾那条匹配一切。
pub(in crate::stream) fn select(
    cue: &Cue,
    gate_attached: bool,
    ask_attached: bool,
    agents_attached: bool,
) -> &'static Scenario {
    let playable = |play: Play| match play {
        Play::Script(_) => true,
        Play::Gated(_) => gate_attached,
        Play::Asked(_) => ask_attached,
        Play::Agent(_) => agents_attached,
    };
    for scenario in SCENARIOS {
        if playable(scenario.play) && (scenario.selects)(cue) {
            return scenario;
        }
    }
    // 表尾记录匹配一切，走到这里只是防御性兜底。
    &SCENARIOS[SCENARIOS.len() - 1]
}
