//! The wire names a tool call travels under, and the display names the
//! cells and hook matchers show for them.
//!
//! Pure `&str` constants shared by the hook matcher, the cells and the
//! model-facing schemas (which re-export them).

/// The wire name of the tool that types into a running command
/// (`docs/tools/bash-tools.md`). `bash`'s companions are one lowercase word each —
/// the task tools' convention — so each display name lowercases to its wire
/// name.
pub const BASH_SEND_TOOL: &str = "bashsend";

/// The wire name of the tool that waits on a running command.
pub const BASH_WAIT_TOOL: &str = "bashwait";

/// The wire name of the tool that stops a running command.
pub const BASH_KILL_TOOL: &str = "bashkill";

/// The wire name of the tool that lists the running commands.
pub const BASH_LIST_TOOL: &str = "bashlist";

/// The wire name of the **legacy** interactive-session tool — four actions
/// in one call shape (`docs/tools/interactive-shell.md`). No longer offered, since
/// `bashsend`, `bashwait` and `bashkill` do one each (`docs/tools/bash-tools.md`),
/// but still executed: a resumed conversation may hold calls to it, and a
/// model may remember it.
pub const BASH_SESSION_TOOL_NAME: &str = "bash_session";

/// The display name a legacy `bash_session` cell's header shows. Not the
/// lowercase-fallback spelling of the wire name (`bash_session` has an
/// underscore), so the context replay maps it explicitly.
pub const BASH_SESSION_TOOL_DISPLAY: &str = "BashSession";

/// The wire name of the tool that messages an agent — a running one's next
/// step, or a finished one's resumed conversation (`docs/agents/agent-tools.md`).
/// `agent`'s companions are one lowercase word each, the bash companions'
/// convention, so each display name lowercases to its wire name.
pub const AGENT_SEND_TOOL: &str = "agentsend";

/// The wire name of the tool that reads an agent's progress.
pub const AGENT_OUTPUT_TOOL: &str = "agentoutput";

/// The wire name of the tool that stops an agent.
pub const AGENT_KILL_TOOL: &str = "agentkill";

/// The wire name of the tool that lists the session's agents.
pub const AGENT_LIST_TOOL: &str = "agentlist";

/// The display names the agent companions' cells show.
pub const AGENT_SEND_DISPLAY: &str = "AgentSend";

/// See [`AGENT_SEND_DISPLAY`].
pub const AGENT_OUTPUT_DISPLAY: &str = "AgentOutput";

/// See [`AGENT_SEND_DISPLAY`].
pub const AGENT_KILL_DISPLAY: &str = "AgentKill";

/// See [`AGENT_SEND_DISPLAY`].
pub const AGENT_LIST_DISPLAY: &str = "AgentList";

/// See [`BASH_SEND_DISPLAY`].
pub const BASH_WAIT_DISPLAY: &str = "BashWait";

/// See [`BASH_SEND_DISPLAY`].
pub const BASH_KILL_DISPLAY: &str = "BashKill";

/// See [`BASH_SEND_DISPLAY`].
pub const BASH_LIST_DISPLAY: &str = "BashList";

/// The display names the companions' cells show.
pub const BASH_SEND_DISPLAY: &str = "BashSend";

/// The wire name of the skill-loading tool, lowercase like every other tool
/// name here — which is also what the context replay's lowercasing fallback
/// reproduces from the display name, so a replayed call matches the offered
/// spec.
pub const SKILL_TOOL_NAME: &str = "skill";

/// The display name the cell header wears: `● Skill(dataviz)`.
pub const SKILL_TOOL_DISPLAY: &str = "Skill";

/// The wire name of the tool the model calls to remember a fact. Lowercase like
/// every other tool name (`read`, `write`, `bash`), and deliberately distinct
/// from the `/remember` command: the user's command writes either scope and is
/// the only writer of the user file; the tool writes the **project** file only
/// (`docs/state/agent-memory.md` *What the model may write*).
pub const REMEMBER_TOOL_NAME: &str = "remember";

/// The tool's display name for a tool cell (`Remember`), the `read`→`Read`
/// convention.
pub const REMEMBER_TOOL_DISPLAY: &str = "Remember";

/// The default subagent type when the model omits `subagent_type`.
pub const GENERAL_PURPOSE: &str = "general-purpose";

/// The wire name of the web search tool (`docs/tools/web-search.md`). Offered
/// only when a `zeroth_web::web::Rules` set is attached — without one there is no
/// source to ask.
pub const WEB_SEARCH_TOOL: &str = "web_search";

/// The display names the web tools' cells show.
pub const WEB_SEARCH_DISPLAY: &str = "WebSearch";

/// The wire name of the page-reading tool.
pub const WEB_FETCH_TOOL: &str = "web_fetch";

/// See [`WEB_SEARCH_DISPLAY`].
pub const WEB_FETCH_DISPLAY: &str = "WebFetch";

/// Wire name for the on-demand tool loader.
pub const TOOL_SEARCH_TOOL: &str = "tool_search";

/// Display name for [`TOOL_SEARCH_TOOL`].
pub const TOOL_SEARCH_DISPLAY: &str = "ToolSearch";
