//! Secrets at the tool boundary: expand a call's placeholders for the
//! executor, redact what it streams and returns, and leave every other
//! reader with what the user approved (`docs/state/secrets.md`).
//!
//! The permission-specific request redaction stays in the kernel, which owns
//! the prompt's shape.

use std::borrow::Cow;

use zeroth_model::secrets::{SecretRegistry, StreamRedactor, expands_placeholders};

use crate::{BASH_SEND_TOOL, BASH_SESSION_TOOL_NAME, ToolCallRequest, ToolOutcome, ToolProgress};

/// `call` with its placeholders expanded — `None` when the tool does not
/// act ([`zeroth_model::secrets::expands_placeholders`]) or nothing changed, so the
/// executor runs the model's own call.
///
/// # Errors
/// The refusal ([`zeroth_model::secrets::check_arguments`]) when a tool that acts
/// names a secret that is not stored — typed input included, though it is
/// expanded later: nothing of the call may run.
pub fn expand_call(
    secrets: &SecretRegistry,
    call: &ToolCallRequest,
) -> Result<Option<ToolCallRequest>, String> {
    // Keys typed into a session are the one input read for notation —
    // `<Enter>`, `\n`, `&lt;` — so its placeholders are expanded where it is
    // typed, inside the text that notation leaves (`zeroth_tools_bash`):
    // expanded here, a value holding `\n` or `<Up>` would be read as keys.
    if !expands_placeholders(&call.name) {
        return Ok(None);
    }
    if call.name == BASH_SEND_TOOL || call.name == BASH_SESSION_TOOL_NAME {
        secrets.check_arguments(&call.arguments)?;
        return Ok(None);
    }
    let Some(arguments) = secrets.expand_arguments(&call.arguments)? else {
        return Ok(None);
    };
    Ok(Some(ToolCallRequest {
        id: call.id.clone(),
        name: call.name.clone(),
        arguments,
    }))
}

/// `outcome` with every value in its texts redacted: the displayed `output`
/// (as a cut tail when the tool truncated it — a cut can leave a value's
/// first half behind) and the model-facing `context`.
#[must_use]
pub fn redact_outcome(secrets: &SecretRegistry, mut outcome: ToolOutcome) -> ToolOutcome {
    secrets.with(|store| {
        let output = if outcome.truncated {
            store.redact_cut_tail(&outcome.output)
        } else {
            store.redact(&outcome.output)
        };
        if let Cow::Owned(output) = output {
            outcome.output = output;
        }
        let context = outcome
            .context
            .as_deref()
            .and_then(|context| match store.redact(context) {
                Cow::Borrowed(_) => None,
                Cow::Owned(context) => Some(context),
            });
        if context.is_some() {
            outcome.context = context;
        }
    });
    outcome
}

/// Run one tool call with the session's secrets: a call naming a secret
/// that is not stored is refused unrun ([`expand_call`]); otherwise `run`
/// receives the expanded call and a progress sink that redacts what it is
/// handed — `settled` text through a [`zeroth_model::secrets::StreamRedactor`], so
/// a value split across two reports is still caught, the `live` rows with
/// the held tail in front of them, a refined title whole — and the outcome
/// is redacted on the way back. With no secrets it is `run` itself.
pub fn run_with_secrets(
    secrets: Option<&SecretRegistry>,
    call: &ToolCallRequest,
    on_output: &mut dyn FnMut(ToolProgress<'_>),
    run: impl FnOnce(&ToolCallRequest, &mut dyn FnMut(ToolProgress<'_>)) -> ToolOutcome,
) -> ToolOutcome {
    let Some(secrets) = secrets.filter(|secrets| !secrets.is_empty()) else {
        return run(call, on_output);
    };
    // A placeholder naming nothing stored refuses the call before anything
    // runs; the refusal names the stored ones, so one step corrects a slip.
    let expanded = match expand_call(secrets, call) {
        Ok(expanded) => expanded,
        Err(refusal) => return ToolOutcome::error(refusal),
    };
    let call = expanded.as_ref().unwrap_or(call);
    let mut stream = StreamRedactor::default();
    let mut redacting = |progress: ToolProgress<'_>| match progress {
        ToolProgress::Screen { settled, live } => {
            // The held tail is text already reported as settled but not yet
            // decided: it shows ahead of the live rows, masked when it is a
            // long enough piece of a value, until the next report decides it.
            let (settled, live) = secrets.with(|store| {
                let settled = stream.push(store, settled);
                let live = store
                    .redact_cut_tail(&format!("{}{live}", stream.held()))
                    .into_owned();
                (settled, live)
            });
            on_output(ToolProgress::Screen {
                settled: &settled,
                live: &live,
            });
        }
        ToolProgress::Title(title) => on_output(ToolProgress::Title(&secrets.redact(title))),
    };
    let outcome = run(call, &mut redacting);
    redact_outcome(secrets, outcome)
}
