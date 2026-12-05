//! The rule that ends a call waiting on an interactive session
//! (`docs/tools/interactive-shell.md`).
//!
//! Fixed waits are a trap: a model that picks a short one polls in a loop, a
//! long one makes every keystroke into a REPL wait out the clock. A call
//! therefore returns when the program **settles**, judged only from what the
//! session observed — so the rule is testable without a process:
//!
//! 1. the program **exited** — though not while keys the call sent are still
//!    being typed (`pty::keys` writes them a moment apart);
//! 2. it has been quiet for [`PROMPT_QUIET`] and either a thread was **seen
//!    reading the terminal** (Linux `/proc`, `pty::probe`; no prompt or
//!    output needed — a bare `read` counts) or the terminal is **reading a
//!    line with echo off** (a password prompt, visible even where `/proc`
//!    cannot see a root-run sudo);
//! 3. it printed and then went quiet for [`PROMPT_QUIET`] while the screen
//!    **awaits keys** — a prompt, or a full-screen program that finished
//!    drawing. A pure wait needs [`WAIT_PROMPT_QUIET`] instead, because the
//!    model is asserting the program is busy; it also counts output from
//!    *before* the wait (a question asked while the model was deciding), but
//!    still gives the probe [`PROMPT_QUIET`] to speak first;
//! 4. a **full-screen program that never stops drawing** — a clock, a meter —
//!    has run for [`SCREEN_BUSY`] since the call's last key. It takes keys
//!    while it draws, so what is on screen is the answer. A pure wait keeps
//!    waiting (the model asked to watch it), and a display reading whole
//!    lines takes no keys and is not this case;
//! 5. it has been silent for [`LINE_QUIET`] (or [`LAUNCH_QUIET`] after a
//!    launch) and the kernel does **not** see it at work: every command
//!    launches in a terminal (`docs/tools/bash-tools.md`), and a quiet command is
//!    not a waiting one, so `curl`, a link step or `sleep` runs to its exit
//!    or the timeout. A wait never takes this branch: a build pausing between
//!    lines is still working. A submitted password — or an alternate screen
//!    switched to and not yet drawn — gets [`CHECK_QUIET`] instead;
//! 6. a pure wait on a key-by-key reader already at a prompt the model has
//!    seen, once the probe has had [`PROMPT_QUIET`]: a REPL waits for the
//!    model, not the reverse;
//! 7. the timeout passed.

use std::time::Duration;

/// How long a program at a prompt must stay quiet before the call reports it
/// as waiting — long enough not to split output arriving in two writes,
/// short enough for a REPL to answer briskly.
pub const PROMPT_QUIET: Duration = Duration::from_millis(500);

/// The longer quiet a **pure wait** requires from a prompt it saw appear: the
/// model called the command busy, and a line a busy command leaves open
/// (`Reading package lists... `) looks exactly like a prompt. A real question
/// still ends the wait within seconds.
pub const WAIT_PROMPT_QUIET: Duration = Duration::from_secs(3);

/// The quiet a prompt needs in a call of `kind`, `output` saying whether the
/// program printed since the call began: a wait that saw output needs the
/// longer [`WAIT_PROMPT_QUIET`], everything else [`PROMPT_QUIET`].
#[must_use]
pub fn prompt_quiet(kind: WaitKind, output: bool) -> Duration {
    match (kind, output) {
        (WaitKind::Wait, true) => WAIT_PROMPT_QUIET,
        _ => PROMPT_QUIET,
    }
}

/// The silence after which an input call returns even without a prompt: the
/// program may be waiting on a line-terminated question, or on nothing.
pub const LINE_QUIET: Duration = Duration::from_secs(2);

/// [`LINE_QUIET`] for a launch. Every command starts in a terminal
/// (`docs/tools/bash-tools.md`); a batch command quiet for two seconds — a
/// download, a linker, `terraform plan` — is not asking anything. What the
/// kernel cannot see working returns after this; what it can see never does.
pub const LAUNCH_QUIET: Duration = Duration::from_secs(10);

/// How long a launch or input watches a full-screen program that keeps
/// redrawing before returning the screen anyway, counted from the call's last
/// key — the same silent program's allowance ([`LINE_QUIET`]).
pub const SCREEN_BUSY: Duration = Duration::from_secs(2);

/// The silence allowed after a submitted password
/// ([`Observation::answer_pending`]) — or on an alternate screen not yet
/// drawn ([`Observation::undrawn`]) — before the call returns regardless.
/// sudo takes seconds to refuse a password and a network login longer; btop
/// needs seconds for its first frame; a command that runs on silently once
/// let in is just a quiet line.
pub const CHECK_QUIET: Duration = Duration::from_secs(10);

/// What the call did before waiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitKind {
    /// Started the command (`bash` with `tty`).
    Launch,
    /// Typed into it (`bash_session` with `input`).
    Input,
    /// Only waits — a `bash_session` call with no key or input.
    Wait,
}

impl WaitKind {
    /// A pure wait is the model asserting the command is busy, so silence
    /// alone never ends it (`docs/tools/interactive-shell.md`).
    const fn pure(self) -> bool {
        matches!(self, Self::Wait)
    }
}

/// One poll's view of the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observation {
    /// Since the call began waiting.
    pub elapsed: Duration,
    /// Since the last output — or since the call began when none arrived.
    pub quiet: Duration,
    /// Anything printed for this call (for a pure wait: since the model last
    /// looked, `pty::session`)?
    pub output: bool,
    /// Does the screen look like it wants keys?
    pub awaiting_keys: bool,
    /// Did the probe see a thread blocked on the terminal (`pty::probe`)?
    pub reading: bool,
    /// Is the terminal reading a line with echo off — a password prompt — put
    /// up since it was last typed into (`pty::session`)?
    pub secret: bool,
    /// Was a password submitted and not yet answered — no visible text since
    /// the Enter (`pty::session`)? Its silence is the check, up to
    /// [`CHECK_QUIET`].
    pub answer_pending: bool,
    /// Are the call's keys still being written (`pty::keys`)? Until the last
    /// lands, the screen answers only part of them.
    pub typing: bool,
    /// Is a full-screen, key-taking program up — alternate screen, terminal
    /// out of line mode (`pty::session`)?
    pub full_screen: bool,
    /// Switched to the alternate screen and drawn nothing yet
    /// (`pty::screen::Screen::undrawn`)? Its silence is no quiet line for up
    /// to [`CHECK_QUIET`], and its blank screen is neither prompt nor paint.
    pub undrawn: bool,
    /// Since the call's last key — or since the call began when it typed
    /// none, or since the first frame of a screen switched to later.
    pub since_keys: Duration,
    /// Has the program exited?
    pub exited: bool,
    /// Did the probe see **every** thread at work (`pty::probe::Probe::Idle`),
    /// or the screen show recognizable progress? Silence then settles
    /// nothing: the command runs to a question, its exit or the timeout.
    pub busy: bool,
    /// Does the program read its terminal key by key — a REPL, an editor, a
    /// menu (`pty::spawn::LineMode::reads_keys`)?
    pub key_by_key: bool,
}

/// Why the call returned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settle {
    Exited,
    /// Quiet at a prompt — reported as `waiting for input`, or `waiting for a
    /// password` where the terminal reads with echo off.
    Prompt,
    /// Silent for [`LINE_QUIET`] — or a full-screen program still drawing
    /// for [`SCREEN_BUSY`] with nothing seen taking keys.
    Quiet,
    Timeout,
}

/// Has the call settled? `None` keeps waiting. See the module docs for why
/// each rule exists.
#[must_use]
pub fn settle(kind: WaitKind, timeout: Duration, seen: &Observation) -> Option<Settle> {
    if seen.exited {
        return Some(Settle::Exited);
    }
    if seen.typing {
        return (seen.elapsed >= timeout).then_some(Settle::Timeout);
    }
    // A blocked terminal read, or a hidden-line prompt, is a program waiting
    // for a human — no output required, and a pure wait included.
    if (seen.reading || seen.secret) && seen.quiet >= PROMPT_QUIET {
        return Some(Settle::Prompt);
    }
    // Keys are wanted, nothing new is coming, and the program is a key-by-key
    // reader: a pure wait grows stale immediately (the probe still gets its
    // PROMPT_QUIET first).
    if kind.pure()
        && !seen.output
        && seen.awaiting_keys
        && seen.key_by_key
        && seen.elapsed >= PROMPT_QUIET
    {
        return Some(Settle::Prompt);
    }
    // A prompt can predate the call — a question asked while the model was
    // deciding to wait. The PROMPT_QUIET floor is what lets the probe speak.
    if seen.output
        && seen.awaiting_keys
        && seen.quiet >= prompt_quiet(kind, true)
        && seen.elapsed >= PROMPT_QUIET
    {
        return Some(Settle::Prompt);
    }
    // A screen that never stops painting: after SCREEN_BUSY since the last
    // key, what is there is the answer. A pure wait asked for the motion.
    if !kind.pure() && seen.full_screen && seen.output && seen.since_keys >= SCREEN_BUSY {
        return Some(if seen.awaiting_keys {
            Settle::Prompt
        } else {
            Settle::Quiet
        });
    }
    // A silent command is not a waiting one. The allowance stretches while a
    // password is being checked or a fresh screen is not yet drawn, and this
    // branch never applies to a pure wait.
    if !kind.pure() && !seen.busy {
        let base = if kind == WaitKind::Launch {
            LAUNCH_QUIET
        } else {
            LINE_QUIET
        };
        let allowance = if seen.answer_pending || seen.undrawn {
            base.max(CHECK_QUIET)
        } else {
            base
        };
        if seen.quiet >= allowance {
            return Some(Settle::Quiet);
        }
    }
    (seen.elapsed >= timeout).then_some(Settle::Timeout)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    const LIMIT: Duration = Duration::from_secs(10);

    /// A plain observation, with unnamed fields at their quiet defaults.
    fn quiet_for(elapsed: u64, quiet: u64) -> Observation {
        Observation {
            elapsed: ms(elapsed),
            quiet: ms(quiet),
            output: false,
            awaiting_keys: false,
            reading: false,
            secret: false,
            answer_pending: false,
            typing: false,
            full_screen: false,
            undrawn: false,
            since_keys: ms(elapsed),
            exited: false,
            busy: false,
            key_by_key: false,
        }
    }

    fn with(base: Observation, change: impl FnOnce(&mut Observation)) -> Observation {
        let mut changed = base;
        change(&mut changed);
        changed
    }

    const ALL: [WaitKind; 3] = [WaitKind::Launch, WaitKind::Input, WaitKind::Wait];

    #[test]
    fn an_exit_ends_every_kind_of_call() {
        let ended = with(quiet_for(5, 0), |o| o.exited = true);
        for kind in ALL {
            assert_eq!(
                settle(kind, LIMIT, &ended),
                Some(Settle::Exited),
                "{kind:?}"
            );
        }
        assert_eq!(
            settle(
                WaitKind::Wait,
                LIMIT,
                &with(quiet_for(20_000, 0), |o| o.exited = true)
            ),
            Some(Settle::Exited),
            "even past the timeout"
        );
    }

    #[test]
    fn keys_still_being_written_hold_every_rule() {
        let typing = with(quiet_for(3_000, 3_000), |o| {
            o.typing = true;
            o.reading = true;
        });
        for kind in ALL {
            assert_eq!(settle(kind, LIMIT, &typing), None, "{kind:?}");
            assert_eq!(
                settle(kind, ms(2_000), &typing),
                Some(Settle::Timeout),
                "{kind:?}"
            );
        }
        assert_eq!(
            settle(WaitKind::Input, LIMIT, &with(typing, |o| o.exited = true)),
            Some(Settle::Exited)
        );
    }

    #[test]
    fn a_blocked_read_is_a_prompt_without_any_output() {
        let reading = with(quiet_for(600, 600), |o| o.reading = true);
        for kind in ALL {
            assert_eq!(
                settle(kind, LIMIT, &reading),
                Some(Settle::Prompt),
                "{kind:?}"
            );
        }
        assert_eq!(
            settle(
                WaitKind::Launch,
                LIMIT,
                &with(reading, |o| {
                    o.elapsed = ms(300);
                    o.quiet = ms(300);
                })
            ),
            None
        );
    }

    #[test]
    fn a_hidden_line_is_a_password_prompt_in_any_kind_of_call() {
        for kind in ALL {
            let secret = with(quiet_for(600, 600), |o| o.secret = true);
            assert_eq!(
                settle(kind, LIMIT, &secret),
                Some(Settle::Prompt),
                "{kind:?}"
            );
            let early = with(quiet_for(300, 300), |o| o.secret = true);
            assert_eq!(settle(kind, LIMIT, &early), None, "{kind:?}");
        }
    }

    #[test]
    fn a_full_screen_clock_answers_once_it_has_had_its_time() {
        let painting = |keys| {
            with(quiet_for(keys + 400, 50), |o| {
                o.full_screen = true;
                o.output = true;
                o.awaiting_keys = true;
                o.since_keys = ms(keys);
            })
        };
        assert_eq!(settle(WaitKind::Input, LIMIT, &painting(1_500)), None);
        for kind in [WaitKind::Launch, WaitKind::Input] {
            assert_eq!(
                settle(kind, LIMIT, &painting(2_000)),
                Some(Settle::Prompt),
                "{kind:?}"
            );
        }
        let no_keys = with(painting(2_000), |o| o.awaiting_keys = false);
        assert_eq!(
            settle(WaitKind::Input, LIMIT, &no_keys),
            Some(Settle::Quiet)
        );
        assert_eq!(settle(WaitKind::Wait, LIMIT, &painting(5_000)), None);
        let main_screen = with(painting(5_000), |o| o.full_screen = false);
        assert_eq!(settle(WaitKind::Input, LIMIT, &main_screen), None);
    }

    #[test]
    fn a_screen_switched_to_but_not_drawn_on_gets_time_to_appear() {
        for kind in [WaitKind::Launch, WaitKind::Input] {
            let blank = with(quiet_for(5_000, 5_000), |o| {
                o.undrawn = true;
                o.output = true;
            });
            assert_eq!(settle(kind, LIMIT, &blank), None, "{kind:?}");
            let waited = with(blank, |o| {
                let check = CHECK_QUIET.as_millis() as u64;
                o.elapsed = ms(check);
                o.quiet = ms(check);
            });
            assert_eq!(
                settle(kind, LIMIT, &waited),
                Some(Settle::Quiet),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_password_being_checked_is_not_a_silent_command() {
        let checking = |quiet| {
            with(quiet_for(quiet, quiet), |o| {
                o.answer_pending = true;
                o.output = true;
            })
        };
        let long = ms(60_000);
        assert_eq!(settle(WaitKind::Input, long, &checking(5_000)), None);
        assert_eq!(
            settle(
                WaitKind::Input,
                long,
                &checking(CHECK_QUIET.as_millis() as u64)
            ),
            Some(Settle::Quiet)
        );
        assert_eq!(
            settle(WaitKind::Input, ms(4_000), &checking(5_000)),
            Some(Settle::Timeout)
        );
    }

    #[test]
    fn a_question_from_before_the_wait_still_ends_it() {
        let old_question = |elapsed| {
            with(quiet_for(elapsed, 5_000), |o| {
                o.output = true;
                o.awaiting_keys = true;
            })
        };
        assert_eq!(settle(WaitKind::Wait, ms(10_000), &old_question(100)), None);
        assert_eq!(
            settle(WaitKind::Wait, ms(10_000), &old_question(500)),
            Some(Settle::Prompt)
        );
    }

    #[test]
    fn a_prompt_settles_after_the_short_quiet() {
        let at_prompt = |quiet| {
            with(quiet_for(900, quiet), |o| {
                o.output = true;
                o.awaiting_keys = true;
            })
        };
        let short = PROMPT_QUIET.as_millis() as u64;
        for kind in [WaitKind::Launch, WaitKind::Input] {
            assert_eq!(settle(kind, LIMIT, &at_prompt(short)), Some(Settle::Prompt));
        }
        assert_eq!(settle(WaitKind::Wait, LIMIT, &at_prompt(short)), None);

        let long = WAIT_PROMPT_QUIET.as_millis() as u64;
        assert_eq!(
            settle(WaitKind::Wait, LIMIT, &at_prompt(long)),
            Some(Settle::Prompt)
        );
    }

    #[test]
    fn the_wait_quiet_depends_on_kind_and_output() {
        assert_eq!(prompt_quiet(WaitKind::Wait, true), WAIT_PROMPT_QUIET);
        assert_eq!(prompt_quiet(WaitKind::Wait, false), PROMPT_QUIET);
        for kind in [WaitKind::Launch, WaitKind::Input] {
            for output in [true, false] {
                assert_eq!(prompt_quiet(kind, output), PROMPT_QUIET);
            }
        }
    }

    #[test]
    fn a_prompt_still_writing_is_left_alone() {
        let writing = with(quiet_for(300, 100), |o| {
            o.output = true;
            o.awaiting_keys = true;
        });
        assert_eq!(settle(WaitKind::Input, LIMIT, &writing), None);
    }

    #[test]
    fn an_old_prompt_without_new_output_is_not_an_answer() {
        let stale = with(quiet_for(900, 900), |o| o.awaiting_keys = true);
        assert_eq!(settle(WaitKind::Input, LIMIT, &stale), None);
        assert_eq!(settle(WaitKind::Wait, LIMIT, &stale), None);
    }

    #[test]
    fn a_silent_program_hands_control_back_after_its_line_quiet() {
        let spoke = with(quiet_for(2_100, LINE_QUIET.as_millis() as u64), |o| {
            o.output = true
        });
        assert_eq!(settle(WaitKind::Input, LIMIT, &spoke), Some(Settle::Quiet));
        let mute = quiet_for(2_100, 2_100);
        assert_eq!(settle(WaitKind::Input, LIMIT, &mute), Some(Settle::Quiet));
    }

    #[test]
    fn a_launch_waits_longer_for_a_quiet_command() {
        let long = ms(60_000);
        let spoke = |quiet| with(quiet_for(quiet, quiet), |o| o.output = true);
        assert_eq!(
            settle(
                WaitKind::Launch,
                long,
                &spoke(LINE_QUIET.as_millis() as u64)
            ),
            None
        );
        assert_eq!(
            settle(
                WaitKind::Launch,
                long,
                &spoke(LAUNCH_QUIET.as_millis() as u64)
            ),
            Some(Settle::Quiet)
        );
        assert_eq!(
            settle(WaitKind::Launch, long, &quiet_for(10_100, 10_100)),
            Some(Settle::Quiet)
        );
    }

    #[test]
    fn work_the_kernel_can_see_is_never_ended_by_silence() {
        let working = with(quiet_for(120_000, 120_000), |o| {
            o.busy = true;
            o.output = true;
        });
        for kind in [WaitKind::Launch, WaitKind::Input] {
            assert_eq!(settle(kind, ms(600_000), &working), None, "{kind:?}");
            assert_eq!(
                settle(kind, ms(120_000), &working),
                Some(Settle::Timeout),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_wait_on_a_repl_at_a_seen_prompt_returns_after_the_probe() {
        let prompt = |elapsed| {
            with(quiet_for(elapsed, 5_000), |o| {
                o.key_by_key = true;
                o.awaiting_keys = true;
            })
        };
        assert_eq!(settle(WaitKind::Wait, ms(120_000), &prompt(300)), None);
        assert_eq!(
            settle(WaitKind::Wait, ms(120_000), &prompt(600)),
            Some(Settle::Prompt)
        );
        let line_mode = with(prompt(600), |o| o.key_by_key = false);
        assert_eq!(settle(WaitKind::Wait, ms(120_000), &line_mode), None);
    }

    #[test]
    fn a_wait_does_not_end_between_two_lines_of_a_build() {
        let gap = with(quiet_for(5_000, 4_000), |o| o.output = true);
        assert_eq!(settle(WaitKind::Wait, LIMIT, &gap), None);
    }

    #[test]
    fn the_timeout_is_the_last_word() {
        let busy = with(quiet_for(10_000, 10), |o| o.output = true);
        for kind in ALL {
            assert_eq!(
                settle(kind, LIMIT, &busy),
                Some(Settle::Timeout),
                "{kind:?}"
            );
        }
    }
}
