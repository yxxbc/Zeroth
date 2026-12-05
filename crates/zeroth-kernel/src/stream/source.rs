//! 后端接缝：事件循环唯一依赖的 trait。

use std::path::PathBuf;
use std::sync::Arc;
use std::thread::JoinHandle;

use tokio::sync::mpsc::UnboundedSender;

use zeroth_model::context::ContextMessage;
use zeroth_model::context::ToolDefinition;

use crate::stream::{CancelToken, StreamEvent};

/// 流式回复的来源。实现它就能把任意模型接进应用：事件循环只认这个 trait，
/// 不依赖任何具体后端。
///
/// `spawn` 必须立刻返回，把实际工作放到后台线程（或任务）上；该线程**只能往
/// `tx` 发送**，绝不能读 stdin（终端初始化和 `insert_before` 独占 stdin，见
/// `main.rs`）。它应当轮询 `cancel`，一旦收到取消请求就尽早收手；失败时可以发
/// [`StreamEvent::Error`] 代替 [`StreamEvent::StreamDone`]。
///
/// `images` 是本轮通过 Ctrl+V 粘贴的图片的临时 PNG 路径（对应 codex 的
/// `UserInput::LocalImage` 类型化通道，与文本 `prompt` 分开）。真正的视觉后端会
/// 逐个读取文件并挂到请求上；内置 `DummyAi` 没有视觉能力，只会确认图片数量。
/// 参见 `docs/input/image-paste.md`。
///
/// `context` 是到此刻为止的完整对话：在用户消息落盘之后由
/// `context::context_messages` 从历史导出，因此最后一项*就是*当前消息（含文本与
/// 附件）。真实后端会原样发送它，模型才不会丢失上下文；dummy 则忽略它（回复是
/// 预设的）。参见 `docs/architecture/context.md`。
pub trait ReplySource {
    fn spawn(
        &self,
        prompt: String,
        images: Vec<PathBuf>,
        context: Vec<ContextMessage>,
        tx: UnboundedSender<StreamEvent>,
        cancel: CancelToken,
    ) -> JoinHandle<()>;

    /// 该后端作答时使用的模型 id，显示在输入框下方的会话上下文脚注里
    /// （见 `docs/ui/footer.md`）。真实后端返回自己的模型名。
    fn model_name(&self) -> String;

    /// 该后端在每次请求前追加的系统提示词（若有）。暴露出来是为了让 Ctrl+D
    /// 上下文调试视图能展示*完整*的上下文窗口（见
    /// `docs/architecture/context.md`）。dummy 不发送任何系统提示词。
    fn system_prompt(&self) -> Option<String> {
        None
    }

    /// `agent_type` 类型的**子代理**所收到的系统提示词。和
    /// [`system_prompt`](ReplySource::system_prompt) 一样暴露出来，好让*代理会话
    /// 视图*的 Ctrl+D 显示真实内容（`docs/agents/agent-tool.md`）。默认取后端自身
    /// 的提示词：没有独立的子代理提示词时，启动的代理只会拿到同一份。`LlmBackend`
    /// 会用该类型的定义覆盖它——有正文就用正文，否则用主提示词——再附上子代理说明
    /// （`prompts/subagent.md`、`docs/agents/subagents.md`）；正因为不同类型可能
    /// 收到不同提示词，这里才需要 `agent_type` 参数。
    fn agent_system_prompt(&self, agent_type: &str) -> Option<String> {
        let _ = agent_type;
        self.system_prompt()
    }

    /// `agent_type` 类型的**子代理**在任务提示词之前收到的
    /// `<system-reminder>`：本会话的技能清单——全新的上下文本来不会带上它
    /// （`docs/agents/subagents.md`）。与
    /// [`agent_system_prompt`](ReplySource::agent_system_prompt) 并列暴露，原因也
    /// 相同：代理会话视图的 Ctrl+D 必须展示该代理实际读到的东西，而这份简报正是
    /// 历史条目里没有的那一半。会话没有技能、或该类型的 `tools:` 没给 `Skill`
    /// 时返回 `None`（清单与工具是一起出现的）。
    fn agent_system_reminder(&self, agent_type: &str) -> Option<String> {
        let _ = agent_type;
        None
    }

    /// 下一次请求提供给模型的工具——每个的 wire 名称与 schema，序列化结果与客户端
    /// 实际发送的完全一致。暴露出来是为了让 `/context` 页面显示它们占用了窗口的
    /// 多少（`docs/architecture/context-usage.md`）。页面打开时会在循环底部读取，
    /// 所以后端应交出共享句柄，而不是每次调用都重新构建集合。不提供工具的后端返回
    /// 空——dummy 什么都不发给模型。
    fn tool_definitions(&self) -> Arc<[ToolDefinition]> {
        Arc::default()
    }

    /// `agent_type` 类型的**子代理**可用的工具——与其启动时构建的允许清单一致，
    /// 供其会话视图内的 `/context` 页面使用，与
    /// [`agent_system_prompt`](ReplySource::agent_system_prompt) 并列。
    fn agent_tool_definitions(&self, agent_type: &str) -> Arc<[ToolDefinition]> {
        let _ = agent_type;
        Arc::default()
    }

    /// 当定义里固定了模型时（`model:`，见 `docs/agents/subagents.md`），
    /// `agent_type` 类型的**子代理**使用的模型；否则为 `None`，表示继承会话的
    /// 模型。与上面两个方法并列暴露，理由相同：代理会话视图的脚注要写出被查看代理
    /// 实际运行的模型，并按*那个*模型的窗口而非主代理的窗口来衡量其上下文
    /// （`docs/agents/agent-context-gauge.md`）。默认值——dummy、没有定义的后端
    /// ——是继承。
    fn agent_model(&self, agent_type: &str) -> Option<String> {
        let _ = agent_type;
        None
    }

    /// **自动模式分类器的任务上下文**，已渲染：分类器在每条命令和 MCP 调用之前
    /// 读的那段有界任务上下文（本轮用户请求 + 到目前为止执行的动作）。暴露它是
    /// 为了让 Ctrl+D 视图的分类器页面（Tab）显示下一次判定会看到什么
    /// （`docs/state/permissions.md`）。实时读取：它随回合推进而增长、随对话进行
    /// 而滚动窗口，所以边界在每次绘制时拉取，而不是缓存。后端不记日志时返回
    /// `None`——例如 dummy，其离线自动模式演示用的是纯启发式
    /// （`permission::auto_verdict`），根本不经过分类器。
    fn classifier_context(&self) -> Option<String> {
        None
    }

    /// **自动模式分类器的系统提示词**：每条判定都据此裁量的固定规则集，内容与发给
    /// 分类器的完全一致。与
    /// [`classifier_context`](ReplySource::classifier_context) 并列暴露，好让 Ctrl+D
    /// 分类器页面展示审查者被告知的内容（位于其看到的材料之上），并压缩到只剩结构
    /// （`docs/state/permissions.md`）。每个后端它是常量，因此边界在读取
    /// [`system_prompt`](ReplySource::system_prompt) 时一并读取，而不是每次绘制都
    /// 读。后端没有分类器时返回 `None`——例如 dummy，其离线自动模式演示用的是纯
    /// 启发式。
    fn classifier_system_prompt(&self) -> Option<String> {
        None
    }

    /// 向一个运行中或已结束的子代理会话发送聊天消息（`docs/agents/agent-tool.md`、
    /// `docs/input/queue.md`）。后端的注册表——唯一知道循环是否还在跑的地方——负责
    /// 判断属于哪种情况，并通过返回的 [`AgentChatDelivery`] 说明；循环据此渲染消息。
    /// 默认实现（dummy、没有子代理注册表的后端）一律拒绝，循环弹一条 toast。
    fn spawn_agent_chat(&self, _id: &str, _text: &str) -> AgentChatDelivery {
        AgentChatDelivery::Declined
    }

    /// 该子代理此刻能否接**新一轮**——已结束、未停止且可恢复？Tab 后续队列在交付
    /// 之前会先问，这样消息会开启它自己的续跑，而不是被排进一个仍在进行的运行里
    /// 当 steer 用（`docs/input/queue.md`）。答案由注册表给出，而非花名册，理由见
    /// [`AgentChatDelivery`]。默认（没有子代理的后端）为 `false`：没有可续的对象。
    fn agent_ready_for_turn(&self, _id: &str) -> bool {
        false
    }

    /// 取回排进该子代理运行中循环的**最后一条**消息——在其会话视图里按 Alt+Up，
    /// 对应主会话的 `SteerQueue::take_last`。一旦其轮次边界已经读过，就只能返回
    /// `None`，这是唯一诚实的答案。
    fn reclaim_agent_input(&self, _id: &str) -> Option<String> {
        None
    }
}

/// 发往子代理会话的消息最终去向——注册表给出的答案，循环不得再作二次判断：花名册
/// 状态若比注册表晚一个事件，要么让排队中的行永远悬着，要么把消息记录两次。
/// 参见 `docs/input/queue.md`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentChatDelivery {
    /// 代理正在运行：消息进入它的队列，在下一个轮次边界抵达其循环，届时由
    /// `StreamEvent::Steered` 宣布。等待期间显示在输入框上方
    /// （`App::queue_agent_chat`）。
    Queued,
    /// 代理处于空闲：以该消息作为最新用户轮次启动了一次**续跑**。不会有任何事件来
    /// 宣布它——它已经在请求里了——所以循环现在就像处理空闲提交那样把它记下来
    /// （`App::agent_chat`）。
    Started,
    /// 此处没有子代理（dummy），或者 id 未知。
    Declined,
}
