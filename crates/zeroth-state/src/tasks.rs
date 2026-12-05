//! 任务工具的纯模型：`taskcreate` / `taskget` / `tasklist` / `taskupdate` 四个调用
//! 共同操作的那张清单、它们返回的每一句结果文本，以及执行器与事件循环共享的注册表。
//! 见 `docs/tools/task-tools.md`。
//!
//! 结构上去掉了单 agent 终端里用不上的字段（`owner`、`metadata`）。这里全是纯逻辑
//! 并逐条单测；唯一的 I/O 边界是一个 `Arc<Mutex<…>>`（[`TaskRegistry`]，与
//! `ask::AskGate` 同一个形状）。
//!
//! 结果文本是**给模型看的契约**，不是普通文案：模型照着它推进下一步，所以措辞
//! 与字段顺序都固定，改动等于改协议。

use std::sync::{Arc, Mutex};

use serde::Deserialize;

/// `taskcreate` 的线上名字（小写，与其他工具一致）。
pub const TASK_CREATE_TOOL: &str = "taskcreate";
/// `taskget` 的线上名字。
pub const TASK_GET_TOOL: &str = "taskget";
/// `tasklist` 的线上名字。
pub const TASK_LIST_TOOL: &str = "tasklist";
/// `taskupdate` 的线上名字。
pub const TASK_UPDATE_TOOL: &str = "taskupdate";

/// 四个任务的线上名字，按定义顺序。
pub const TASK_TOOL_NAMES: [&str; 4] = [
    TASK_CREATE_TOOL,
    TASK_GET_TOOL,
    TASK_LIST_TOOL,
    TASK_UPDATE_TOOL,
];

/// `name` 是不是任务工具的线上名字？`run_agent` 靠这个谓词决定一次调用是任务调用
/// （走 `StreamEvent::TaskCall`）还是普通的 `ToolStart`/`ToolEnd` 对
/// （`docs/tools/task-tools.md`）。
#[must_use]
pub fn is_task_tool(name: &str) -> bool {
    TASK_TOOL_NAMES.contains(&name)
}

/// 线上名字对应的展示名（`taskcreate` → `TaskCreate`），其余返回 `None`——供
/// `llm::tools::display_name` 使用。
#[must_use]
pub fn task_display_name(wire: &str) -> Option<&'static str> {
    match wire {
        TASK_CREATE_TOOL => Some("TaskCreate"),
        TASK_GET_TOOL => Some("TaskGet"),
        TASK_LIST_TOOL => Some("TaskList"),
        TASK_UPDATE_TOOL => Some("TaskUpdate"),
        _ => None,
    }
}

/// 任务的生命周期状态：`pending` → `in_progress` → `completed`。
///
/// 线上还有一个 `deleted`，但它是一次**动作**而不是一种状态：它只出现在
/// `taskupdate` 的 `status` 字段里，由 [`TaskStore::run_update`] 就地处理，从不
/// 存进清单——所以 [`from_wire`](Self::from_wire) 对它返回 `None`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskStatus {
    #[default]
    Pending,
    InProgress,
    Completed,
}

impl TaskStatus {
    /// 线上写法。
    #[must_use]
    pub const fn wire(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
        }
    }

    /// 读线上写法；不认识的一律 `None`（含 `deleted`）。
    #[must_use]
    pub fn from_wire(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "in_progress" => Some(Self::InProgress),
            "completed" => Some(Self::Completed),
            _ => None,
        }
    }
}

/// 一条任务：模型用 `#id` 指代它，建它时给的标题与描述，进行中时 spinner 转的
/// 那句现在进行时（`active_form`，可缺省），它的状态，以及在它可以开始之前必须
/// 完成的任务。
///
/// 依赖只存**一个方向**（`blocked_by`）；反方向的“我阻塞了谁”每次扫一遍现算
/// （[`TaskStore::blocks_of`]），于是两个方向不可能对不上。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    pub id: u64,
    pub subject: String,
    pub description: String,
    pub active_form: Option<String>,
    pub status: TaskStatus,
    pub blocked_by: Vec<u64>,
}

/// `taskcreate` 的参数。
///
/// 依赖字段**不在**给模型的 schema 里（那是 `taskupdate` 的事），但实测有模型会把
/// 它们直接折进创建调用（gpt-4o-mini 首次运行即如此），而且两种拼写都可能出现，
/// 所以两种都认：悄悄丢掉既不给模型报错，也不给用户结果，是最糟的结局。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CreateArgs {
    pub subject: String,
    pub description: String,
    #[serde(default, rename = "activeForm")]
    pub active_form: Option<String>,
    /// 必须等新任务完成后才能开始的任务。
    #[serde(default, alias = "addBlocks")]
    pub blocks: Option<Vec<String>>,
    /// 必须先完成、新任务才能开始的任务。
    #[serde(default, rename = "blockedBy", alias = "addBlockedBy")]
    pub blocked_by: Option<Vec<String>>,
}

/// `taskget` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GetArgs {
    #[serde(rename = "taskId")]
    pub task_id: String,
}

/// `taskupdate` 的参数。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UpdateArgs {
    #[serde(rename = "taskId")]
    pub task_id: String,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, rename = "activeForm")]
    pub active_form: Option<String>,
    /// `pending` / `in_progress` / `completed`，或 `deleted` 表示删除。
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, rename = "addBlocks")]
    pub add_blocks: Option<Vec<String>>,
    #[serde(default, rename = "addBlockedBy")]
    pub add_blocked_by: Option<Vec<String>>,
}

/// 闲置摘要行上的几个计数（[`TaskStore::counts`]）：一共几条、完成几条、进行中
/// 几条、还没开始几条。
///
/// 三者是一个**划分**，不是重叠的集合：`open` 只数 `pending`，所以
/// `completed + in_progress + open == total`。这是唯一能让那一行对得上的读法——
/// 把进行中的那条同时算进 `in progress` 和 `open`，三条任务的清单会报出四条的量。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TaskCounts {
    pub total: usize,
    pub completed: usize,
    pub in_progress: usize,
    pub open: usize,
}

/// 任务清单本身；克隆它就是一份**快照**——随 `StreamEvent::TaskCall` 走、挂在
/// `App::tasks` 上给清单条用、并被记进每条任务调用的历史项，好让 `/resume` 与
/// 回退恢复到当时那一份（`docs/tools/task-tools.md`）。
///
/// `next_id` 是**用过的最大 id**，只增不减：删掉 `#1–3` 之后新任务是 `#4`，这正是
/// “旧的确实没了、不是重新编号”的证据。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskStore {
    tasks: Vec<Task>,
    next_id: u64,
}

impl TaskStore {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 从“任务 + 记录下的最大 id”重建（`/resume` 用）。
    ///
    /// 记录下来的数可能比现存任务自己的 id 还小（例如最后一个任务被删了才存的档），
    /// 取两者较大者，免得复活旧编号。
    #[must_use]
    pub fn from_parts(tasks: Vec<Task>, next_id: u64) -> Self {
        let highest = tasks.iter().map(|task| task.id).max().unwrap_or(0);
        Self {
            tasks,
            next_id: next_id.max(highest),
        }
    }

    /// 全部任务，按 id 升序（id 只增，所以也就是创建顺序）。
    #[must_use]
    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    /// 用过的最大 id（一条都没有时是 0）。
    #[must_use]
    pub const fn high_water(&self) -> u64 {
        self.next_id
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// `id` 对应的任务。
    #[must_use]
    pub fn get(&self, id: u64) -> Option<&Task> {
        self.tasks.iter().find(|task| task.id == id)
    }

    /// 挡住 `task` 的、**还没完成**的几条的 id，升序。
    ///
    /// 已经完成或已被删掉的阻塞者不再算数——这正是清单后缀 `› blocked by #2` 与
    /// `tasklist` 的 `[blocked by #2]` 要显示的内容。
    #[must_use]
    pub fn open_blockers(&self, task: &Task) -> Vec<u64> {
        let mut open: Vec<u64> = task
            .blocked_by
            .iter()
            .copied()
            .filter(|&id| {
                self.get(id)
                    .is_some_and(|blocker| blocker.status != TaskStatus::Completed)
            })
            .collect();
        open.sort_unstable();
        open
    }

    /// 被 `id` 挡住的那些任务（`blocked_by` 现算出来的反方向），升序——
    /// `taskget` 的 `Blocks:` 行。
    #[must_use]
    pub fn blocks_of(&self, id: u64) -> Vec<u64> {
        self.tasks
            .iter()
            .filter(|task| task.blocked_by.contains(&id))
            .map(|task| task.id)
            .collect()
    }

    /// 这份计划**做完了**吗——非空，且每一条都已完成。空清单不算“做完”（本来就
    /// 没有计划），[`retire_if_finished`](Self::retire_if_finished) 据此行动。
    #[must_use]
    pub fn all_completed(&self) -> bool {
        !self.tasks.is_empty()
            && self
                .tasks
                .iter()
                .all(|task| task.status == TaskStatus::Completed)
    }

    /// **退休一份做完的计划**：全部打勾之后清单已经没用了，于是在下一个回合边界
    /// 整份丢掉——清单条消失并且**保持消失**，模型接下来起的是真正的新计划，而不是
    /// 一列旧勾后面又续一行（`docs/tools/task-tools.md`）。还剩活儿的计划原样留着。
    ///
    /// id 的**水位留下来**（[`high_water`](Self::high_water)）：退休了 `#1–3` 之后
    /// 下一条仍是 `#4`，与删除给出的是同一份连续性证明。返回是否真退掉了一份，让
    /// 边界知道要重新同步共享注册表。
    pub fn retire_if_finished(&mut self) -> bool {
        if !self.all_completed() {
            return false;
        }
        self.tasks.clear();
        true
    }

    /// 完成 / 进行中 / 未开始各几条（[`TaskCounts`] 的三划分）。
    #[must_use]
    pub fn counts(&self) -> TaskCounts {
        let count = |status: TaskStatus| {
            self.tasks
                .iter()
                .filter(|task| task.status == status)
                .count()
        };
        TaskCounts {
            total: self.tasks.len(),
            completed: count(TaskStatus::Completed),
            in_progress: count(TaskStatus::InProgress),
            open: count(TaskStatus::Pending),
        }
    }

    /// 清单此刻想用的那句现在进行时：**第一条**进行中任务的 `active_form`，没有就
    /// 用它的标题；一条进行中的都没有时返回 `None`（那时用本回合自己的动词）。
    /// 见 `docs/tools/task-tools.md`。
    #[must_use]
    pub fn running_form(&self) -> Option<&str> {
        let running = self
            .tasks
            .iter()
            .find(|task| task.status == TaskStatus::InProgress)?;
        Some(
            running
                .active_form
                .as_deref()
                .unwrap_or(running.subject.as_str()),
        )
    }

    /// 按线上名字派发一次任务调用。`Ok` 是给模型看的结果文本，`Err` 是它能读到并
    /// 自行改错的失败文本。
    ///
    /// # Errors
    /// 参数解析失败、id 不存在或取值非法时，返回给模型看的那句话。
    pub fn run_tool(&mut self, name: &str, arguments: &str) -> Result<String, String> {
        match name {
            TASK_CREATE_TOOL => self.run_create(arguments),
            TASK_GET_TOOL => self.run_get(arguments),
            TASK_LIST_TOOL => Ok(self.run_list()),
            TASK_UPDATE_TOOL => self.run_update(arguments),
            other => Err(format!("unknown task tool: {other}")),
        }
    }

    /// `taskcreate`：按下一个 id 追加一条 pending 任务，并把模型折进来的依赖接好
    /// （[`CreateArgs`]）。结果：`Task #3 created successfully: {subject}`。
    ///
    /// # Errors
    /// 参数解析不了、标题为空白，或者依赖指向不存在的任务。
    pub fn run_create(&mut self, arguments: &str) -> Result<String, String> {
        let args: CreateArgs = decode(arguments)?;
        if args.subject.trim().is_empty() {
            return Err("subject must not be empty".to_string());
        }
        // 先验依赖再建：一个坏 id 不该留下半条任务。新任务此时还没有 id，自然也
        // 不会把自己当成依赖（自查只对着已经存在的 id，而 0 永远不是其中之一）。
        let blocks = self.resolve_ids(0, args.blocks.as_deref())?;
        let blocked_by = self.resolve_ids(0, args.blocked_by.as_deref())?;

        let id = self.next_id + 1;
        self.next_id = id;
        self.tasks.push(Task {
            id,
            subject: args.subject.clone(),
            description: args.description,
            active_form: args.active_form.filter(|form| !form.trim().is_empty()),
            status: TaskStatus::Pending,
            blocked_by,
        });
        // 新任务阻塞了谁 → 谁就被新任务阻塞。
        for target in blocks {
            if let Some(entry) = self.tasks.iter_mut().find(|task| task.id == target)
                && !entry.blocked_by.contains(&id)
            {
                entry.blocked_by.push(id);
            }
        }
        Ok(format!("Task #{id} created successfully: {}", args.subject))
    }

    /// `taskget`：完整细节——`Task #3: {subject}` / `Status: …` / `Description: …`，
    /// 有链接时再加 `Blocked by: #1, #2` / `Blocks: #4`。
    ///
    /// # Errors
    /// 参数解析失败或 id 不存在。
    pub fn run_get(&self, arguments: &str) -> Result<String, String> {
        let args: GetArgs = decode(arguments)?;
        let id = task_id(&args.task_id)?;
        let task = self.get(id).ok_or_else(|| missing(&args.task_id))?;

        let mut lines = vec![
            format!("Task #{id}: {}", task.subject),
            format!("Status: {}", task.status.wire()),
            format!("Description: {}", task.description),
        ];
        if !task.blocked_by.is_empty() {
            lines.push(format!("Blocked by: {}", ids_text(&task.blocked_by)));
        }
        let blocks = self.blocks_of(id);
        if !blocks.is_empty() {
            lines.push(format!("Blocks: {}", ids_text(&blocks)));
        }
        Ok(lines.join("\n"))
    }

    /// `tasklist`：每条任务一行 `#3 [pending] {subject}`（按 id 升序），被挡住的
    /// 加一句 `[blocked by #2]`，只列**还没完成**的阻塞者；空清单回 `No tasks found`。
    #[must_use]
    pub fn run_list(&self) -> String {
        if self.tasks.is_empty() {
            return "No tasks found".to_string();
        }
        self.tasks
            .iter()
            .map(|task| {
                let mut line = format!("#{} [{}] {}", task.id, task.status.wire(), task.subject);
                let blockers = self.open_blockers(task);
                if !blockers.is_empty() {
                    line.push_str(&format!(" [blocked by {}]", ids_text(&blockers)));
                }
                line
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// `taskupdate`：改指名的字段（只报**真正变了**的：`Updated task #3 status`）、
    /// 接依赖（`addBlocks` / `addBlockedBy`），或者用 `status: "deleted"` 永久删除
    /// 一条任务、并从其他任务的 `blocked_by` 里把它抹掉。校验是原子的：id 不存在
    /// 或取值非法时什么都不改。
    ///
    /// # Errors
    /// 参数解析失败、任务或依赖的 id 不存在、状态取值非法，或把自己当依赖。
    pub fn run_update(&mut self, arguments: &str) -> Result<String, String> {
        let args: UpdateArgs = decode(arguments)?;
        let id = task_id(&args.task_id)?;
        let index = self
            .tasks
            .iter()
            .position(|task| task.id == id)
            .ok_or_else(|| missing(&args.task_id))?;

        // 删除走自己的早退路径：移走那条，再把它从其余任务的依赖里抹掉。
        if args.status.as_deref() == Some("deleted") {
            self.tasks.remove(index);
            for task in &mut self.tasks {
                task.blocked_by.retain(|&blocker| blocker != id);
            }
            return Ok(format!("Updated task #{id} deleted"));
        }

        // 先把该验的全验完，再动数据：一个坏值不该留下改了一半的任务。
        let status = match args.status.as_deref() {
            Some(raw) => Some(TaskStatus::from_wire(raw).ok_or_else(|| {
                format!("invalid status: {raw} (pending, in_progress, completed, or deleted)")
            })?),
            None => None,
        };
        let blocks = self.resolve_ids(id, args.add_blocks.as_deref())?;
        let blocked_by = self.resolve_ids(id, args.add_blocked_by.as_deref())?;

        // 报告里的字段顺序：subject、description、activeForm、status，再是依赖。
        let mut changed: Vec<&str> = Vec::new();
        {
            let task = &mut self.tasks[index];
            if let Some(subject) = args.subject.filter(|subject| *subject != task.subject) {
                task.subject = subject;
                changed.push("subject");
            }
            if let Some(description) = args
                .description
                .filter(|description| *description != task.description)
            {
                task.description = description;
                changed.push("description");
            }
            if let Some(form) = args
                .active_form
                .filter(|form| task.active_form.as_ref() != Some(form))
            {
                task.active_form = Some(form);
                changed.push("activeForm");
            }
            if let Some(status) = status.filter(|status| *status != task.status) {
                task.status = status;
                changed.push("status");
            }
        }
        // addBlocks：本任务挡住每个目标 → 目标被本任务挡住。
        let mut wired_blocks = false;
        for target in blocks {
            if let Some(entry) = self.tasks.iter_mut().find(|task| task.id == target)
                && !entry.blocked_by.contains(&id)
            {
                entry.blocked_by.push(id);
                wired_blocks = true;
            }
        }
        if wired_blocks {
            changed.push("blocks");
        }
        // addBlockedBy：每个指名任务挡住本任务。
        let mut wired_blocked_by = false;
        {
            let task = &mut self.tasks[index];
            for blocker in blocked_by {
                if !task.blocked_by.contains(&blocker) {
                    task.blocked_by.push(blocker);
                    wired_blocked_by = true;
                }
            }
        }
        if wired_blocked_by {
            changed.push("blockedBy");
        }
        Ok(format!("Updated task #{id} {}", changed.join(", "))
            .trim_end()
            .to_string())
    }

    /// 把一组 `addBlocks` / `addBlockedBy` 里的 id 解析并对着清单校验：每个 id
    /// 都必须指向存在的任务，且不能是 `self_id`（任务不能依赖自己）。返回解析后的
    /// id，顺序保持。
    fn resolve_ids(&self, self_id: u64, raw: Option<&[String]>) -> Result<Vec<u64>, String> {
        let Some(raw) = raw else {
            return Ok(Vec::new());
        };
        let mut ids = Vec::with_capacity(raw.len());
        for value in raw {
            let id = task_id(value)?;
            if id == self_id {
                return Err(format!("Task #{id} cannot depend on itself"));
            }
            if self.get(id).is_none() {
                return Err(missing(value));
            }
            ids.push(id);
        }
        Ok(ids)
    }
}

/// `#1, #2, #3`——各条子句共用的 id 列表写法。
fn ids_text(ids: &[u64]) -> String {
    ids.iter()
        .map(|id| format!("#{id}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// 找不到任务时的文本，用模型原样发来的值拼，好让它看到自己写了什么。
fn missing(raw: &str) -> String {
    let clean = raw.trim().trim_start_matches('#');
    format!("Task #{clean} not found")
}

/// 解析模型发来的任务 id：线上形状是 `"3"`，但展示处处都带 `#`，所以模型回显
/// `"#1"` 也必须认。解析不了的一律当“不存在”。
fn task_id(raw: &str) -> Result<u64, String> {
    raw.trim()
        .trim_start_matches('#')
        .parse::<u64>()
        .map_err(|_| missing(raw))
}

/// 解析工具调用的原始 JSON 参数；空串按 `{}` 处理，错误压成模型看得懂的短句
/// （本模块不能依赖 `llm`，所以这里是那套解析的本地版）。
fn decode<T: for<'de> Deserialize<'de>>(arguments: &str) -> Result<T, String> {
    let trimmed = arguments.trim();
    let text = if trimmed.is_empty() { "{}" } else { trimmed };
    serde_json::from_str(text).map_err(|error| format!("invalid tool arguments: {error}"))
}

/// 共享的任务清单：执行器在工具线程上改它，事件循环读它、替换它——与
/// `background::BackgroundRegistry` 同一个形状。可克隆，每个克隆都是同一张清单。
/// 见 `docs/tools/task-tools.md`。
#[derive(Debug, Clone, Default)]
pub struct TaskRegistry {
    inner: Arc<Mutex<TaskStore>>,
}

impl TaskRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// 对着共享清单跑一次任务调用，返回给模型看的结果与**调用后的快照**（随
    /// `StreamEvent::TaskCall` 送到清单条的那个）。
    pub fn run_tool(&self, name: &str, arguments: &str) -> (Result<String, String>, TaskStore) {
        let mut store = self.lock();
        let result = store.run_tool(name, arguments);
        (result, store.clone())
    }

    /// 当前状态的克隆。
    #[must_use]
    pub fn snapshot(&self) -> TaskStore {
        self.lock().clone()
    }

    /// 整份替换——`/clear`（换空清单）、`/resume` 载入、回退到切口处的快照。
    /// 见 `docs/tools/task-tools.md`。
    pub fn replace(&self, store: TaskStore) {
        *self.lock() = store;
    }

    /// 取锁；持有者 panic 过也照样返回数据——结构本身没坏（与 `ask::AskGate` 同样
    /// 的处理）。
    fn lock(&self) -> std::sync::MutexGuard<'_, TaskStore> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 建一条任务，描述自动带上标题。
    fn add(store: &mut TaskStore, subject: &str) -> String {
        let args = serde_json::json!({
            "subject": subject,
            "description": format!("{subject} described"),
        });
        store.run_create(&args.to_string()).expect("创建应当成功")
    }

    /// 三条普通的 pending 任务。
    fn three() -> TaskStore {
        let mut store = TaskStore::new();
        for subject in ["a", "b", "c"] {
            add(&mut store, subject);
        }
        store
    }

    /// 按 id 取任务并克隆（断言前先放开借用）。
    fn entry(store: &TaskStore, id: u64) -> Task {
        store.get(id).expect("任务存在").clone()
    }

    #[test]
    fn create_numbers_tasks_in_order_and_answers_in_the_wire_shape() {
        let mut store = TaskStore::new();
        assert_eq!(
            add(&mut store, "Set up project structure"),
            "Task #1 created successfully: Set up project structure"
        );
        assert_eq!(
            add(&mut store, "Write core logic"),
            "Task #2 created successfully: Write core logic"
        );
        assert_eq!(store.tasks().len(), 2);
        assert_eq!(store.tasks()[0].id, 1);
        assert_eq!(store.tasks()[1].id, 2);
        assert_eq!(store.tasks()[0].status, TaskStatus::Pending);
        assert_eq!(
            store.tasks()[0].description,
            "Set up project structure described"
        );
    }

    #[test]
    fn create_keeps_a_real_active_form_and_drops_a_blank_one() {
        let mut store = TaskStore::new();
        store
            .run_create(r#"{"subject":"Run tests","description":"d","activeForm":"Running tests"}"#)
            .unwrap();
        store
            .run_create(r#"{"subject":"Plain","description":"d","activeForm":"  "}"#)
            .unwrap();
        assert_eq!(
            store.tasks()[0].active_form.as_deref(),
            Some("Running tests")
        );
        assert_eq!(store.tasks()[1].active_form, None, "空白的就等于没有");
    }

    #[test]
    fn create_refuses_a_blank_subject_or_broken_json() {
        let mut store = TaskStore::new();
        let err = store
            .run_create(r#"{"subject":"  ","description":"d"}"#)
            .unwrap_err();
        assert!(err.contains("subject"), "得到 {err}");
        let err = store.run_create("not json").unwrap_err();
        assert!(err.contains("invalid tool arguments"), "得到 {err}");
        assert!(store.is_empty(), "什么都没建出来");
    }

    #[test]
    fn ids_keep_counting_after_deletion() {
        // 删光再建，编号接着走——这才是“旧的没了”，而不是被重新编号。
        let mut store = three();
        for id in 1..=3 {
            store
                .run_update(&format!(r#"{{"taskId":"{id}","status":"deleted"}}"#))
                .unwrap();
        }
        assert!(store.is_empty());
        assert_eq!(
            add(&mut store, "fresh"),
            "Task #4 created successfully: fresh"
        );
    }

    #[test]
    fn get_prints_the_details_and_both_link_directions() {
        let mut store = three();
        // 从被挡的一侧接：`#3` 被 `#2` 挡。
        store
            .run_update(r#"{"taskId":"3","addBlockedBy":["2"]}"#)
            .unwrap();
        assert_eq!(
            store.run_get(r#"{"taskId":"3"}"#).unwrap(),
            "Task #3: c\nStatus: pending\nDescription: c described\nBlocked by: #2"
        );
        assert_eq!(
            store.run_get(r#"{"taskId":"2"}"#).unwrap(),
            "Task #2: b\nStatus: pending\nDescription: b described\nBlocks: #3"
        );
    }

    #[test]
    fn an_unknown_or_unparseable_id_reads_as_not_found() {
        let mut store = three();
        assert_eq!(
            store.run_get(r#"{"taskId":"9"}"#).unwrap_err(),
            "Task #9 not found"
        );
        assert_eq!(
            store
                .run_update(r#"{"taskId":"9","status":"completed"}"#)
                .unwrap_err(),
            "Task #9 not found"
        );
        // 非数字同样当不存在，并把模型写的原样回给它。
        assert_eq!(
            store.run_get(r#"{"taskId":"nope"}"#).unwrap_err(),
            "Task #nope not found"
        );
    }

    #[test]
    fn an_id_with_a_hash_prefix_still_lands() {
        // 展示处处写 `#1`，模型照着回显也得认。
        let store = three();
        assert!(store.run_get(r##"{"taskId":"#1"}"##).is_ok());
    }

    #[test]
    fn list_shows_only_the_blockers_still_open() {
        let mut store = three();
        store
            .run_update(r#"{"taskId":"2","addBlockedBy":["1"]}"#)
            .unwrap();
        store
            .run_update(r#"{"taskId":"3","addBlockedBy":["2"]}"#)
            .unwrap();
        assert_eq!(
            store.run_list(),
            "#1 [pending] a\n#2 [pending] b [blocked by #1]\n#3 [pending] c [blocked by #2]"
        );
        // `#1` 完成后 `#2` 的子句随之消失：完成者不再阻挡。
        store
            .run_update(r#"{"taskId":"1","status":"completed"}"#)
            .unwrap();
        assert_eq!(
            store.run_list(),
            "#1 [completed] a\n#2 [pending] b\n#3 [pending] c [blocked by #2]"
        );
    }

    #[test]
    fn an_empty_plan_lists_as_such() {
        assert_eq!(TaskStore::new().run_list(), "No tasks found");
    }

    #[test]
    fn update_names_only_the_fields_that_moved() {
        let mut store = three();
        assert_eq!(
            store
                .run_update(r#"{"taskId":"1","status":"in_progress"}"#)
                .unwrap(),
            "Updated task #1 status"
        );
        // 写成同一个值不算改动。
        assert_eq!(
            store
                .run_update(r#"{"taskId":"1","status":"in_progress","subject":"a"}"#)
                .unwrap(),
            "Updated task #1"
        );
        assert_eq!(
            store
                .run_update(
                    r#"{"taskId":"1","subject":"b","description":"new","activeForm":"Doing b","status":"completed"}"#
                )
                .unwrap(),
            "Updated task #1 subject, description, activeForm, status"
        );
        let task = entry(&store, 1);
        assert_eq!(task.subject, "b");
        assert_eq!(task.description, "new");
        assert_eq!(task.active_form.as_deref(), Some("Doing b"));
        assert_eq!(task.status, TaskStatus::Completed);
    }

    #[test]
    fn update_refuses_a_status_it_does_not_know() {
        let mut store = three();
        let err = store
            .run_update(r#"{"taskId":"1","status":"done"}"#)
            .unwrap_err();
        assert!(err.contains("invalid status"), "得到 {err}");
        assert_eq!(entry(&store, 1).status, TaskStatus::Pending);
    }

    #[test]
    fn both_dependency_fields_wire_the_same_relation() {
        let mut store = three();
        // 从阻塞者一侧：`#1` 挡住 `#2`。
        assert_eq!(
            store
                .run_update(r#"{"taskId":"1","addBlocks":["2"]}"#)
                .unwrap(),
            "Updated task #1 blocks"
        );
        assert_eq!(entry(&store, 2).blocked_by, vec![1]);
        // 重复添加是空操作，重复条目不算改动。
        assert_eq!(
            store
                .run_update(r#"{"taskId":"1","addBlocks":["2"]}"#)
                .unwrap(),
            "Updated task #1"
        );
        assert_eq!(entry(&store, 2).blocked_by, vec![1]);
        // 从被挡的一侧：`#2` 又被 `#3` 挡住。
        assert_eq!(
            store
                .run_update(r#"{"taskId":"2","addBlockedBy":["3"]}"#)
                .unwrap(),
            "Updated task #2 blockedBy"
        );
        assert_eq!(entry(&store, 2).blocked_by, vec![1, 3]);
        assert_eq!(store.blocks_of(3), vec![2]);
    }

    #[test]
    fn a_dependency_must_name_a_real_other_task() {
        let mut store = three();
        assert_eq!(
            store
                .run_update(r#"{"taskId":"1","addBlockedBy":["7"]}"#)
                .unwrap_err(),
            "Task #7 not found"
        );
        let err = store
            .run_update(r#"{"taskId":"1","addBlockedBy":["1"]}"#)
            .unwrap_err();
        assert!(err.contains("itself"), "得到 {err}");
        // 原子性：坏列表让整次调用作废——连同一调用里合法的字段也不动。
        let err = store
            .run_update(r#"{"taskId":"1","subject":"renamed","addBlockedBy":["2","9"]}"#)
            .unwrap_err();
        assert_eq!(err, "Task #9 not found");
        let task = entry(&store, 1);
        assert_eq!(task.subject, "a", "什么都没应用");
        assert!(task.blocked_by.is_empty());
    }

    #[test]
    fn deletion_takes_the_task_and_its_references_away() {
        let mut store = three();
        store
            .run_update(r#"{"taskId":"2","addBlockedBy":["1"]}"#)
            .unwrap();
        assert_eq!(
            store
                .run_update(r#"{"taskId":"1","status":"deleted"}"#)
                .unwrap(),
            "Updated task #1 deleted"
        );
        assert!(store.get(1).is_none());
        assert!(entry(&store, 2).blocked_by.is_empty(), "引用被抹掉");
    }

    #[test]
    fn open_blockers_skip_finished_ones() {
        let mut store = three();
        store
            .run_update(r#"{"taskId":"3","addBlockedBy":["1","2"]}"#)
            .unwrap();
        store
            .run_update(r#"{"taskId":"1","status":"completed"}"#)
            .unwrap();
        let task = entry(&store, 3);
        assert_eq!(store.open_blockers(&task), vec![2]);
    }

    #[test]
    fn a_finished_plan_retires_whole_and_never_renumbers() {
        let mut store = three();
        assert!(!store.retire_if_finished(), "没做完的计划不动它");
        assert_eq!(store.tasks().len(), 3);
        store
            .run_update(r#"{"taskId":"1","status":"completed"}"#)
            .unwrap();
        assert!(!store.retire_if_finished(), "还剩活儿就整份留着");
        store
            .run_update(r#"{"taskId":"2","status":"completed"}"#)
            .unwrap();
        store
            .run_update(r#"{"taskId":"3","status":"completed"}"#)
            .unwrap();
        assert!(store.retire_if_finished(), "做完的整份退休");
        assert!(store.is_empty(), "是真的没了，不只是藏起来");
        assert!(!store.retire_if_finished(), "空清单没什么可退休");
        assert_eq!(
            add(&mut store, "fresh"),
            "Task #4 created successfully: fresh",
            "下一份计划接着编号"
        );
        assert_eq!(store.tasks().len(), 1, "新计划独立成一份");
    }

    #[test]
    fn create_takes_the_dependency_fields_a_model_folds_in() {
        let mut store = three();
        assert_eq!(
            store
                .run_create(
                    r#"{"subject":"Ship it","description":"d","addBlockedBy":["2"],"blocks":["3"]}"#,
                )
                .unwrap(),
            "Task #4 created successfully: Ship it"
        );
        assert_eq!(entry(&store, 4).blocked_by, vec![2]);
        assert_eq!(store.blocks_of(4), vec![3], "反方向也读得回来");
        // 坏依赖让整次调用失败——不会建出半条。
        assert_eq!(
            store
                .run_create(r#"{"subject":"X","description":"d","blockedBy":["9"]}"#)
                .unwrap_err(),
            "Task #9 not found"
        );
        assert!(store.get(5).is_none(), "什么都没建出来");
    }

    #[test]
    fn the_counts_partition_the_list() {
        let mut store = three();
        assert_eq!(
            store.counts(),
            TaskCounts {
                total: 3,
                completed: 0,
                in_progress: 0,
                open: 3
            }
        );
        store
            .run_update(r#"{"taskId":"1","status":"completed"}"#)
            .unwrap();
        store
            .run_update(r#"{"taskId":"2","status":"in_progress"}"#)
            .unwrap();
        // 进行中的只报一次：`open` 是尚未开始的那几条。
        assert_eq!(
            store.counts(),
            TaskCounts {
                total: 3,
                completed: 1,
                in_progress: 1,
                open: 1
            }
        );
    }

    #[test]
    fn finished_means_non_empty_and_all_ticked() {
        let mut store = TaskStore::new();
        assert!(!store.all_completed(), "没有计划不等于做完了");
        add(&mut store, "a");
        add(&mut store, "b");
        assert!(!store.all_completed());
        store
            .run_update(r#"{"taskId":"1","status":"completed"}"#)
            .unwrap();
        assert!(!store.all_completed());
        store
            .run_update(r#"{"taskId":"2","status":"completed"}"#)
            .unwrap();
        assert!(store.all_completed());
        // 删掉最后一条没做完的，也能让一份计划完成。
        add(&mut store, "c");
        assert!(!store.all_completed());
        store
            .run_update(r#"{"taskId":"3","status":"deleted"}"#)
            .unwrap();
        assert!(store.all_completed());
    }

    #[test]
    fn the_spinner_wears_the_first_running_tasks_label() {
        let mut store = TaskStore::new();
        store
            .run_create(r#"{"subject":"Audit current auth code","description":"d"}"#)
            .unwrap();
        store
            .run_create(
                r#"{"subject":"Update login endpoint","description":"d","activeForm":"Updating login endpoint"}"#,
            )
            .unwrap();
        assert_eq!(store.running_form(), None, "还没有在跑的");
        // 两条都在跑时，按 id 顺序的第一条胜出，并用它自己的 activeForm。
        store
            .run_update(r#"{"taskId":"1","status":"in_progress"}"#)
            .unwrap();
        store
            .run_update(r#"{"taskId":"2","status":"in_progress"}"#)
            .unwrap();
        assert_eq!(store.running_form(), Some("Audit current auth code"));
        // 没有 activeForm 的退回标题。
        store
            .run_update(r#"{"taskId":"1","status":"completed"}"#)
            .unwrap();
        assert_eq!(store.running_form(), Some("Updating login endpoint"));
    }

    #[test]
    fn the_wire_name_dispatches_and_pairs_with_its_display_name() {
        let mut store = TaskStore::new();
        assert!(
            store
                .run_tool(TASK_CREATE_TOOL, r#"{"subject":"a","description":"d"}"#)
                .is_ok()
        );
        assert!(store.run_tool(TASK_LIST_TOOL, "").is_ok());
        assert!(store.run_tool(TASK_GET_TOOL, r#"{"taskId":"1"}"#).is_ok());
        assert!(
            store
                .run_tool(TASK_UPDATE_TOOL, r#"{"taskId":"1","status":"completed"}"#)
                .is_ok()
        );
        assert!(store.run_tool("bash", "{}").is_err());

        for name in TASK_TOOL_NAMES {
            assert!(is_task_tool(name));
            let display = task_display_name(name).expect("每个任务工具都有展示名");
            assert_eq!(
                display.to_ascii_lowercase(),
                name,
                "回放时的小写兜底必须能还原线上名"
            );
        }
        assert!(!is_task_tool("bash"));
        assert!(task_display_name("bash").is_none());
    }

    #[test]
    fn from_parts_keeps_the_recorded_water_mark() {
        // 续上的清单里最后几条被删过，记录下的水位必须压过现存的最大 id。
        let mut store = TaskStore::from_parts(
            vec![Task {
                id: 2,
                subject: "kept".into(),
                description: String::new(),
                active_form: None,
                status: TaskStatus::Pending,
                blocked_by: vec![],
            }],
            7,
        );
        assert_eq!(
            add(&mut store, "next"),
            "Task #8 created successfully: next"
        );
        // ……而低于现存 id 的水位会被抬上去。
        let mut store = TaskStore::from_parts(store.tasks().to_vec(), 0);
        assert_eq!(
            add(&mut store, "again"),
            "Task #9 created successfully: again"
        );
    }

    #[test]
    fn every_clone_of_the_registry_shares_one_store() {
        let registry = TaskRegistry::new();
        let clone = registry.clone();
        let (result, snapshot) =
            registry.run_tool(TASK_CREATE_TOOL, r#"{"subject":"a","description":"d"}"#);
        assert!(result.is_ok());
        assert_eq!(snapshot.tasks().len(), 1, "快照是调用之后的");
        assert_eq!(clone.snapshot().tasks().len(), 1);
        clone.replace(TaskStore::new());
        assert!(registry.snapshot().is_empty());
    }
}
