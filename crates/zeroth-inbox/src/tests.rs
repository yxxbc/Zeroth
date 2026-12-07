//! The inbox state machine, one test per property in
//! `docs/integrations/github-inbox.md` §6.

use super::*;

fn task() -> Task {
    Task::received(
        TaskKey::new("yxxbc/Zeroth", 7),
        "someone",
        "Add a thing",
        "Please add the thing.",
        "2026-12-07T00:00:00Z",
    )
}

#[test]
fn a_task_starts_received_and_unnamed_by_anyone() {
    let task = task();
    assert_eq!(task.state, TaskState::Received);
    assert!(task.confirmed.is_none(), "nothing is approved yet");
    assert_eq!(task.key.label(), "yxxbc/Zeroth#7");
    assert!(!task.state.settled());
}

#[test]
fn the_hash_is_over_the_bytes_and_one_character_changes_it() {
    let base = content_hash("Title", "Body");
    assert_ne!(base, content_hash("Title", "Body."));
    assert_ne!(base, content_hash("Title.", "Body"));
    // Whitespace is content: the spec says byte-for-byte.
    assert_ne!(base, content_hash("Title", "Body "));
    assert_ne!(base, content_hash("Title ", "Body"));
    // …which is what makes "edit one character, the approval dies" hold.
    assert_eq!(base, content_hash("Title", "Body"), "hash is deterministic");
}

#[test]
fn confirming_freezes_exactly_what_was_read() {
    let mut task = task();
    let snapshot = task
        .confirm()
        .expect("a received task is confirmable")
        .clone();
    assert_eq!(snapshot.title, "Add a thing");
    assert_eq!(snapshot.body, "Please add the thing.");
    assert_eq!(task.state, TaskState::Confirmed);
}

#[test]
fn a_changed_issue_revokes_an_approval_that_has_not_started() {
    let mut task = task();
    task.confirm();
    let outcome = task.outcome("Add a thing", "Please add the thing!", "t1");
    assert!(
        matches!(outcome, PollOutcome::Rebutted { .. }),
        "{outcome:?}"
    );
    task.apply(&outcome);
    assert_eq!(task.state, TaskState::Received, "the approval is void");
    assert!(task.confirmed.is_none(), "and the frozen text is gone");
}

#[test]
fn a_running_turn_keeps_the_snapshot_it_started_with() {
    let mut task = task();
    task.confirm();
    let started = task.start().expect("confirmed tasks start").clone();
    let outcome = task.outcome("Rewrite the title", "Different body", "t2");
    assert_eq!(outcome, PollOutcome::RunningUntouched);
    task.apply(&outcome);
    assert_eq!(task.state, TaskState::Running, "the run is untouched");
    assert_eq!(
        task.confirmed.as_ref(),
        Some(&started),
        "the turn keeps reading what it started with"
    );
    assert_eq!(task.title, "Add a thing", "the stored row is untouched too");
}

#[test]
fn only_an_unstarted_task_can_be_confirmed_or_started() {
    let mut task = task();
    task.confirm();
    task.start();
    assert!(
        task.confirm().is_none(),
        "a running task is not confirmable"
    );
    assert!(task.start().is_none(), "nor can it start twice");
    task.finish();
    assert_eq!(task.state, TaskState::Done);
    assert!(task.start().is_none(), "a finished task is not restartable");
    assert!(task.confirm().is_none(), "nor confirmable");
}

#[test]
fn a_failure_makes_the_task_confirmable_again() {
    let mut task = task();
    task.confirm();
    task.start();
    task.fail("the model stream died");
    assert_eq!(task.state, TaskState::Failed);
    assert_eq!(task.last_error.as_deref(), Some("the model stream died"));
    assert!(task.state.confirmable());
    task.confirm().expect("a failed task may be approved again");
    task.start().expect("…and started again");
    assert_eq!(task.attempts, 2);
}

#[test]
fn applying_the_same_poll_twice_changes_nothing_the_second_time() {
    let mut task = task();
    task.confirm();
    let outcome = task.outcome("Changed", "Changed body", "t3");
    task.apply(&outcome);
    let after_first = task.clone();
    task.apply(&outcome);
    assert_eq!(task, after_first, "a replay of one poll is a no-op");
}

#[test]
fn comments_do_not_re_ask_because_the_hash_is_what_counts() {
    // A poll that only sees a new `updated_at` still reports the same title and
    // body; the outcome must be Unchanged, not a fresh confirmation.
    let task = task();
    let outcome = task.outcome("Add a thing", "Please add the thing.", "t4");
    assert_eq!(outcome, PollOutcome::Unchanged);
}
