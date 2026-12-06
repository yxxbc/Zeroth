//! Entry point: a slim terminal shell over the [`zeroth`] library.
//!
//! Only four jobs belong here — the detached-exec hook, CLI resolution,
//! opening the inline viewport, and driving the event loop. With `-p` the same
//! session runs headless instead, without any viewport
//! (`docs/cli/headless.md`). The machinery it drives sits in [`tui`], laid out
//! one module per area like `app/` and `ui/` (see
//! `docs/architecture/module-layout.md`); the actual logic lives in the
//! library as pure functions that unit tests can reach.
//!
//! Ordering below is deliberate, for two reasons:
//!
//! **The detached-exec hook must be [`main`]'s first statement.** A process
//! spawned as `{exe} __zeroth-detached-exec {cmd}` is a shell runner's child,
//! not a TUI. It has to `setsid` away from the controlling terminal and
//! `exec` `sh` before touching stdin/stdout or starting any thread (the tokio
//! runtime and cursor query included); otherwise it would start a TUI into the
//! caller's pipes and the tty detach would silently fail
//! (`docs/tools/tty-detach.md`).
//!
//! **stdin invariant:** [`InlineViewport::init`] asks for the cursor position
//! over stdin exactly once, synchronously, before any `EventStream` is created
//! (every other terminal question rides in that same read). Afterwards the
//! loop's `EventStream` is the **only** stdin reader; the reply backend's
//! thread merely *sends* on its channel. A second reader would swallow the
//! cursor-position (DSR) reply, which is what produces the "cursor position
//! could not be read" error.
//!
//! [`InlineViewport::init`]: zeroth::term::InlineViewport::init

use std::io;

use zeroth::cli;
use zeroth::term::InlineViewport;
use zeroth::ui;

mod tui;

use tui::startup::{Startup, resolve_cli};

fn main() -> io::Result<()> {
    // Hook first, per the module doc: a helper re-exec never comes back, so
    // nothing may touch the terminal before this point.
    zeroth::subprocess::run_detached_exec_if_requested();
    // Fix the allocator's parameters early, before tokio or worker threads
    // exist, so large blocks are not stranded in a thread arena.
    let _ = zeroth_heap::tune();
    // Pick the UI language from the environment (`ZEROTH_LANG` wins, then the
    // locale variables). English stays the library default so tests are
    // portable.
    zeroth::i18n::set_lang(zeroth::i18n::detect());
    // --continue/--resume turn into a rollout *path* here, and a quoted
    // [PROMPT] tags along as the first turn, all before the tokio runtime or
    // the terminal starts (docs/cli/cli.md). That way --help/--version and any
    // resolution failure print on normal cooked-mode stdio and exit: no TUI
    // flash, no raw mode to unwind.
    let boot = match resolve_cli() {
        Ok(boot) => boot,
        Err(code) => std::process::exit(code),
    };
    // `-p --jobs`: several sessions in one process (docs/cli/batch.md) — the
    // same headless run per job on a bounded pool. It manages its own threads
    // and runtime, so it never enters the async mains.
    if boot.print.as_ref().is_some_and(|opts| opts.jobs.is_some()) {
        std::process::exit(tui::batch::run(boot));
    }
    // `-p`: the same session without a screen (docs/cli/headless.md) — no
    // viewport, raw mode, cursor query or key reader; the run's status is the
    // process status, and every line was flushed as it was written.
    if boot.print.is_some() {
        std::process::exit(headless_main(boot));
    }
    tui_main(boot)
}

#[tokio::main(flavor = "current_thread")]
async fn headless_main(boot: Startup) -> i32 {
    tui::headless::run(boot).await
}

#[tokio::main(flavor = "current_thread")]
async fn tui_main(boot: Startup) -> io::Result<()> {
    // The viewport (`docs/ui/full-screen.md`): there is one screen mode. The
    // inline viewport is retired — `--inline` or `ZEROTH_TUI=inline` used to
    // reach it, and a run that asks for it now gets the screen-owning one and a
    // line on stderr saying so. Silently painting nothing would be the worst
    // answer; refusing the whole run would be the second worst.
    let requested = boot
        .fullscreen
        .map(|on| {
            if on {
                zeroth::term::Viewport::Full
            } else {
                zeroth::term::Viewport::Inline
            }
        })
        .or_else(zeroth::term::viewport_requested);
    if requested == Some(zeroth::term::Viewport::Inline) {
        eprintln!(
            "note: the inline viewport is retired; this run uses the full screen (drop --inline / ZEROTH_TUI=inline)"
        );
    }
    let full = true;
    let timing = tui::timing::TimingGuard::new("startup.init");
    // No terminal (cron, CI, a pipe), or one that never answered the cursor
    // query: say so and point at print mode instead of ending on the
    // io::Error's Debug form. init has already unwound whatever modes it set.
    let mut term = match if full {
        InlineViewport::init_full()
    } else {
        InlineViewport::init(ui::LIVE_MIN_HEIGHT)
    } {
        Ok(term) => term,
        Err(err) => {
            let argv0 = std::env::args().next();
            eprintln!(
                "{}",
                cli::no_terminal_error(&cli::bin_name(argv0.as_deref()), &err.to_string())
            );
            std::process::exit(1);
        }
    };
    drop(timing);
    let result = tui::event_loop::run(&mut term, boot).await;
    // Restore the terminal unconditionally (raw mode off, cursor below the
    // box) even when the loop failed with an I/O error, then report the first
    // error.
    let restored = term.restore();
    // Exit hint (docs/cli/cli.md): printed after restore so both lines land in
    // normal terminal flow below the box. Only shown when the session recorded
    // a conversation (`run` then returns the active rollout id), and it echoes
    // the bin name the user invoked (`argv[0]`'s basename).
    if let Ok(Some(session_id)) = &result {
        let argv0 = std::env::args().next();
        println!(
            "\n{}",
            cli::resume_hint(&cli::bin_name(argv0.as_deref()), session_id)
        );
    }
    result.map(|_| ()).and(restored)
}
