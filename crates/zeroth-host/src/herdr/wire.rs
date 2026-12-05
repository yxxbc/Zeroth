//! 线上的形状：一条请求的 JSON、一条回复的判定。
//!
//! herdr 的协议是“一行请求、一行回复”。请求是 `{"id", "method", "params"}`，`id`
//! 就是序号；回复要么带 `result`，要么带 `error`。本模块只负责把报告与释放翻成
//! 那行 JSON，以及把回复翻成一个结果——不碰 socket（那是 [`super::worker`]）。

use serde::{Deserialize, Serialize};

use super::{AGENT, Pane, Report, SOURCE};

/// 线上的一条请求。
#[derive(Serialize)]
struct Request<'a, P> {
    id: String,
    method: &'a str,
    params: P,
}

/// `pane.report_agent` 的参数：只带这个 agent 知道的键，其余一概不出现（herdr 读
/// 缺席的键和读 `null` 一样，而缺席的键正是更老的 herdr 从未听说过的）。不带
/// `agent_session_id`：那个只有 herdr 自己的集成才留。
#[derive(Serialize)]
struct ReportParams<'a> {
    pane_id: &'a str,
    source: &'a str,
    agent: &'a str,
    state: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
    seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    resume_argv: Option<&'a [String]>,
}

/// `pane.release_agent` 的参数。
#[derive(Serialize)]
struct ReleaseParams<'a> {
    pane_id: &'a str,
    source: &'a str,
    agent: &'a str,
    seq: u64,
}

/// 一条请求，压成 herdr 读到换行为止的那一行紧凑 JSON。`id` 用序号——它本来
/// 就不会重复。
fn line_of<P: Serialize>(method: &str, seq: u64, params: P) -> String {
    serde_json::to_string(&Request {
        id: format!("{SOURCE}:{seq}"),
        method,
        params,
    })
    .unwrap_or_default()
}

/// `report` 对应的 `pane.report_agent` 请求：这个 agent 占着窗格、处在那个状态，
/// 有阻塞消息和恢复命令就一起带上。
///
/// 一条请求带完整幅面——herdr 先落状态再看恢复命令，所以连第一份报告都能带上一条
/// ——而 `seq` 必须高于 herdr 已经从这个窗格、这个 `source` 收到的每一份
/// （[`super::next_seq`]）。
#[must_use]
pub fn report_request(pane: &Pane, report: &Report, seq: u64) -> String {
    line_of(
        "pane.report_agent",
        seq,
        ReportParams {
            pane_id: &pane.id,
            source: SOURCE,
            agent: AGENT,
            state: report.status.state.as_str(),
            message: report.status.message.as_deref(),
            seq,
            resume_argv: report.resume.as_deref(),
        },
    )
}

/// `pane.release_agent` 请求：把窗格交回 herdr，它忘掉这个 agent 和它的恢复命令，
/// 重新去读屏幕。只在会话结束时发一次——`/clear` 与 `/resume` 都不发，那两处是
/// 下一份报告直接点名新会话。
#[must_use]
pub fn release_request(pane: &Pane, seq: u64) -> String {
    line_of(
        "pane.release_agent",
        seq,
        ReleaseParams {
            pane_id: &pane.id,
            source: SOURCE,
            agent: AGENT,
            seq,
        },
    )
}

/// herdr 的回复：一个 `result`，或者一个带 code 与 message 的 `error`。
#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    result: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    error: Option<ReplyError>,
}

#[derive(Deserialize)]
struct ReplyError {
    code: String,
    message: String,
}

/// herdr 那一行回复说了什么：`result` 就是 `Ok`，`error` 给出拒绝的
/// `{code}: {message}`，**没有回复**则是一次失败——herdr 读不懂的请求它会一声不吭
/// 挂断。
///
/// `Ok` 并不证明报告被采纳了（序号过旧的请求同样回 `ok`），但被拒绝就是没采纳的
/// 铁证。
///
/// # Errors
/// 那条拒绝，或者回复读不出来的原因。
pub fn reply_outcome(reply: &[u8]) -> Result<(), String> {
    let reply: Reply = serde_json::from_slice(reply)
        .map_err(|error| format!("unreadable reply from herdr: {error}"))?;
    match (reply.error, reply.result) {
        (Some(error), _) => Err(format!("{}: {}", error.code, error.message)),
        (None, Some(_)) => Ok(()),
        (None, None) => Err("herdr replied with neither a result nor an error".to_string()),
    }
}
