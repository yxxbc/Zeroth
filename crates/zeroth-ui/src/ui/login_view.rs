//! The inline `/login` onboarding flow: the method root, the API-key provider
//! list with its masked key field, and the local server page carrying address
//! and token fields. See `docs/providers/llm.md` and
//! `docs/providers/local-models.md`.

use zeroth_app::app::{LocalChoice, ProviderChoice, ServerPage};

use super::model_view::{
    compact_page, first_page_that_fits, list_counter_line, list_window, marked_row_head,
    model_linked_rows, model_placeholder_row, model_rule, model_wrapped_rows, placeholder_window,
    row_head_cols,
};
use super::theme::*;
use super::wrap::{cols, ellipsize, truncate_cols};
use super::*;

/// The dim `❯` prefix every login input row starts with.
fn prompt_prefix() -> Vec<Span<'static>> {
    vec![
        Span::raw(MODEL_INDENT),
        Span::styled(MODEL_PROMPT, Style::new().fg(model_selected_color())),
    ]
}

/// A `/login` `>` input line: the cyan prompt followed by the given text
/// (the step filter, or the masked secret). Same shape as `/model`'s search.
fn login_prompt_line(text: Line<'static>) -> Line<'static> {
    let mut spans = prompt_prefix();
    spans.extend(text.spans);
    Line::from(spans)
}

/// A `/login` page title, in the shared pages' title dress so the flow's
/// headings match every other page's ([`page_title_line`]).
///
/// [`page_title_line`]: super::header::page_title_line
fn login_title(text: &str, width: u16) -> Line<'static> {
    super::header::page_title_line(text, width)
}

/// The mark, word and ink for a row's trailing status.
fn status_parts(configured: bool) -> (&'static str, &'static str, Color) {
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
}

/// Roof of the `/login` lists — the method root and the sign-in method choice
/// included. A row reads `{indent}{marker}{name} · {status}`
/// ([`marked_row_head`]), with the `→` seated at the frame inset like every
/// other picker.
///
/// The selected row's marker and name use the cyan accent. A row naming
/// something reachable (provider or local server) ends in a status: `✔
/// configured` once a key or token resolves, `◯ unconfigured` while none does.
/// The method root passes `None`: those rows pose the question instead of
/// answering it.
///
/// Only the `✔` takes colour — the green of `/model`'s ✓ — since the mark is
/// what the eye scans a column for. Its word, the `◯` and the separating dot
/// stay dim: a status is a fact, not an alert, and colouring the whole tail
/// turned a column of facts into a column of alarms.
///
/// Saying the negative out loud matters. A green ✓ used to mean configured
/// while nothing at all meant not, so "no key yet" — the very thing this list
/// is opened to learn — showed as a blank.
///
/// That is all the row claims. A dim provider-env tag used to trail it and
/// made the lists look unlike each other; the step's own hint and the save
/// toast name the variable now.
///
/// The description still feeds type-to-search
/// ([`KeyOnboarding::local_matches`]) even though it left the screen, so
/// `studio` or `ollama` finds its row. Mirrors `model_row`.
///
/// [`KeyOnboarding::local_matches`]: zeroth_app::app::KeyOnboarding::local_matches
fn login_row(name: &str, status: Option<bool>, selected: bool, width: u16) -> Line<'static> {
    let status = status.map(status_parts);
    let suffix = status.map_or(0, |(mark, label, _)| {
        cols(LOGIN_STATUS_SEP) + cols(mark) + cols(label)
    });
    let name_room = (width as usize)
        .saturating_sub(row_head_cols() + suffix)
        .max(1);
    // `…`-cut like a model id: the status slot stays put and the cut shows.
    let mut spans = marked_row_head(&ellipsize(name, name_room), selected);
    if let Some((mark, label, ink)) = status {
        let dim = Style::new().fg(model_meta_color());
        spans.push(Span::styled(LOGIN_STATUS_SEP, dim));
        spans.push(Span::styled(mark, Style::new().fg(ink)));
        spans.push(Span::styled(label, dim));
    }
    Line::from(spans)
}

/// `mm:ss`, the countdown shape. Minutes are deliberately not clamped to two
/// digits: fourteen minutes is `14:11`, and anything longer must not wrap.
pub(super) fn countdown(remaining: std::time::Duration) -> String {
    let total = remaining.as_secs();
    let (minutes, seconds) = (total / 60, total % 60);
    format!("{minutes}:{seconds:02}")
}

/// Name and status of everything the current step lists, whichever list it
/// is. Method rows have no status: they ask, they don't report.
fn login_rows(onboarding: &KeyOnboarding) -> Vec<(String, Option<bool>)> {
    match onboarding.step {
        KeyStep::Method => onboarding
            .methods()
            .iter()
            .map(|method| (method.label().to_string(), None))
            .collect(),
        KeyStep::Connections => onboarding
            .connection_matches()
            .into_iter()
            .map(|connection| (format!("{} · API key", connection.name), None))
            .collect(),
        KeyStep::Local => onboarding
            .local_matches()
            .into_iter()
            .map(|local| (local.name.clone(), Some(local.configured)))
            .collect(),
        _ => onboarding
            .matches()
            .into_iter()
            .map(|provider| (provider.name.clone(), Some(provider.configured)))
            .collect(),
    }
}

/// The slice of `rows` around the selection, at most `max` of them, riding
/// the selection in the middle ([`list_window`]). Returns how many rows hide
/// above, the rendered rows with the selected one marked, and how many hide
/// below. `rows` is never empty at the call sites.
fn login_window(
    rows: &[(String, Option<bool>)],
    selected: usize,
    max: usize,
    width: u16,
) -> (usize, Vec<Line<'static>>, usize) {
    let selected = selected.min(rows.len() - 1);
    let (above, range, below) = list_window(rows.len(), selected, max);
    let lines = range
        .clone()
        .zip(&rows[range])
        .map(|(index, (name, status))| login_row(name, *status, index == selected, width))
        .collect();
    (above, lines, below)
}

/// What a list says when its filter matches nothing.
fn empty_list_placeholder(step: KeyStep) -> &'static str {
    match step {
        KeyStep::Connections => LOGIN_NO_CONNECTIONS,
        KeyStep::Local => LOGIN_NO_LOCAL_MATCH,
        _ => LOGIN_NO_MATCH,
    }
}

/// The rows of the step's list, centred on the selection and capped at
/// [`LOGIN_MENU_MAX_ROWS`] — or one placeholder row when the filter empties
/// it. The page height counts these rows, so reserved and painted agree.
fn login_list_lines(onboarding: &KeyOnboarding, width: u16) -> Vec<Line<'static>> {
    let rows = login_rows(onboarding);
    if rows.is_empty() {
        let text = empty_list_placeholder(onboarding.step);
        return vec![model_placeholder_row(text, model_meta_color(), width)];
    }
    login_window(
        &rows,
        onboarding.selected,
        usize::from(LOGIN_MENU_MAX_ROWS),
        width,
    )
    .1
}

/// How many rows the current list offers — the total behind `(n/total)`.
fn login_list_len(onboarding: &KeyOnboarding) -> usize {
    login_rows(onboarding).len()
}

/// The `(selected+1/total)` counter hanging below a `/login` list
/// ([`list_counter_line`]), or a blank row when nothing is selectable.
fn login_counter_line(onboarding: &KeyOnboarding) -> Line<'static> {
    let total = login_list_len(onboarding);
    if total == 0 {
        return Line::default();
    }
    list_counter_line(onboarding.selected.min(total - 1), total)
}

/// The key-step prompt naming its provider: `Enter your {name} API key`, with
/// the doubled word avoided when the name itself ends in `API` (`Agent Zero
/// API` reads `Enter your Agent Zero API key`).
pub(super) fn login_key_prompt(name: &str) -> String {
    let name_ends_in_api = name.trim_end().to_ascii_lowercase().ends_with("api");
    if name_ends_in_api {
        login_enter_key(name)
    } else {
        login_enter_api_key(name)
    }
}

/// The secret as one mask glyph per typed character.
fn masked(secret: &str) -> String {
    std::iter::repeat_n(LOGIN_MASK_CHAR, secret.chars().count()).collect()
}

/// Columns left for an input row's body once the prompt is drawn.
fn field_room(width: u16) -> usize {
    (width as usize)
        .saturating_sub(cols(MODEL_INDENT) + cols(MODEL_PROMPT))
        .max(1)
}

/// The `/login` key field: the typed secret masked one glyph per character
/// and truncated to the row; while empty, the dim placeholder. The plaintext
/// key never reaches the screen.
fn login_key_field(onboarding: &KeyOnboarding, width: u16) -> Line<'static> {
    let room = field_room(width);
    let body = if onboarding.key_input.is_empty() {
        let dim = Style::new().fg(model_meta_color());
        Span::styled(ellipsize(LOGIN_KEY_PLACEHOLDER, room), dim)
    } else {
        let ink = Style::new().fg(model_id_color());
        Span::styled(truncate_cols(&masked(&onboarding.key_input), room), ink)
    };
    login_prompt_line(Line::from(vec![body]))
}

/// A framed question page: title, a window over the answers, and the hint —
/// or, on a terminal too short, the compact page that reserves overflow slots
/// around the list ([`compact_page`]). First shape that fits wins.
fn question_page_lines(
    title: &str,
    answers: &[(String, Option<bool>)],
    selected: usize,
    hint: &str,
    width: u16,
    height: u16,
) -> Vec<Line<'static>> {
    let heading = login_title(title, width);
    let hint = model_placeholder_row(hint, model_meta_color(), width);
    let whole = || {
        let rows = login_window(answers, selected, answers.len(), width).1;
        login_page(vec![vec![heading.clone()], rows, vec![hint.clone()]], width)
    };
    let compact = || {
        compact_page(
            height,
            &heading,
            &|max| login_window(answers, selected, max, width),
            std::slice::from_ref(&hint),
            width,
        )
    };
    first_page_that_fits(height, &[&whole, &compact])
}

/// The method root ([`KeyStep::Method`]): `Select login method` over account,
/// API key and local model, plus the root hint. The user's mock; the
/// sign-in method choice is its twin.
fn method_page_lines(onboarding: &KeyOnboarding, width: u16, height: u16) -> Vec<Line<'static>> {
    let rows = login_rows(onboarding);
    question_page_lines(
        LOGIN_METHOD_TITLE,
        &rows,
        onboarding.selected,
        LOGIN_METHOD_HINT,
        width,
        height,
    )
}

/// Frame a `/login` page built from content blocks: top rule, one blank
/// between non-empty blocks, bottom rule. No blank row ever touches a rule
/// (`docs/ui/view-flow.md` *The frame hugs its content*).
///
/// Empty blocks vanish, which is how a page grows and shrinks without leaving
/// blank bands behind — the sign-in page before its code arrives, or a key
/// page for a provider the file does not describe.
fn login_page(blocks: Vec<Vec<Line<'static>>>, width: u16) -> Vec<Line<'static>> {
    let mut lines = vec![model_rule(width)];
    let mut blocks = blocks.into_iter().filter(|block| !block.is_empty());
    if let Some(first) = blocks.next() {
        lines.extend(first);
        for block in blocks {
            lines.push(Line::default());
            lines.extend(block);
        }
    }
    lines.push(model_rule(width));
    lines
}

/// Join a description with an optional URL on its own row, prefix included.
fn description_with_url(description: &str, url: &str, prefix: &str) -> String {
    if url.is_empty() {
        return description.to_string();
    }
    if description.is_empty() {
        return format!("{prefix}{url}");
    }
    format!("{description}\n{prefix}{url}")
}

/// What the key step says about the provider: its one-line description from
/// `providers.toml` above the URL where its keys are created, both dim, the
/// URL a real hyperlink like every other URL here (`docs/ui/links.md`).
///
/// **Wrapped, never cut**: a half-sentence explains nothing and a clipped
/// link opens nothing, while a continuation row costs only itself
/// (`docs/ui/view-flow.md`). Empty when the file says neither, so such a
/// provider gets exactly the page it had before.
fn provider_about_lines(choice: &ProviderChoice, width: u16) -> Vec<Line<'static>> {
    let text = description_with_url(&choice.description, &choice.key_url, LOGIN_KEY_URL_PREFIX);
    if text.is_empty() {
        return Vec::new();
    }
    model_linked_rows(&text, model_meta_color(), width)
}

/// The local server page's title: `Enter your {name} server URL`, or — once
/// the server demands one — `Enter your {name} API token`
/// (`docs/providers/local-models.md`).
pub(super) fn login_server_prompt(name: &str, token: bool) -> String {
    if token {
        login_enter_api_token(name)
    } else {
        login_enter_server_url(name)
    }
}

/// The local server's description above where the server comes from, both
/// dim, the URL hyperlinked. Wrapped, never cut, and omitted whole when the
/// file names neither (same rule as [`provider_about_lines`]).
fn local_about_lines(choice: &LocalChoice, width: u16) -> Vec<Line<'static>> {
    let text = description_with_url(
        &choice.description,
        &choice.install_url,
        LOGIN_INSTALL_URL_PREFIX,
    );
    if text.is_empty() {
        return Vec::new();
    }
    model_linked_rows(&text, model_meta_color(), width)
}

/// The server page's `❯` field. An **address** typed blind is an address
/// typed wrong, so it shows as typed over the address in force (dim, and what
/// an empty Enter tests); a provider-fixed address shows as the value it is.
/// A **token** is masked like an API key.
fn server_field(choice: &LocalChoice, page: &ServerPage, width: u16) -> Line<'static> {
    let room = field_room(width);
    let typed = Style::new().fg(model_id_color());
    let placeholder = Style::new().fg(model_meta_color());
    let body = if page.asks_for_token() {
        if page.token.is_empty() {
            Span::styled(ellipsize(LOGIN_TOKEN_PLACEHOLDER, room), placeholder)
        } else {
            Span::styled(truncate_cols(&masked(&page.token), room), typed)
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

/// Below the field: the running test (dim), or the failure in red, wrapped
/// with URLs linked like every other failure here. Nothing before either, so
/// the page reserves no empty band.
fn server_status_lines(page: &ServerPage, width: u16) -> Vec<Line<'static>> {
    if page.testing.is_some() {
        return model_wrapped_rows(LOGIN_TESTING, model_meta_color(), width);
    }
    let Some(reason) = page.failure.as_deref() else {
        return Vec::new();
    };
    model_linked_rows(reason, error_color(), width)
}

/// The local server page ([`KeyStep::Server`], `docs/providers/local-models.md`)
/// in blocks: title, what the server is (or, on the token step, the server's
/// own ask), field, test status, hint. One blank between surviving blocks.
fn server_page_lines(onboarding: &KeyOnboarding, width: u16) -> Vec<Line<'static>> {
    let (Some(choice), Some(page)) = (onboarding.chosen_local(), onboarding.server.as_ref()) else {
        // Should not happen (step and page open together); a torn-down page
        // paints the frame only, never a void.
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
    let heading = login_title(
        &login_server_prompt(&choice.name, page.asks_for_token()),
        width,
    );
    login_page(
        vec![
            vec![heading],
            about,
            vec![server_field(choice, page, width)],
            server_status_lines(page, width),
            vec![model_placeholder_row(hint, model_meta_color(), width)],
        ],
        width,
    )
}

/// The dim hint for the step's list.
fn list_hint(step: KeyStep) -> &'static str {
    match step {
        KeyStep::Connections => LOGIN_LOGOUT_HINT,
        KeyStep::Local => LOGIN_LOCAL_HINT,
        _ => LOGIN_PROVIDER_HINT,
    }
}

/// A `/login` list page: rule, `❯` filter, gap, the windowed list (its `→`
/// under the `❯`), a `(n/total)` counter under the names, gap, the step's
/// dim hint, rule — never a blank against a rule
/// (`docs/ui/view-flow.md` *The frame hugs its content*). If the terminal is
/// too short, the family's compact page takes over: three list rows between
/// the reserved overflow slots ([`model_compact_list`]); the counter and the
/// keys-are-saved note step aside so filter, highlighted row and hint remain
/// (`docs/ui/view-flow.md` *A page that sheds rows before it flows*). A list
/// emptied by its filter has nothing to compact.
///
/// **No title.** The lists below the root once repeated the method row that
/// opened them as a cyan heading — saying nothing the rows and hint don't,
/// and spending two rows of a region shared with a running turn. Only the root
/// asks its question in words ([`method_page_lines`]).
fn list_page_lines(onboarding: &KeyOnboarding, width: u16, height: u16) -> Vec<Line<'static>> {
    let hint = model_placeholder_row(
        list_hint(onboarding.step),
        model_meta_color(),
        width,
    );
    let filter = login_prompt_line(Line::from(onboarding.query.clone()));
    // Placed rather than wrapped: `wrap_text` is the *message* wrapper and
    // collapses whitespace runs — exactly the double space between `{key}
    // {thing}` pairs. Hints are short and fixed, so an `…`-cut at narrow
    // widths costs nothing the path row above doesn't already say.
    let assemble = |body: Vec<Line<'static>>, note: Vec<Line<'static>>| {
        let mut page = vec![model_rule(width), filter.clone()];
        page.extend(body);
        page.extend(note);
        page.push(hint.clone());
        page.push(model_rule(width));
        page
    };

    let whole = || {
        let mut body = vec![Line::default()];
        body.extend(login_list_lines(onboarding, width));
        // The counter costs a row only when something is selectable; with an
        // empty match it folded into a blank stacked on the gap below (the
        // `/model` picker's placeholder rule).
        if login_list_len(onboarding) > 0 {
            body.push(login_counter_line(onboarding));
        }
        body.push(Line::default());
        // Wrapped, not clipped: the tail is the `.env` path where the secret
        // lives, the first thing a narrow terminal used to lose. It sits below
        // the search row, so nothing above it moves.
        let note = if onboarding.step == KeyStep::Provider {
            let where_saved = format!("{LOGIN_PROVIDER_HINT_PREFIX}{}", onboarding.env_path);
            model_wrapped_rows(&where_saved, model_meta_color(), width)
        } else {
            Vec::new()
        };
        assemble(body, note)
    };

    let rows = login_rows(onboarding);
    // With nothing matched, the placeholder stands where the list would.
    let placeholder = if rows.is_empty() {
        login_list_lines(onboarding, width)
    } else {
        Vec::new()
    };
    let window = |max| {
        if rows.is_empty() {
            placeholder_window(&placeholder, max)
        } else {
            login_window(&rows, onboarding.selected, max, width)
        }
    };
    let compact = || compact_page(height, &filter, &window, std::slice::from_ref(&hint), width);
    first_page_that_fits(height, &[&whole, &compact])
}

/// The whole framed page for the current step. The root goes through
/// [`method_page_lines`]; the three lists share [`list_page_lines`]; the
/// sign-in method choice and the device page use [`question_page_lines`]; the
/// key step is a cyan `Enter your {provider} API key` title over what the
/// provider file says it *is* ([`provider_about_lines`], dropped when the
/// file says nothing), the masked field, and a dim `Enter to save · Esc to go
/// back` hint. This is exactly what [`render_key_onboarding`] paints and what
/// `layout::key_onboarding_rows` counts, so reserved and painted rows cannot
/// disagree (`docs/ui/view-flow.md`).
pub(super) fn key_onboarding_lines(
    onboarding: &KeyOnboarding,
    width: u16,
    height: u16,
) -> Vec<Line<'static>> {
    match onboarding.step {
        KeyStep::Method => method_page_lines(onboarding, width, height),
        KeyStep::ConfirmLogout => {
            let Some(choice) = onboarding.logout_choice() else {
                return Vec::new();
            };
            let title = login_choose_action(choice.action_label(), &choice.name);
            let answers = [
                (login_cancel().into(), None),
                (choice.action_label().into(), None),
            ];
            question_page_lines(
                &title,
                &answers,
                onboarding.selected,
                LOGIN_LOGOUT_CONFIRM_HINT,
                width,
                height,
            )
        }
        KeyStep::Provider | KeyStep::Local | KeyStep::Connections => {
            list_page_lines(onboarding, width, height)
        }
        KeyStep::Key => {
            let chosen = onboarding.chosen_provider();
            let name = chosen.map_or(login_provider_fallback(), |choice| choice.name.as_str());
            let about = chosen.map_or_else(Vec::new, |choice| provider_about_lines(choice, width));
            let hint = model_placeholder_row(LOGIN_KEY_HINT, model_meta_color(), width);
            login_page(
                vec![
                    vec![login_title(&login_key_prompt(name), width)],
                    about,
                    vec![login_key_field(onboarding, width)],
                    vec![hint],
                ],
                width,
            )
        }
        KeyStep::Server => server_page_lines(onboarding, width),
    }
}

/// Paint the **inline** `/login` flow into the live region, replacing the
/// composer. Steps reuse the `/model` picker's framed look and anchor at the
/// bottom like every framed view (`docs/ui/view-flow.md`). Pure —
/// `render_live` does the painting. See `docs/providers/llm.md`.
pub fn render_key_onboarding(area: Rect, buf: &mut Buffer, onboarding: &KeyOnboarding) {
    super::view_flow::render_framed_tail(
        area,
        buf,
        key_onboarding_lines(onboarding, area.width, area.height),
    );
}
