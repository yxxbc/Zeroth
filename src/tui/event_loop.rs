//! The async event loop: a `select!` over every source that can wake the app.
//!
//! Event sources fan onto one thread — terminal input, the streamed reply,
//! coalesced draw ticks, `@` file-search results, finished Ctrl+V clipboard
//! reads, the `/login` sign-in worker, `/model` list fetches, the startup
//! capability probe, background-shell events, subagent events and the
//! turn-end checkpoint's result.
//! `select!` polls its branches in
//! randomized order, so input and draws can't starve each other — the
//! round-robin fairness codex builds explicitly.
//!
//! Every branch is one call on the [`Session`] that owns both ends of all the
//! channels, then [`Session::after_iteration`] for the loop-bottom bookkeeping.
//! That works — receiver and handler on the same struct — because `select!`
//! scopes its futures: each one it builds borrows a *distinct field*, and all
//! of them are dropped before the winning branch's body runs, so that body is
//! free to take `&mut session`. A handler that needs to drain a second channel
//! reads it the same way (`try_recv` returns an owned value, so no borrow
//! outlives the call).
//!
//! **Invariant 1:** the `EventStream` is the sole stdin reader.
//! `InlineViewport::init` already queried the cursor position over stdin,
//! synchronously, before that stream existed — a second reader would steal the
//! reply. Nothing here (and nothing in `workers`) may read stdin. The keys that
//! read took in on the way (typed while it waited) are replayed before the
//! first `select!`, through the same handler.
//!
//! ```text
//! keyboard / resize ──► EventStream ─┐
//! reply backend ─────► tokio mpsc ───┼─► select! ─► Session::on_* ─► schedule_frame
//! frame scheduler ───► draw-tick ────┤
//! file / image / model workers ──────┤
//! background shells + subagents ─────┘
//!                                    └─ turn active? re-arm a frame in 32ms
//! ```

use std::io;

use tokio_stream::StreamExt;

use zeroth::term::InlineViewport;

use super::Session;
use super::actions::Flow;
use super::startup::Startup;

/// Run the app to completion.
///
/// `startup` is the CLI's `--continue`/`--resume` directive plus the optional
/// `[PROMPT]`, applied before the first frame (`docs/cli/cli.md`). Returns the
/// active session's id when the run recorded a conversation — the exit hint
/// `main` prints after the terminal is restored — else `None`.
pub(crate) async fn run(term: &mut InlineViewport, startup: Startup) -> io::Result<Option<String>> {
    // One timing line when `ZEROTH_TIMING` asks for it: the first frame's two
    // halves are otherwise indistinguishable in the pty startup measurement
    // (`scripts/perf/startup.py`).
    let mut session = {
        let _boot = super::timing::TimingGuard::new("startup.bootstrap");
        Session::bootstrap(term, startup, None)?
    };
    // Keys typed while `InlineViewport::init`'s startup read waited on the
    // terminal: that read took them in, so they go first — through the same
    // handler, and ahead of anything the EventStream reads (`term::query`).
    for event in session.screen.take_typeahead() {
        if session.on_terminal_event(event)? == Flow::Quit {
            return Ok(session.shutdown());
        }
        session.after_iteration();
    }
    // Paint the first frame here rather than waiting for the scheduler's task
    // hop: the first draw is ~1.4 ms sooner in the pty harness, and the
    // composer must be on screen before the loop starts handling keys.
    {
        let _paint = super::timing::TimingGuard::new("startup.first-frame");
        session.on_draw_tick()?;
    }
    // A `--resume` load parses and queues the whole rollout; the first draw
    // flushes it, leaving the allocator holding tens of MB of free large
    // pages. Give them back before the loop idles (`docs/ops/performance.md`).
    let _ = zeroth_heap::trim();
    // The composer is on screen; now the session-start checkpoint snapshot may
    // walk the tree. It still runs before the first turn, just not before the
    // first frame (`docs/ops/performance.md`).
    session.flush_startup_checkpoints()?;
    let mut wakeups = super::wakeups::Trace::from_env();
    loop {
        wakeups.tick();
        // A streamed text chunk only appends to the live buffer. It does not
        // commit history, open a permission, or move a checkpoint, so the
        // loop-bottom mirror/gauge/hook work can wait for the next real
        // event; the draw request it already scheduled is the only work owed.
        let mut chunk_only = false;
        tokio::select! {
            // 1. Terminal input. The events branch always matches (it binds the
            //    Option), so `select!` can never run out of armed branches.
            maybe_read = next_event(&mut session.events) => {
                // Stdin closing (or `read?` bailing below) can leave the loop
                // with an overlay still up — no exit_overlay runs on these
                // paths, so main's term.restore() leaves the alternate screen
                // itself (term::OVERLAY_ACTIVE, the panic hook's net).
                let Some(read) = maybe_read else { break }; // stdin closed
                if session.on_terminal_event(read?)? == Flow::Quit {
                    break;
                }
            }

            // 2. A streamed reply event. App state is always updated; lines are
            //    only committed to scrollback in the conversation view (in an
            //    overlay we hold off and repaint on return).
            Some(event) = session.conversation.reply_rx.recv() => {
                chunk_only = matches!(&event, zeroth::stream::StreamEvent::Chunk(_));
                session.on_reply_event(event);
            }

            // 3. A coalesced draw tick: refresh the injected times, then paint.
            Some(()) = session.draw_rx.recv() => session.on_draw_tick()?,

            // 4. One-shot background worker results (`file_search`, `image_paste`,
            //    `diff`, `usage`).
            Some(event) = session.conversation.worker_rx.recv() => session.on_worker_event(event)?,

            // 5b. The `/login` device flow's worker: the code to show, then
            //     the sign-in's verdict (`docs/providers/copilot.md`).
            Some(event) = session.conversation.device_rx.recv() => session.on_device_event(event),

            // 6. A finished `/model` fetch from one provider's worker thread.
            Some((label, result)) = session.conversation.model_rx.recv() => {
                session.on_model_fetch(label, result);
            }

            // 7. The startup capability probe answered. Guarded so a `/model`
            //    switch that raced it (and already knows its support first-hand)
            //    wins.
            Some((provider, result)) = session.conversation.probe_rx.recv(),
                if session.conversation.models.probe_pending() =>
            {
                session.apply_capability_probe(&provider, result);
            }

            // 8. A background-shell event from the registry's monitors.
            Some(event) = session.conversation.bg_rx.recv() => session.on_bg_event(event),

            // 9. A subagent event — its own stream, its settle, or the lead's
            //    stop or resume of it (docs/agents/agent-tools.md).
            Some(event) = session.conversation.agent_rx.recv() => session.on_agent_message(event),

            // 12. The update check answered: record what it found and, if
            //     newer, announce it once the session is idle (docs/ops/update.md).
            Some(latest) = session.update_rx.recv() => session.on_update_result(&latest),

            // 13. A turn-end checkpoint snapshot finished on its worker
            //     thread: record it, then dispatch the turn-end work that
            //     waited for it (docs/state/checkpoint.md).
            Some(done) = session.conversation.checkpoint_rx.recv() => session.on_checkpoint_done(done),

            // 14. A backtrack's or a `/resume`'s code reset finished on its
            //     worker thread: report it (docs/state/checkpoint.md).
            Some(done) = session.conversation.restore_rx.recv() => session.on_restore_done(done),

            // 15. Wakeup request from `schedule_wakeup` (`/loop`, `/goal`).
            Some(req) = session.conversation.wakeup_rx.recv() => session.on_wakeup_request(req),

            // 16. Scheduled `/loop` timer fired.
            () = sleep_until_optional(session.conversation.loop_deadline) => session.on_loop_due(),

            // 17. Debounced background-output watch wakeup during `/loop` or `/goal`.
            () = sleep_until_optional(session.conversation.watch_deadline) => session.on_watch_due(),

            // 18. System memory-pressure sampling timer & worker completion.
            () = sleep_until_optional(session.conversation.pressure_deadline) => session.on_pressure_due(),
            Some(sample) = session.conversation.pressure_rx.recv() => session.on_pressure_sample(sample),
        }
        if !chunk_only {
            session.after_iteration();
        }
    }
    // A turn-end snapshot still on its worker is the last thing the session
    // owes the next launch; wait briefly rather than lose it at quit.
    session
        .settle_checkpoint_quietly(std::time::Duration::from_secs(5))
        .await;
    Ok(session.shutdown())
}

/// The next terminal event — or never, for a session with no terminal (a
/// headless one never comes through this loop; the arm stays armed either
/// way, so `select!` can never run out of branches).
async fn next_event(
    events: &mut Option<ratatui::crossterm::event::EventStream>,
) -> Option<io::Result<ratatui::crossterm::event::Event>> {
    match events {
        Some(events) => events.next().await,
        None => std::future::pending().await,
    }
}

async fn sleep_until_optional(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(when) => tokio::time::sleep_until(when).await,
        None => std::future::pending().await,
    }
}
