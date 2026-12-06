//! Composer behaviours: inline and placeholder pastes, image attachments,
//! shell (`!`) mode, and search-driven draft edits. Reference material lives
//! in `docs/input/paste.md`, `docs/input/image-paste.md` and
//! `docs/input/shell-command.md`.

use super::*;

/// Text one character longer than the inline-paste cutoff.
const OVER_CUTOFF: usize = zeroth_text::paste::LARGE_PASTE_CHAR_THRESHOLD + 1;

const FIRST_IMAGE: &str = "[Image #1]";

/// A composer with no history, stream or overlays attached.
fn fresh() -> App {
    App::new()
}

/// Feeds a literal string through the key handler, character by character.
fn type_in(app: &mut App, text: &str) {
    for ch in text.chars() {
        app.on_key(key(KeyCode::Char(ch)));
    }
}

/// A run of `ch`, `extra` characters beyond the large-paste threshold.
fn over_cutoff(ch: char, extra: usize) -> String {
    ch.to_string()
        .repeat(zeroth_text::paste::LARGE_PASTE_CHAR_THRESHOLD + extra)
}

fn ctrl_or_alt(ch: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL | KeyModifiers::ALT)
}

// ----- plain typing and rubout -----

#[test]
fn typing_appends_characters_to_input() {
    let mut app = fresh();
    app.on_key(key(KeyCode::Char('h')));
    app.on_key(key(KeyCode::Char('i')));
    assert_eq!(app.editor.input.text(), "hi");
}

#[test]
fn backspace_removes_last_character() {
    let mut app = fresh();
    app.editor.input = TextArea::from_text("hi");
    app.on_key(key(KeyCode::Backspace));
    assert_eq!(app.editor.input.text(), "h");
}

#[test]
fn backspace_on_empty_input_is_harmless() {
    let mut app = fresh();
    app.on_key(key(KeyCode::Backspace));
    assert_eq!(app.editor.input.text(), "");
}

// ----- large pastes become placeholders (docs/input/paste.md) -----

#[test]
fn large_paste_shows_a_placeholder_not_the_raw_text() {
    let mut app = fresh();
    let payload = "x".repeat(OVER_CUTOFF);
    app.on_paste(&payload);
    assert_eq!(app.editor.input.text(), "[Pasted Content 1001 chars]");
    assert_eq!(app.pasted.len(), 1, "the raw text is kept");
    assert_eq!(app.pasted[0].1, payload);
}

#[test]
fn small_paste_inserts_inline() {
    let mut app = fresh();
    app.on_paste("just a little");
    assert_eq!(app.editor.input.text(), "just a little");
    assert!(app.pasted.is_empty());
}

#[test]
fn paste_inserts_at_the_cursor() {
    let mut app = fresh();
    app.editor.input = TextArea::from_text("ab");
    app.editor.input.move_left(); // place the caret between a and b
    app.on_paste("XY");
    assert_eq!(app.editor.input.text(), "aXYb");
}

#[test]
fn paste_normalises_crlf_newlines() {
    let mut app = fresh();
    app.on_paste("a\r\nb");
    assert_eq!(app.editor.input.text(), "a\nb", "a CRLF pair folds into LF");
}

#[test]
fn paste_sanitises_tabs_to_spaces_in_the_composer() {
    // The width table charges a tab one column while ratatui draws it with
    // none, which would put the hardware cursor one cell past the text. The
    // Tab key never reaches the draft, so only a paste can inject one.
    let mut app = fresh();
    app.on_paste("ab\tcd");
    assert_eq!(app.editor.input.text(), "ab cd");
}

#[test]
fn paste_sanitises_other_control_characters_too() {
    let mut app = fresh();
    app.on_paste("a\u{7f}b\u{1b}c");
    assert_eq!(
        app.editor.input.text(),
        "a b c",
        "both DEL and ESC are replaced by a space"
    );
}

#[test]
fn paste_keeps_newlines_while_sanitising() {
    let mut app = fresh();
    app.on_paste("a\t\nb");
    assert_eq!(
        app.editor.input.text(),
        "a \nb",
        "the line break is the sole control character retained"
    );
}

#[test]
fn large_paste_stores_the_raw_text_but_sends_it_verbatim() {
    // A placeholder is never painted with its payload, so the stored text
    // can keep tabs and still round-trip exactly on send.
    let mut app = fresh();
    let payload = format!(
        "x\t{}",
        "y".repeat(zeroth_text::paste::LARGE_PASTE_CHAR_THRESHOLD)
    );
    app.on_paste(&payload);
    assert_eq!(app.pasted[0].1, payload, "the stored copy is unmodified");
    let outcome = app.on_key(key(KeyCode::Enter));
    assert_eq!(outcome, Action::Submit(payload), "sent with the tab inside");
}

#[test]
fn large_paste_expands_to_full_text_on_submit() {
    let mut app = fresh();
    let payload = over_cutoff('y', 5);
    app.on_paste(&payload);
    assert!(
        app.editor.input.text().starts_with("[Pasted Content"),
        "the draft displays only a placeholder"
    );
    let outcome = app.on_key(key(KeyCode::Enter));
    assert_eq!(
        outcome,
        Action::Submit(payload),
        "the payload itself is sent"
    );
    assert!(app.pasted.is_empty(), "the pair is spent by the submit");
}

#[test]
fn two_large_pastes_both_expand_on_submit() {
    let mut app = fresh();
    let first = over_cutoff('a', 1);
    let second = over_cutoff('b', 2);
    app.on_paste(&first);
    app.on_key(key(KeyCode::Char(' ')));
    app.on_paste(&second);
    let outcome = app.on_key(key(KeyCode::Enter));
    assert_eq!(outcome, Action::Submit(format!("{first} {second}")));
}

#[test]
fn backspace_removes_a_whole_placeholder_atomically() {
    let mut app = fresh();
    let payload = over_cutoff('z', 1);
    app.on_paste(&payload);
    assert_eq!(app.editor.input.text(), "[Pasted Content 1001 chars]");
    // One Backspace consumes the placeholder in one go, never a character.
    app.on_key(key(KeyCode::Backspace));
    assert_eq!(app.editor.input.text(), "");
    assert!(app.pasted.is_empty(), "its stored text goes as well");
}

#[test]
fn delete_removes_a_whole_placeholder_atomically() {
    let mut app = fresh();
    app.on_paste(&over_cutoff('z', 1));
    app.on_key(key(KeyCode::Home)); // park the caret before the placeholder
    app.on_key(key(KeyCode::Delete));
    assert_eq!(app.editor.input.text(), "");
    assert!(app.pasted.is_empty());
}

#[test]
fn backspace_before_a_placeholder_deletes_only_the_preceding_char() {
    let mut app = fresh();
    app.on_key(key(KeyCode::Char('x')));
    app.on_paste(&over_cutoff('z', 1)); // "x[Pasted Content 1001 chars]"
    app.on_key(key(KeyCode::Home));
    app.on_key(key(KeyCode::Right)); // caret sits between 'x' and the atom
    app.on_key(key(KeyCode::Backspace)); // removes the 'x' alone
    assert_eq!(app.editor.input.text(), "[Pasted Content 1001 chars]");
    assert_eq!(app.pasted.len(), 1, "the atom and its payload survive");
}

// ----- kill commands treat placeholders as atoms (docs/input/textarea.md) -----

#[test]
fn ctrl_w_swallows_a_placeholder_whole() {
    // The placeholder contains spaces; a plain unix-word rubout from its tail
    // would stop at "chars]" and leave a half atom pointing at a live pair.
    // The kill therefore expands to cover the whole occurrence.
    let mut app = fresh();
    app.on_paste(&over_cutoff('z', 1));
    assert_eq!(app.editor.input.text(), "[Pasted Content 1001 chars]");
    app.on_key(ctrl('w'));
    assert_eq!(app.editor.input.text(), "");
    assert!(app.pasted.is_empty(), "the stored payload is released too");
}

#[test]
fn ctrl_u_swallows_every_placeholder_it_crosses() {
    let mut app = fresh();
    type_in(&mut app, "see ");
    app.on_paste(&over_cutoff('z', 1));
    type_in(&mut app, " ok");
    app.on_key(ctrl('u'));
    assert_eq!(app.editor.input.text(), "");
    assert!(app.pasted.is_empty());
}

#[test]
fn a_kill_over_an_image_placeholder_discards_the_attachment() {
    // Killing an image atom releases its pair, and the now-orphaned temp file
    // is queued for deletion — the same bookkeeping as an atomic Backspace
    // (docs/input/image-paste.md).
    let mut app = fresh();
    app.attach_image(PathBuf::from("/tmp/kill.png"));
    assert_eq!(app.editor.input.text(), FIRST_IMAGE);
    app.on_key(ctrl('u'));
    assert_eq!(app.editor.input.text(), "");
    assert!(app.images.is_empty(), "the pair is released");
    assert_eq!(
        app.take_discarded_images(),
        vec![PathBuf::from("/tmp/kill.png")],
        "the temp file joins the deletion queue"
    );
}

#[test]
fn a_kill_leaves_placeholders_outside_its_span_backed() {
    // Ctrl+W from the tail reaches the second image only; the first keeps
    // both its pair and its temp file.
    let mut app = fresh();
    app.attach_image(PathBuf::from("/tmp/a.png"));
    type_in(&mut app, " and ");
    app.attach_image(PathBuf::from("/tmp/b.png"));
    assert_eq!(app.editor.input.text(), "[Image #1] and [Image #2]");
    app.on_key(ctrl('w'));
    assert_eq!(app.editor.input.text(), "[Image #1] and ");
    assert_eq!(app.images.len(), 1, "only the killed pair was released");
    assert_eq!(
        app.take_discarded_images(),
        vec![PathBuf::from("/tmp/b.png")]
    );
}

#[test]
fn a_kill_over_duplicate_placeholders_drops_the_right_pairs() {
    // A merged queue may hold two copies of the same placeholder text, each
    // with its own pair (docs/input/image-paste.md). Killing the second copy
    // must release the second pair, and a later kill of both must stay
    // correct while pairs are removed highest-ordinal first.
    let mut app = fresh();
    app.editor.input = TextArea::from_text("[Image #1] x [Image #1]");
    app.images = vec![
        (FIRST_IMAGE.to_string(), PathBuf::from("/tmp/first.png")),
        (FIRST_IMAGE.to_string(), PathBuf::from("/tmp/second.png")),
    ];
    app.on_key(ctrl('w')); // the trailing occurrence goes
    assert_eq!(app.editor.input.text(), "[Image #1] x ");
    assert_eq!(
        app.take_discarded_images(),
        vec![PathBuf::from("/tmp/second.png")],
        "it is the SECOND pair that leaves"
    );
    app.on_key(ctrl('u')); // the remainder, first occurrence included
    assert_eq!(app.editor.input.text(), "");
    assert!(app.images.is_empty());
    assert_eq!(
        app.take_discarded_images(),
        vec![PathBuf::from("/tmp/first.png")]
    );
}

// ----- recording turns -----

#[test]
fn record_user_message_with_images_attaches_the_paths() {
    // Submit-time recording copies the turn's attachments onto the user
    // message so the context can resend them (docs/architecture/context.md).
    let mut app = fresh();
    app.record_user_message_with_images("[Image #1] look", vec![PathBuf::from("/tmp/a.png")]);
    let Some(HistoryItem::Message(recorded)) = app.conversation.history.last() else {
        panic!("expected a recorded user message");
    };
    assert_eq!(recorded.role, Role::User);
    assert_eq!(recorded.text, "[Image #1] look");
    assert_eq!(recorded.images, vec![PathBuf::from("/tmp/a.png")]);
}

#[test]
fn record_user_message_records_no_images() {
    let mut app = fresh();
    app.record_user_message("plain");
    let Some(HistoryItem::Message(recorded)) = app.conversation.history.last() else {
        panic!("expected a recorded user message");
    };
    assert!(recorded.images.is_empty());
}

// ----- Ctrl+V image paste (docs/input/image-paste.md) -----

#[test]
fn ctrl_v_requests_an_image_paste() {
    let mut app = fresh();
    assert_eq!(app.on_key(ctrl('v')), Action::PasteImage);
}

#[test]
fn ctrl_alt_v_also_requests_an_image_paste() {
    // The WSL-friendly alias binds both chords to the same action.
    let mut app = fresh();
    assert_eq!(app.on_key(ctrl_or_alt('v')), Action::PasteImage);
}

#[test]
fn cmd_v_requests_an_image_paste_rather_than_typing_a_v() {
    // Cmd+V normally never reaches us (the emulator owns it), but a terminal
    // that forwards SUPER must still produce a paste, not a literal `v` —
    // hence the character arm excludes SUPER.
    let mut app = fresh();
    let super_v = KeyEvent::new(KeyCode::Char('v'), KeyModifiers::SUPER);
    assert_eq!(app.on_key(super_v), Action::PasteImage);
    assert_eq!(app.editor.input.text(), "", "the chord inserts nothing");
}

#[test]
fn cmd_shift_v_also_requests_an_image_paste() {
    // Some terminals map "paste and match style" to Cmd+Shift+V; it means the
    // same thing and must not type a capital `V`.
    let mut app = fresh();
    let chord = KeyEvent::new(
        KeyCode::Char('V'),
        KeyModifiers::SUPER | KeyModifiers::SHIFT,
    );
    assert_eq!(app.on_key(chord), Action::PasteImage);
    assert_eq!(app.editor.input.text(), "", "the chord inserts nothing");
}

#[test]
fn attach_image_inserts_a_placeholder_and_records_the_path() {
    let mut app = fresh();
    app.attach_image(PathBuf::from("/tmp/a.png"));
    assert_eq!(app.editor.input.text(), FIRST_IMAGE);
    assert_eq!(app.images.len(), 1);
    assert_eq!(app.images[0].1, PathBuf::from("/tmp/a.png"));
}

#[test]
fn attach_image_numbers_each_attachment() {
    let mut app = fresh();
    app.attach_image(PathBuf::from("/tmp/a.png"));
    app.attach_image(PathBuf::from("/tmp/b.png"));
    assert_eq!(app.editor.input.text(), "[Image #1][Image #2]");
    assert_eq!(app.images.len(), 2);
}

#[test]
fn attach_image_inserts_at_the_cursor() {
    let mut app = fresh();
    app.editor.input = TextArea::from_text("ab");
    app.editor.input.move_left();
    app.attach_image(PathBuf::from("/tmp/a.png"));
    assert_eq!(app.editor.input.text(), "a[Image #1]b");
}

#[test]
fn submitting_keeps_the_image_placeholder_and_surfaces_the_path() {
    // Unlike a text paste, an image atom stays inside the message text; its
    // path travels on a separate submission channel.
    let mut app = fresh();
    app.attach_image(PathBuf::from("/tmp/a.png"));
    type_in(&mut app, " describe");
    let outcome = app.on_key(key(KeyCode::Enter));
    assert_eq!(outcome, Action::Submit("[Image #1] describe".to_string()));
    assert_eq!(
        app.take_submission_images(),
        vec![(FIRST_IMAGE.to_string(), PathBuf::from("/tmp/a.png"))]
    );
}

#[test]
fn one_backspace_removes_the_whole_image_placeholder_and_drops_the_path() {
    let mut app = fresh();
    app.attach_image(PathBuf::from("/tmp/a.png")); // caret trails the atom
    app.on_key(key(KeyCode::Backspace));
    assert_eq!(app.editor.input.text(), "");
    assert!(app.images.is_empty(), "the path leaves with the atom");
}

#[test]
fn clearing_the_draft_with_ctrl_c_drops_attached_images() {
    // Ctrl+C empties the draft; attachments leave too, so none can surface
    // on a later submit.
    let mut app = fresh();
    app.attach_image(PathBuf::from("/tmp/a.png"));
    app.on_key(ctrl('c'));
    assert!(app.images.is_empty());
    assert!(app.take_submission_images().is_empty());
}

// ----- temp-PNG disposal (docs/input/image-paste.md: the boundary removes
// files belonging to attachments that will never be submitted) -----

#[test]
fn deleting_an_image_placeholder_discards_its_temp_path() {
    let mut app = fresh();
    app.attach_image(PathBuf::from("/tmp/a.png"));
    app.on_key(key(KeyCode::Backspace));
    assert_eq!(
        app.take_discarded_images(),
        vec![PathBuf::from("/tmp/a.png")],
        "the orphan reaches the boundary for removal"
    );
    assert!(app.take_discarded_images().is_empty(), "only once");
}

#[test]
fn ctrl_c_clearing_a_draft_discards_its_image_paths() {
    let mut app = fresh();
    app.attach_image(PathBuf::from("/tmp/a.png"));
    app.on_key(ctrl('c'));
    assert_eq!(
        app.take_discarded_images(),
        vec![PathBuf::from("/tmp/a.png")]
    );
}

#[test]
fn clear_command_discards_the_queued_batches_image_paths() {
    // /clear wipes the queued backlog; batches that will never dispatch must
    // not leave their temp files behind.
    let mut app = fresh();
    app.begin_stream();
    app.attach_image(PathBuf::from("/tmp/q.png"));
    app.on_key(key(KeyCode::Enter)); // queue mid-turn
    type_str(&mut app, "/clear");
    app.on_key(key(KeyCode::Enter)); // run the highlighted /clear
    assert!(app.composer.queued.is_empty());
    assert_eq!(
        app.take_discarded_images(),
        vec![PathBuf::from("/tmp/q.png")]
    );
}

#[test]
fn submitted_and_queued_images_are_never_discarded() {
    // Both the idle submit and a queued batch hand their paths onward; that
    // is not a drop, so nothing may be deleted underneath them.
    let mut app = fresh();
    app.attach_image(PathBuf::from("/tmp/sent.png"));
    app.on_key(key(KeyCode::Enter));
    assert!(app.take_discarded_images().is_empty());
    app.begin_stream();
    app.attach_image(PathBuf::from("/tmp/queued.png"));
    app.on_key(key(KeyCode::Enter));
    assert!(app.drain_next_batch().is_some());
    assert!(app.take_discarded_images().is_empty());
}

#[test]
fn count_input_images_adds_to_the_up_tally() {
    let mut app = fresh();
    app.begin_stream();
    app.count_input_images(2);
    let status = app.status().unwrap();
    assert!(status.tokens > 0, "images count toward the input total");
    assert_eq!(status.arrow, TokenArrow::Up, "uploaded input reads as ↑");
}

#[test]
fn record_error_message_appends_a_red_error_to_history() {
    // The loop parks a Ctrl+V clipboard failure here (so a resize repaints
    // it) before flushing the red notice to scrollback.
    let mut app = fresh();
    app.record_error_message("Failed to paste image: no image on the clipboard");
    match app.conversation.history.last() {
        Some(HistoryItem::Message(item)) => {
            assert_eq!(item.role, Role::Error);
            assert!(item.text.starts_with("Failed to paste image"));
        }
        other => panic!("wanted an error history item, saw {other:?}"),
    }
}

#[test]
fn interrupt_turn_undo_restores_the_submissions_image_attachments() {
    // Undoing a submission brings its Ctrl+V images back: the restored
    // placeholders are backed again so a resubmit sends the files
    // (docs/architecture/context.md).
    let mut app = fresh();
    app.attach_image(PathBuf::from("/tmp/a.png"));
    type_in(&mut app, " look");
    let outcome = app.on_key(key(KeyCode::Enter));
    assert_eq!(outcome, Action::Submit("[Image #1] look".to_string()));
    let paths: Vec<PathBuf> = app
        .take_submission_images()
        .into_iter()
        .map(|(_, path)| path)
        .collect();
    app.record_user_message_with_images("[Image #1] look", paths);
    app.begin_stream();
    assert_eq!(app.interrupt_turn(0), Some(InterruptedTurn::Undone));
    assert_eq!(app.editor.input.text(), "[Image #1] look");
    assert_eq!(
        app.images,
        vec![(FIRST_IMAGE.to_string(), PathBuf::from("/tmp/a.png"))],
        "the atom is paired with its path once more"
    );
}

#[test]
fn interrupt_turn_undo_rekeys_a_batchs_duplicate_placeholders_per_message() {
    // Numbering restarts for every draft, so a merged batch can contain two
    // "[Image #1]" atoms with distinct paths. Each path is stored on its own
    // message, and the undo re-keys per message — neither path is lost or
    // exchanged (the duplicate-placeholder review bug).
    let mut app = fresh();
    app.record_user_message_with_images("[Image #1] first", vec![PathBuf::from("/a.png")]);
    app.record_user_message_with_images("[Image #1] second", vec![PathBuf::from("/b.png")]);
    app.begin_stream();
    assert_eq!(app.interrupt_turn(0), Some(InterruptedTurn::Undone));
    assert_eq!(
        app.editor.input.text(),
        "[Image #1] first\n[Image #1] second"
    );
    assert_eq!(
        app.images,
        vec![
            (FIRST_IMAGE.to_string(), PathBuf::from("/a.png")),
            (FIRST_IMAGE.to_string(), PathBuf::from("/b.png")),
        ],
        "both same-named pairs survive in message order"
    );
    assert!(
        app.take_discarded_images().is_empty(),
        "nothing lands in the discard list"
    );
}

#[test]
fn queueing_a_draft_mid_turn_carries_its_image_attachments() {
    // Enter mid-turn must not lose a Ctrl+V attachment: the pairs ride the
    // batch and dispatch with it (docs/input/image-paste.md).
    let mut app = fresh();
    app.begin_stream();
    app.attach_image(PathBuf::from("/tmp/img1.png"));
    type_in(&mut app, " describe");
    app.on_key(key(KeyCode::Enter));
    assert!(app.images.is_empty(), "the attachment left the draft");
    assert_eq!(
        app.drain_next_batch(),
        Some(QueuedTurn::Messages {
            texts: vec!["[Image #1] describe".to_string()],
            images: vec![(FIRST_IMAGE.to_string(), PathBuf::from("/tmp/img1.png"))],
        })
    );
}

#[test]
fn a_tab_follow_up_batch_carries_its_images_too() {
    let mut app = fresh();
    app.begin_stream();
    app.attach_image(PathBuf::from("/tmp/pic.png"));
    app.on_key(key(KeyCode::Tab));
    assert_eq!(
        app.drain_next_batch(),
        Some(QueuedTurn::Messages {
            texts: vec![FIRST_IMAGE.to_string()],
            images: vec![(FIRST_IMAGE.to_string(), PathBuf::from("/tmp/pic.png"))],
        })
    );
}

#[test]
fn merging_enters_merges_their_images_in_order() {
    let mut app = fresh();
    app.begin_stream();
    app.attach_image(PathBuf::from("/a.png"));
    app.on_key(key(KeyCode::Enter)); // first message of batch one
    app.attach_image(PathBuf::from("/b.png"));
    app.on_key(key(KeyCode::Enter)); // appended to the same batch
    match app.drain_next_batch() {
        Some(QueuedTurn::Messages { texts, images }) => {
            assert_eq!(texts.len(), 2, "both messages share one batch");
            let paths: Vec<PathBuf> = images.into_iter().map(|(_, path)| path).collect();
            assert_eq!(
                paths,
                vec![PathBuf::from("/a.png"), PathBuf::from("/b.png")]
            );
        }
        other => panic!("wanted the merged batch, saw {other:?}"),
    }
}

#[test]
fn alt_up_restores_a_queued_batchs_images_to_the_composer() {
    // Pulling the batch back re-attaches its images, so the placeholders are
    // backed again and an idle resubmit stages them.
    let mut app = fresh();
    app.begin_stream();
    app.attach_image(PathBuf::from("/tmp/pic.png"));
    app.on_key(key(KeyCode::Enter)); // queue it
    app.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT));
    assert_eq!(app.editor.input.text(), FIRST_IMAGE);
    assert_eq!(
        app.images,
        vec![(FIRST_IMAGE.to_string(), PathBuf::from("/tmp/pic.png"))]
    );
    app.finish_stream();
    app.end_turn(1); // turn over, composer idle again
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Submit(FIRST_IMAGE.to_string())
    );
    assert_eq!(
        app.take_submission_images(),
        vec![(FIRST_IMAGE.to_string(), PathBuf::from("/tmp/pic.png"))]
    );
}

// ----- slash-command palette -----

#[test]
fn typing_filters_and_clamps_the_selection() {
    // Put the highlight on a NON-zero row, then narrow the filter past it;
    // the refresh has to drag the selection back in range or Enter would
    // target nothing.
    let mut app = fresh();
    type_str(&mut app, "/c");
    assert_eq!(
        matching_commands(&app.commands(), "c").len(),
        5,
        "/cd, /clear, /copy, /compact, /context"
    );
    app.on_key(key(KeyCode::Down)); // highlight /clear
    app.on_key(key(KeyCode::Down)); // then /copy (index 2)
    assert_eq!(app.command_menu.as_ref().unwrap().selected(), 2);
    type_str(&mut app, "l"); // "/cl" leaves only /clear
    assert_eq!(
        matching_commands(&app.commands(), "cl").len(),
        1,
        "a single command still matches"
    );
    assert_eq!(app.command_menu.as_ref().unwrap().selected(), 0, "clamped");
    assert_eq!(
        app.highlighted_command().map(|c| c.name.into_owned()),
        Some("clear".to_string()),
        "the highlight rests on a row Enter can run"
    );
}

// ----- Ctrl+R history search -----

#[test]
fn typing_builds_the_query_and_previews_the_newest_match() {
    let mut app = searchable_app(&["git status", "cargo build", "git push"]);
    app.on_key(ctrl('r'));
    type_query(&mut app, "git");
    let search = app.overlays.history_search.as_ref().expect("search open");
    assert_eq!(search.query, "git");
    assert_eq!(search.state, SearchState::Match { selected: 0 });
    assert_eq!(
        app.editor.input.text(),
        "git push",
        "the newest hit previews"
    );
}

#[test]
fn a_paste_mid_search_extends_the_query_not_the_preview() {
    // The search owns every key, bracketed paste included: it grows the
    // query (readline's paste-into-isearch) rather than editing the preview,
    // whose text the next rerun or cancel would throw away anyway.
    let mut app = searchable_app(&["git status", "git push"]);
    app.on_key(ctrl('r'));
    app.on_paste("git st");
    let search = app
        .overlays
        .history_search
        .as_ref()
        .expect("search stays open");
    assert_eq!(search.query, "git st");
    assert_eq!(search.state, SearchState::Match { selected: 0 });
    assert_eq!(app.editor.input.text(), "git status", "its match previews");
}

#[test]
fn a_paste_mid_search_never_flips_shell_mode() {
    // begin_history_search suspends shell mode, and a pasted `!` must not
    // re-enter it through on_paste's sync_shell_mode while the search owns
    // the composer.
    let mut app = searchable_app(&["!ls"]);
    app.on_key(ctrl('r'));
    app.on_paste("!ls");
    assert!(!app.shell_mode, "the composer belongs to the search");
    let search = app.overlays.history_search.as_ref().expect("search open");
    assert_eq!(search.query, "!ls");
    assert_eq!(
        app.editor.input.text(),
        "!ls",
        "previewed verbatim, bang included"
    );
}

#[test]
fn a_paste_mid_search_never_opens_the_file_picker() {
    let mut app = searchable_app(&["look at @src/app.rs please"]);
    app.on_key(ctrl('r'));
    app.on_paste("@src");
    assert!(
        app.overlays.file_search.is_none(),
        "the search keeps the band slot"
    );
}

#[test]
fn a_large_paste_mid_search_leaves_no_orphaned_placeholder() {
    let mut app = searchable_app(&["hello"]);
    app.on_key(ctrl('r'));
    app.on_paste(&"z".repeat(OVER_CUTOFF));
    assert!(app.pasted.is_empty(), "no placeholder pair is recorded");
    assert!(
        !app.editor.input.text().starts_with("[Pasted Content"),
        "no atom reaches the preview"
    );
}

#[test]
fn a_paste_mid_search_flattens_control_characters_into_the_query() {
    // The query occupies one footer row, so a pasted newline or tab would
    // corrupt it (and '\t' also upsets the cursor maths, as in the composer).
    let mut app = searchable_app(&["a b"]);
    app.on_key(ctrl('r'));
    app.on_paste("a\tb\nc");
    let search = app.overlays.history_search.as_ref().expect("search open");
    assert_eq!(search.query, "a b c");
}

// ----- shell (`!`) mode -----

#[test]
fn typing_a_bang_into_an_empty_composer_enters_shell_mode() {
    // The leading `!` flips the mode flag and is absorbed rather than
    // inserted; the prompt itself paints it (`! pwd`, never `❯ !pwd`).
    let mut app = fresh();
    type_query(&mut app, "!pwd");
    assert!(app.shell_mode);
    assert_eq!(
        app.editor.input.text(),
        "pwd",
        "the bang is consumed by the mode switch"
    );
}

#[test]
fn a_bang_typed_mid_text_is_just_a_character() {
    let mut app = fresh();
    type_query(&mut app, "hi!");
    assert!(!app.shell_mode);
    assert_eq!(app.editor.input.text(), "hi!");
}

#[test]
fn backspace_on_an_empty_shell_composer_exits_shell_mode() {
    let mut app = fresh();
    type_query(&mut app, "!");
    app.on_key(key(KeyCode::Backspace));
    assert!(
        !app.shell_mode,
        "rubbing out the absorbed bang exits the mode"
    );
    assert_eq!(app.editor.input.text(), "");
}

#[test]
fn an_empty_bang_posts_the_help_notice_and_stays_in_the_mode() {
    let mut app = fresh();
    type_query(&mut app, "!");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Notice(SHELL_EMPTY_NOTICE.to_string())
    );
    assert!(app.shell_mode, "the mode stays open behind the help notice");
    type_query(&mut app, "   ");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Notice(SHELL_EMPTY_NOTICE.to_string())
    );
}

// ----- Esc-Esc backtracking with attachments -----

#[test]
fn enter_restores_the_rewound_messages_image_attachments() {
    // Rewinding to an earlier message brings its Ctrl+V images back with the
    // text (the interrupt-undo dance), so a resubmit sends them. The dropped
    // later user message leaves its attachment unpaired, and that temp file
    // is queued for deletion.
    let mut app = fresh();
    app.record_user_message_with_images("[Image #1] look", vec![PathBuf::from("/a.png")]);
    app.begin_stream();
    app.push_chunk("a reply");
    app.finish_stream();
    app.end_turn(1);
    app.record_user_message_with_images("[Image #1] later", vec![PathBuf::from("/b.png")]);
    app.begin_stream();
    app.push_chunk("b reply");
    app.finish_stream();
    app.end_turn(1);
    app.on_key(key(KeyCode::Esc));
    app.on_key(key(KeyCode::Esc)); // preview the later message
    app.on_key(key(KeyCode::Esc)); // step back to the first
    app.on_key(key(KeyCode::Enter));
    assert_eq!(app.editor.input.text(), "[Image #1] look");
    assert_eq!(
        app.images,
        vec![(FIRST_IMAGE.to_string(), PathBuf::from("/a.png"))],
        "the atom is paired with its path again"
    );
    assert_eq!(
        app.take_discarded_images(),
        vec![PathBuf::from("/b.png")],
        "the later message's temp file is queued for deletion"
    );
}

// ----- /resume picker -----

#[test]
fn typing_filters_the_rows_and_reseats_the_selection() {
    let mut app = picker_app(&[("a", "wrap bug"), ("b", "shell fun"), ("c", "WRAP fix")]);
    app.on_key(key(KeyCode::Down)); // step off the top row first
    type_chars(&mut app, "wrap");
    let picker = app.overlays.resume_picker.as_ref().unwrap();
    assert_eq!(picker.query, "wrap");
    assert_eq!(
        picker.selected, 0,
        "editing the query reseats the highlight"
    );
    // Case-insensitive substring match over the preview text.
    let matches = picker.matches();
    assert_eq!(matches.len(), 2);
    assert_eq!(matches[0].preview, "wrap bug");
    assert_eq!(matches[1].preview, "WRAP fix");
}

#[test]
fn backspace_pops_the_query() {
    let mut app = picker_app(&[("a", "wrap bug")]);
    type_chars(&mut app, "wx");
    app.on_key(key(KeyCode::Backspace));
    let picker = app.overlays.resume_picker.as_ref().unwrap();
    assert_eq!(picker.query, "w");
    assert_eq!(picker.matches().len(), 1, "the wider query matches again");
}

#[test]
fn a_paste_joins_the_picker_search_query_flattened() {
    // Normalisation for a pasted query: whitespace runs collapse to one
    // space, a non-empty query gains a separating space, and whitespace-only
    // input is ignored outright.
    let mut app = picker_app(&[("a", "wrap bug"), ("b", "other")]);
    app.on_key(key(KeyCode::Down));
    app.paste_into_resume_search("wrap\n   bug");
    let picker = app.overlays.resume_picker.as_ref().unwrap();
    assert_eq!(picker.query, "wrap bug");
    assert_eq!(
        picker.selected, 0,
        "editing the query reseats the highlight"
    );
    app.paste_into_resume_search("  \n ");
    assert_eq!(
        app.overlays.resume_picker.as_ref().unwrap().query,
        "wrap bug"
    );
    app.paste_into_resume_search("fix");
    assert_eq!(
        app.overlays.resume_picker.as_ref().unwrap().query,
        "wrap bug fix"
    );
}

// ----- /model picker -----

#[test]
fn typing_reseats_the_selection_to_the_top() {
    let mut app = model_app(&sample_models());
    app.overlays.model_picker.as_mut().unwrap().selected = 2;
    type_chars(&mut app, "anthropic");
    assert_eq!(app.overlays.model_picker.as_ref().unwrap().selected, 0);
}

// ----- provider/key onboarding -----

#[test]
fn typing_filters_providers_case_insensitively() {
    let mut app = provider_app();
    type_chars(&mut app, "OPEN");
    let onboarding = app.overlays.key_onboarding.as_ref().unwrap();
    assert_eq!(onboarding.matches().len(), 1);
    assert_eq!(onboarding.matches()[0].id, "openrouter");
}

#[test]
fn key_step_types_and_backspaces_the_key() {
    let mut app = key_app("openrouter");
    type_chars(&mut app, "sk-abc");
    assert_eq!(
        app.overlays.key_onboarding.as_ref().unwrap().key_input,
        "sk-abc"
    );
    app.on_key(key(KeyCode::Backspace));
    assert_eq!(
        app.overlays.key_onboarding.as_ref().unwrap().key_input,
        "sk-ab"
    );
}

#[test]
fn paste_into_the_key_step_strips_whitespace_and_newlines() {
    let mut app = key_app("openrouter");
    app.paste_into_key_onboarding("sk-abc\n  def\t");
    assert_eq!(
        app.overlays.key_onboarding.as_ref().unwrap().key_input,
        "sk-abcdef"
    );
}

#[test]
fn paste_into_the_provider_step_extends_the_filter() {
    let mut app = provider_app();
    app.paste_into_key_onboarding("open router");
    assert_eq!(
        app.overlays.key_onboarding.as_ref().unwrap().query,
        "open router"
    );
}

// ----- duplicate placeholder names and search draft swaps -----

#[test]
fn deleting_one_duplicate_named_placeholder_keeps_the_other_pair() {
    // An undone batch can contain two "[Image #1]" atoms with different
    // paths because numbering restarts per draft. Backspacing one occurrence
    // must release only its own pair, never every pair sharing the name —
    // that would delete the temp file behind the atom still in the draft
    // (docs/input/image-paste.md).
    let mut app = fresh();
    app.record_user_message_with_images("[Image #1] first", vec![PathBuf::from("/a.png")]);
    app.record_user_message_with_images("[Image #1] second", vec![PathBuf::from("/b.png")]);
    app.begin_stream();
    assert_eq!(app.interrupt_turn(0), Some(InterruptedTurn::Undone));
    // Park the caret just past the SECOND atom and rub it out.
    let text = app.editor.input.text().to_string();
    let second_end = text.rfind("[Image #1]").unwrap() + "[Image #1]".len();
    app.editor.input.set_text_with_cursor(&text, second_end);
    app.on_key(key(KeyCode::Backspace));
    assert_eq!(app.editor.input.text(), "[Image #1] first\n second");
    assert_eq!(
        app.images,
        vec![(FIRST_IMAGE.to_string(), PathBuf::from("/a.png"))],
        "the first occurrence stays paired"
    );
    assert_eq!(
        app.take_discarded_images(),
        vec![PathBuf::from("/b.png")],
        "only the removed occurrence's temp file is discarded"
    );
}

#[test]
fn accepting_a_search_match_discards_the_replaced_drafts_attachments() {
    // Enter on a Ctrl+R hit replaces the pre-search draft; its pairs are now
    // unanchored and must be discarded, or the stale attachment would ride
    // the next submission (paste::distribute_images parks unclaimed pairs on
    // the first text).
    let mut app = fresh();
    submit(&mut app, "old entry");
    app.attach_image(PathBuf::from("/tmp/img.png"));
    app.on_key(ctrl('r'));
    type_query(&mut app, "old");
    app.on_key(key(KeyCode::Enter)); // accept the previewed hit
    assert_eq!(app.editor.input.text(), "old entry");
    assert!(app.images.is_empty(), "no unanchored pairs remain");
    assert_eq!(
        app.take_discarded_images(),
        vec![PathBuf::from("/tmp/img.png")]
    );
}

#[test]
fn cancelling_a_search_discards_an_image_attached_while_it_was_open() {
    // A Ctrl+V decode that finishes while the search owns the composer puts
    // its atom in the preview text. Restoring the snapshot drops that text,
    // so the pair must go as well rather than lingering invisibly.
    let mut app = fresh();
    submit(&mut app, "old entry");
    app.on_key(ctrl('r'));
    app.attach_image(PathBuf::from("/tmp/late.png"));
    app.on_key(key(KeyCode::Esc)); // cancel, restoring the empty snapshot
    assert_eq!(app.editor.input.text(), "");
    assert!(app.images.is_empty());
    assert_eq!(
        app.take_discarded_images(),
        vec![PathBuf::from("/tmp/late.png")]
    );
}

#[test]
fn cancelling_a_search_keeps_the_snapshot_drafts_attachments() {
    let mut app = fresh();
    submit(&mut app, "old entry");
    app.attach_image(PathBuf::from("/tmp/keep.png"));
    app.on_key(ctrl('r'));
    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.editor.input.text(), FIRST_IMAGE);
    assert_eq!(
        app.images,
        vec![(FIRST_IMAGE.to_string(), PathBuf::from("/tmp/keep.png"))],
        "the restored draft keeps its own pair backed"
    );
    assert!(app.take_discarded_images().is_empty());
}
