//! 任务工具的“执行端”薄层（见 `docs/tools/task-tools.md`）。
//!
//! 这里只做一件事：把一次 `taskcreate` / `taskget` / `tasklist` /
//! `taskupdate` 调用交给共享的 [`TaskRegistry`]，再把返回值拆成
//! [`ToolOutcome`] 的两部分——`output` 给模型看的文本，`tasks` 是调用
//! 之后的状态快照（`run_agent` 用它发出 `StreamEvent::TaskCall`，让界面上
//! 的清单跟着更新）。
//!
//! 与 `crate::wire::ask` 相比少了等待：任务操作是瞬时的，没有可阻塞的地方。
//! 参数解析、编号分配和全部结果文案都在纯逻辑的 `zeroth_state::tasks` 里，
//! 本模块只是加锁适配器。

use zeroth_state::tasks::TaskRegistry;
use zeroth_tools::{ToolCallRequest, ToolOutcome};

/// 执行一次任务工具调用。
///
/// 不会 panic，除注册表锁之外也不会阻塞。参数或编号出错时返回可恢复的红色
/// 结果，错误文案由模型读取；此时快照照样随结果返回——状态虽未变化，但仍是
/// 当下的真实状态。
#[must_use]
pub fn run_task_tool(registry: &TaskRegistry, call: &ToolCallRequest) -> ToolOutcome {
    let (result, snapshot) = registry.run_tool(&call.name, &call.arguments);
    let outcome = match result {
        Ok(output) => ToolOutcome::ok(output),
        Err(output) => ToolOutcome::error(output),
    };
    outcome.with_tasks(snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeroth_state::tasks::{TASK_CREATE_TOOL, TASK_UPDATE_TOOL};

    /// 构造一条最小可用的工具调用。
    fn request(name: &str, arguments: &str) -> ToolCallRequest {
        ToolCallRequest {
            id: "c".to_string(),
            name: name.to_string(),
            arguments: arguments.to_string(),
        }
    }

    #[test]
    fn create_succeeds_and_carries_the_updated_snapshot() {
        let registry = TaskRegistry::new();
        let outcome = run_task_tool(
            &registry,
            &request(TASK_CREATE_TOOL, r#"{"subject":"a","description":"d"}"#),
        );

        assert!(outcome.ok);
        assert_eq!(outcome.output, "Task #1 created successfully: a");

        let snapshot = outcome.tasks.expect("success must carry a snapshot");
        assert_eq!(snapshot.tasks().len(), 1);

        // 任务工具的展示文本与结果文本是同一份。
        assert!(outcome.context.is_none());
        assert!(outcome.background.is_none());
    }

    #[test]
    fn unknown_id_fails_but_still_carries_the_snapshot() {
        let registry = TaskRegistry::new();
        let outcome = run_task_tool(
            &registry,
            &request(TASK_UPDATE_TOOL, r#"{"taskId":"9","status":"completed"}"#),
        );

        assert!(!outcome.ok);
        assert_eq!(outcome.output, "Task #9 not found");

        let snapshot = outcome.tasks.expect("errors carry a snapshot too");
        assert!(snapshot.is_empty());
    }
}
