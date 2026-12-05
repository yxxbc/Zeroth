//! The inline `/login` onboarding — the method root, the API-key provider list
//! and its masked key field, and the local server page with its address and
//! token fields. See `docs/providers/llm.md` and `docs/providers/local-models.md`.

use zeroth_app::app::{LocalChoice, ProviderChoice, ServerPage};

use super::model_view::{
    compact_page, first_page_that_fits, list_counter_line, list_window, marked_row_head,
    model_linked_rows, model_placeholder_row, model_rule, model_wrapped_rows, placeholder_window,
    row_head_cols,
};
use super::theme::*;
use super::wrap::{cols, ellipsize, truncate_cols};
use super::*;

/// The `/login` `>` line: the cyan prompt then `text` (the current step's
/// filter, or the masked key). Shared shape with the `/model` search line.
fn login_prompt_line(text: Line<'static>) -> Line<'static> {
    let Line { mut spans, .. } = text;
    let mut out = vec![
        Span::raw(MODEL_INDENT),
        Span::styled(MODEL_PROMPT, Style::new().fg(model_selected_color())),
    ];
    out.append(&mut spans);
    Line::from(out)
}

/// A `/login` page title — `Sign in to GitHub Copilot`, `Enter your Agent
/// Zero API key` — in the pages' title dress
/// ([`page_title_line`](super::header::page_title_line)), so the flow's
/// headings read as one with every other page's.
fn login_title(text: &str, width: u16) -> Line<'static> {
    super::header::page_title_line(text, width)
}

/// One list row shared by every `/login` list, the root and the sign-in
/// method choice included: `{indent}{marker}{name} · {✔ configured | ◯
/// unconfigured}` ([`marked_row_head`]), the `→` at the frame's inset like
/// every picker's.
///
/// The selected row's marker and name light up cyan (the palette accent), and
/// a row that names something *reachable* — a provider, a local server —
/// closes with its **status**: `✔ configured` when a key or token already
/// resolves, `◯ unconfigured` when none does. `status` is `None` for the
/// method root's rows, which are the question rather than an answer and so
/// have nothing to report.
///
/// Only the **`✔` is coloured** — the green the `/model` picker's ✓ wears —
/// because the mark is what the eye hunts for down a column of names. Its
/// word, the `◯`, and the separator ahead of them stay dim: a status is a
/// fact about a row rather than an alert, and colouring the whole tail made a
/// list of facts read as a column of them.
///
/// Spelling the negative out is the point. The row used to carry a green ✓
/// when configured and *nothing at all* when not, so "no key yet" had to be
/// read off the absence of a mark — the one question a sign-in list is opened
/// to answer, answered by a blank.
///
/// The row still says only this much. It used to trail a dim tag as well (the
/// provider's env var), which made the lists read as different shapes and
/// pushed the names apart; the env var is named by the step's own hint and by
/// the save toast.
///
/// The description **still steers the type-to-search**
/// ([`KeyOnboarding::local_matches`]) — it left the display, not the data — so
/// typing `studio` or `ollama` finds its row whether or not the words are on
/// screen. Mirrors `model_row`.
///
/// [`KeyOnboarding::local_matches`]: zeroth_app::app::KeyOnboarding::local_matches
fn login_row(name: &str, status: Option<bool>, selected: bool, width: u16) -> Line<'static> {
    let tag = status.map(|configured| {
        if configured {
            (
                LOGIN_CONFIGURED_MARK,
                LOGIN_CONFIGURED_LABEL,
                model_active_color(),
            )
        } else {
            (
                LOGIN_UNCONFIGURED_MARK,
                LOGIN_UNCONFIGURED_LABEL,
                model_meta_color(),
            )
        }
    });
    let reserved = row_head_cols()
        + tag.map_or(0, |(mark, label, _)| {
            cols(LOGIN_STATUS_SEP) + cols(mark) + cols(label)
        });
    let name_room = (width as usize).saturating_sub(reserved).max(1);
    // `…`-cut like the model id: the status keeps its seat and the cut shows.
    let mut spans = marked_row_head(&ellipsize(name, name_room), selected);
    if let Some((mark, label, mark_color)) = tag {
        let dim = Style::new().fg(model_meta_color());
        spans.push(Span::styled(LOGIN_STATUS_SEP, dim));
        spans.push(Span::styled(mark, Style::new().fg(mark_color)));
        spans.push(Span::styled(label, dim));
    }
    Line::from(spans)
}

/// `mm:ss` — how a countdown reads. Minutes are **not** clamped to two
/// digits: a fifteen-minute wait reads `14:11`, and a hypothetical longer one
/// must not silently wrap.
pub(super) fn countdown(remaining: std::time::Duration) -> String {
    let secs = remaining.as_secs();
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// The (name, status) of every row the current step's list offers — one
/// shape for every list. The method rows report **no** status: they are the
/// question, not an answer.
fn login_rows(onboarding: &KeyOnboarding) -> Vec<(String, Option<bool>)> {
    match onboarding.step {
        KeyStep::Connections => onboarding
            .connection_matches()
            .into_iter()
            .map(|c| (format!("{} · API key", c.name), None))
            .collect(),
        KeyStep::Method => onboarding
            .methods()
            .iter()
            .map(|m| (m.label().to_string(), None))
            .collect(),
        KeyStep::Local => onboarding
            .local_matches()
            .into_iter()
            .map(|l| (l.name.clone(), Some(l.configured)))
            .collect(),
        _ => onboarding
            .matches()
            .into_iter()
            .map(|p| (p.name.clone(), Some(p.configured)))
            .collect(),
    }
}

/// The window of `rows` that keeps the selection in view — `max` rows,
/// [`list_window`] riding the selection on the middle one — as how many rows
/// it hides above, its rows (the selected one marked) and how many it hides
/// below. `rows` is never empty here.
fn login_window(
    rows: &[(String, Option<bool>)],
    selected: usize,
    max: usize,
    width: u16,
) -> (usize, Vec<Line<'static>>, usize) {
    let selected = selected.min(rows.len() - 1);
    let (above, range, below) = list_window(rows.len(), selected, max);
    let lines = rows[range.clone()]
        .iter()
        .zip(range)
        .map(|((name, status), i)| login_row(name, *status, i == selected, width))
        .collect();
    (above, lines, below)
}

/// The rows of whichever list the current step shows, windowed to keep the
/// selection **centered** and capped at [`LOGIN_MENU_MAX_ROWS`], or a single
/// placeholder when the filter matches nothing. Its length is what the page
/// height counts, so the reserved and the painted rows agree.
fn login_list_lines(onboarding: &KeyOnboarding, width: u16) -> Vec<Line<'static>> {
    let rows = login_rows(onboarding);
    if rows.is_empty() {
        let placeholder = match onboarding.step {
            KeyStep::Connections => LOGIN_NO_CONNECTIONS,
            KeyStep::Local => LOGIN_NO_LOCAL_MATCH,
            _ => LOGIN_NO_MATCH,
        };
        return vec![model_placeholder_row(
            placeholder,
            model_meta_color(),
            width,
        )];
    }
    let (_, lines, _) = login_window(
        &rows,
        onboarding.selected,
        usize::from(LOGIN_MENU_MAX_ROWS),
        width,
    );
    lines
}

/// How many rows the current list step offers — the `(n/total)` counter's total.
fn login_list_len(onboarding: &KeyOnboarding) -> usize {
    match onboarding.step {
        KeyStep::Connections => onboarding.connection_matches().len(),
        KeyStep::Method => onboarding.methods().len(),
        KeyStep::Local => onboarding.local_matches().len(),
        _ => onboarding.matches().len(),
    }
}

/// The `(selected+1/total)` counter under a `/login` list
/// ([`list_counter_line`], hanging under the names), or a blank line when
/// nothing is selectable.
fn login_counter_line(onboarding: &KeyOnboarding) -> Line<'static> {
    let len = login_list_len(onboarding);
    if len == 0 {
        return Line::default();
    }
    list_counter_line(onboarding.selected.min(len - 1), len)
}

/// The key-step prompt naming the provider — `Enter your {name} API key`, but
/// avoiding a doubled "API" when the name already ends in it (so "Agent Zero
/// API" reads `Enter your Agent Zero API key`, not `… API API key`).
pub(super) fn login_key_prompt(name: &str) -> String {
    if name.trim_end().to_ascii_lowercase().ends_with("api") {
        login_enter_key(name)
    } else {
        login_enter_api_key(name)
    }
}

/// The `/login` key field: the secret rendered as [`LOGIN_MASK_CHAR`] dots
/// (one per character, truncated to width) over a dim placeholder when empty
/// — the plaintext key never touches the screen.
fn login_key_field(onboarding: &KeyOnboarding, width: u16) -> Line<'static> {
    let room = (width as usize)
        .saturating_sub(cols(MODEL_INDENT) + cols(MODEL_PROMPT))
        .max(1);
    let body = if onboarding.key_input.is_empty() {
        Span::styled(
            ellipsize(LOGIN_KEY_PLACEHOLDER, room),
            Style::new().fg(model_meta_color()),
        )
    } else {
        let dots: String = (0..onboarding.key_input.chars().count())
            .map(|_| LOGIN_MASK_CHAR)
            .collect();
        Span::styled(
            truncate_cols(&dots, room),
            Style::new().fg(model_id_color()),
        )
    };
    login_prompt_line(Line::from(vec![body]))
}

/// `mm:ss` — how the device page counts a code's remaining life down. Minutes
/// are **not** clamped to two digits: a fifteen-minute code reads `14:11`, and
/// a hypothetical longer one must not silently wrap.
fn question_page_lines(
    title: &str,
    answers: &[(String, Option<bool>)],
    selected: usize,
    hint: &str,
    width: u16,
    height: u16,
) -> Vec<Line<'static>> {
    let title = login_title(title, width);
    let hint = model_placeholder_row(hint, model_meta_color(), width);
    let whole = || {
        let (_, rows, _) = login_window(answers, selected, answers.len(), width);
        login_page(vec![vec![title.clone()], rows, vec![hint.clone()]], width)
    };
    let compact = || {
        compact_page(
            height,
            &title,
            &|max| login_window(answers, selected, max, width),
            std::slice::from_ref(&hint),
            width,
        )
    };
    first_page_that_fits(height, &[&whole, &compact])
}

/// The method root ([`KeyStep::Method`]): `Select login method` over the
/// three ways in — an account, an API key, a local model — over the root's
/// hint ([`question_page_lines`]). The user's mock; the sign-in method
/// choice is its twin.
fn method_page_lines(onboarding: &KeyOnboarding, width: u16, height: u16) -> Vec<Line<'static>> {
    question_page_lines(
        LOGIN_METHOD_TITLE,
        &login_rows(onboarding),
        onboarding.selected,
        LOGIN_METHOD_HINT,
        width,
        height,
    )
}

/// A framed `/login` page built from content **blocks**: top rule, each
/// non-empty block separated by exactly one blank row, bottom rule — no blank
/// row hugs either rule (`docs/ui/view-flow.md` *The frame hugs its content*).
///
/// An empty block contributes nothing at all, which is what lets a page grow
/// and shrink without leaving a band of blanks behind — the sign-in page
/// before its code has arrived, the key page of a provider the file describes
/// in no words.
fn login_page(blocks: Vec<Vec<Line<'static>>>, width: u16) -> Vec<Line<'static>> {
    let mut lines = vec![model_rule(width)];
    for (i, block) in blocks.into_iter().filter(|b| !b.is_empty()).enumerate() {
        if i > 0 {
            lines.push(Line::default());
        }
        lines.extend(block);
    }
    lines.push(model_rule(width));
    lines
}

/// What the key step says about the provider it is asking for: the one-line
/// description from `providers.toml` over the page its keys are created on,
/// both dim, the URL a real hyperlink like every other URL this flow shows
/// (`docs/ui/links.md`).
///
/// **Wrapped, never cut.** A description that stops mid-word explains nothing
/// and a clipped link opens nothing; the page's height is its own line count
/// (`docs/ui/view-flow.md`), so a continuation row costs only itself.
///
/// Empty when the file names neither, so a provider with nothing to add gets
/// exactly the page it had before.
fn provider_about_lines(choice: &ProviderChoice, width: u16) -> Vec<Line<'static>> {
    let mut text = choice.description.clone();
    if !choice.key_url.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(LOGIN_KEY_URL_PREFIX);
        text.push_str(&choice.key_url);
    }
    if text.is_empty() {
        return Vec::new();
    }
    model_linked_rows(&text, model_meta_color(), width)
}

/// The local server page's title: `Enter your LM Studio server URL` — or,
/// once the server asked for one, `Enter your LM Studio API token`
/// (`docs/providers/local-models.md`).
pub(super) fn login_server_prompt(name: &str, token: bool) -> String {
    if token {
        login_enter_api_token(name)
    } else {
        login_enter_server_url(name)
    }
}

/// What the address step says about a local server: the file's description
/// over where the server comes from, both dim, the URL a hyperlink — wrapped,
/// never cut, and omitted whole when the file says neither (the key step's
/// [`provider_about_lines`] rule).
fn local_about_lines(choice: &LocalChoice, width: u16) -> Vec<Line<'static>> {
    let mut text = choice.description.clone();
    if !choice.install_url.is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(LOGIN_INSTALL_URL_PREFIX);
        text.push_str(&choice.install_url);
    }
    if text.is_empty() {
        return Vec::new();
    }
    model_linked_rows(&text, model_meta_color(), width)
}

/// The server page's `❯` field. The **address** shows as typed — a URL typed
/// blind is a URL typed wrong — over the address in force, dim, which is what
/// an empty Enter tests; an address the provider block fixes is shown as the
/// value it is. The **token** is masked like a key.
fn server_field(choice: &LocalChoice, page: &ServerPage, width: u16) -> Line<'static> {
    let room = (width as usize)
        .saturating_sub(cols(MODEL_INDENT) + cols(MODEL_PROMPT))
        .max(1);
    let typed = Style::new().fg(model_id_color());
    let placeholder = Style::new().fg(model_meta_color());
    let body = if page.asks_for_token() {
        if page.token.is_empty() {
            Span::styled(ellipsize(LOGIN_TOKEN_PLACEHOLDER, room), placeholder)
        } else {
            let dots: String = (0..page.token.chars().count())
                .map(|_| LOGIN_MASK_CHAR)
                .collect();
            Span::styled(truncate_cols(&dots, room), typed)
        }
    } else if !page.address.is_empty() {
        Span::styled(truncate_cols(&page.address, room), typed)
    } else if choice.host_env.is_none() {
        Span::styled(ellipsize(&choice.host, room), typed)
    } else {
        Span::styled(ellipsize(&choice.host, room), placeholder)
    };
    login_prompt_line(Line::from(vec![body]))
}

/// Under the field: the test running, dim, or why it failed, in red and
/// wrapped (a URL in the reason linked, like the sign-in page's failures).
/// Nothing at all otherwise, so the page does not reserve a blank band.
fn server_status_lines(page: &ServerPage, width: u16) -> Vec<Line<'static>> {
    if page.testing.is_some() {
        return model_wrapped_rows(LOGIN_TESTING, model_meta_color(), width);
    }
    page.failure.as_deref().map_or_else(Vec::new, |reason| {
        model_linked_rows(reason, error_color(), width)
    })
}

/// The local server page ([`KeyStep::Server`], `docs/providers/local-models.md`) as
/// blocks: the title, what the server is (or, on the token step, the
/// server's own ask), the field, the test's status, and the hint — each
/// block one blank row from the next, an empty one contributing nothing.
fn server_page_lines(onboarding: &KeyOnboarding, width: u16) -> Vec<Line<'static>> {
    let (Some(choice), Some(page)) = (onboarding.chosen_local(), onboarding.server.as_ref()) else {
        // Unreachable in practice (the step and the page open together);
        // a torn-down page paints the frame alone, never a void.
        return vec![model_rule(width), model_rule(width)];
    };
    let about = match &page.token_for {
        Some(ask) => model_linked_rows(&ask.reason, model_meta_color(), width),
        None => local_about_lines(choice, width),
    };
    let hint = if page.testing.is_some() {
        LOGIN_TESTING_HINT
    } else if choice.host_env.is_none() && !page.asks_for_token() {
        LOGIN_FIXED_SERVER_HINT
    } else {
        LOGIN_SERVER_HINT
    };
    login_page(
        vec![
            vec![login_title(
                &login_server_prompt(&choice.name, page.asks_for_token()),
                width,
            )],
            about,
            vec![server_field(choice, page, width)],
            server_status_lines(page, width),
            vec![model_placeholder_row(hint, model_meta_color(), width)],
        ],
        width,
    )
}

/// A `/login` list page: top rule, the `❯` filter, gap, the windowed list
/// (the `→` under the `❯`), a `(n/total)` counter hanging under the names,
/// gap, the step's dim hint rows, bottom rule — no blank row hugs either rule
/// (`docs/ui/view-flow.md` *The frame hugs its content*) — or, on a terminal too
/// short for that, the family's **compact** page: three rows of the list
/// between the reserved overflow slots ([`model_compact_list`]), the counter
/// and the where-keys-are-saved note yielding, so the filter, the
/// highlighted row and the key hint stay on screen (`docs/ui/view-flow.md` *A
/// page that sheds rows before it flows*). A list the filter emptied has
/// nothing to compact.
///
/// **No title.** The three lists below the root used to repeat the method
/// row that opened them as a cyan heading, which said nothing the rows and
/// the hint under them don't — and cost every row two lines of a region that
/// is already sharing the terminal with a running turn. The root is the one
/// `/login` page that asks its question in words ([`method_page_lines`]).
fn list_page_lines(onboarding: &KeyOnboarding, width: u16, height: u16) -> Vec<Line<'static>> {
    let hint = match onboarding.step {
        KeyStep::Connections => LOGIN_LOGOUT_HINT,
        KeyStep::Local => LOGIN_LOCAL_HINT,
        _ => LOGIN_PROVIDER_HINT,
    };
    let filter = login_prompt_line(Line::from(onboarding.query.clone()));
    // Placed, not wrapped: `wrap_text` is the *message* wrapper and collapses
    // runs of whitespace, which is exactly the double space separating one
    // `{key} {thing}` pair from the next. A hint is short and fixed, so an
    // `…`-cut at a narrow width costs nothing the path row above it doesn't
    // already say.
    let hint = model_placeholder_row(hint, model_meta_color(), width);
    let page = |body: Vec<Line<'static>>, note: Vec<Line<'static>>| {
        let mut lines = vec![model_rule(width), filter.clone()];
        lines.extend(body);
        lines.extend(note);
        lines.push(hint.clone());
        lines.push(model_rule(width));
        lines
    };
    let whole = || {
        let mut body = vec![Line::default()];
        body.extend(login_list_lines(onboarding, width));
        // The counter takes a row only when something is selectable; with
        // nothing matched it collapsed to a blank line stacked on the gap
        // below it (the `/model` picker's placeholder rule).
        if login_list_len(onboarding) > 0 {
            body.push(login_counter_line(onboarding));
        }
        body.push(Line::default());
        // Wrapped, not clipped: the `.env` path — where the secret is stored
        // — is the tail, so it was the first thing a narrow terminal lost. It
        // sits below the cursor's search row, so nothing moves above.
        let note = if onboarding.step == KeyStep::Provider {
            model_wrapped_rows(
                &format!("{LOGIN_PROVIDER_HINT_PREFIX}{}", onboarding.env_path),
                model_meta_color(),
                width,
            )
        } else {
            Vec::new()
        };
        page(body, note)
    };
    let rows = login_rows(onboarding);
    // A filter matching nothing puts its placeholder in the list's place.
    let block = if rows.is_empty() {
        login_list_lines(onboarding, width)
    } else {
        Vec::new()
    };
    let window = |max| {
        if rows.is_empty() {
            placeholder_window(&block, max)
        } else {
            login_window(&rows, onboarding.selected, max, width)
        }
    };
    let compact = || compact_page(height, &filter, &window, std::slice::from_ref(&hint), width);
    first_page_that_fits(height, &[&whole, &compact])
}

/// The whole framed page as lines, per step — the root is
/// [`method_page_lines`], the three lists below it share [`list_page_lines`],
/// the sign-in method choice is [`signin_method_page_lines`], the device page
/// is [`device_page_lines`], and the key step is a cyan `Enter your
/// {provider} API key` title over what the provider
/// file says the provider *is* ([`provider_about_lines`] — omitted when it
/// says nothing), the masked `❯` field, and a dim `Enter to save · Esc to go
/// back` hint. What [`render_key_onboarding`] paints (bottom-anchored) and
/// `layout::key_onboarding_rows` counts, so the reserved height and the
/// painted rows can never disagree (`docs/ui/view-flow.md`).
pub(super) fn key_onboarding_lines(
    onboarding: &KeyOnboarding,
    width: u16,
    height: u16,
) -> Vec<Line<'static>> {
    match onboarding.step {
        KeyStep::ConfirmLogout => {
            let Some(choice) = onboarding.logout_choice() else {
                return Vec::new();
            };
            question_page_lines(
                &login_choose_action(choice.action_label(), &choice.name),
                &[
                    (login_cancel().into(), None),
                    (choice.action_label().into(), None),
                ],
                onboarding.selected,
                LOGIN_LOGOUT_CONFIRM_HINT,
                width,
                height,
            )
        }
        KeyStep::Method => method_page_lines(onboarding, width, height),
        KeyStep::Provider | KeyStep::Local | KeyStep::Connections => {
            list_page_lines(onboarding, width, height)
        }
        KeyStep::Key => {
            let chosen = onboarding.chosen_provider();
            let name = chosen.map_or(login_provider_fallback(), |c| c.name.as_str());
            login_page(
                vec![
                    vec![login_title(&login_key_prompt(name), width)],
                    chosen.map_or_else(Vec::new, |c| provider_about_lines(c, width)),
                    vec![login_key_field(onboarding, width)],
                    vec![model_placeholder_row(
                        LOGIN_KEY_HINT,
                        model_meta_color(),
                        width,
                    )],
                ],
                width,
            )
        }
        KeyStep::Server => server_page_lines(onboarding, width),
    }
}

/// Render the **inline** `/login` onboarding flow into the live region, in
/// place of the composer. Its steps share the `/model` picker's framed look
/// — bottom-anchored like every framed view (`docs/ui/view-flow.md`). Pure —
/// `render_live` paints this. See `docs/providers/llm.md`.
pub fn render_key_onboarding(area: Rect, buf: &mut Buffer, onboarding: &KeyOnboarding) {
    super::view_flow::render_framed_tail(
        area,
        buf,
        key_onboarding_lines(onboarding, area.width, area.height),
    );
}
