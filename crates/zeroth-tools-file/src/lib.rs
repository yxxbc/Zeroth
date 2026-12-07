//! The file tools: `read`, `write`, `edit` and `remember`.
//!
//! Path resolution, the credential-store refusal, the numbered read format and
//! the exact-replacement edit engine. Everything here is pure filesystem work
//! plus the schema crate's argument types; the executor only dispatches.

use std::path::Path;

use zeroth_tools::ToolOutcome;
use zeroth_tools::{EditArgs, ReadArgs, ShowImageArgs, TOOL_OUTPUT_MAX_BYTES, WriteArgs};

pub mod outline;
pub use outline::outline;

/// `read`: an image file (`zeroth_tools::is_image_path`) is returned visually — see
/// [`read_image`]; a text file returns `cat -n`-style numbered lines,
/// byte-capped. On a model whose `/v1/models` record said "no image input"
/// (`vision == Some(false)`), an image read fails as a recoverable error
/// before touching the file — attaching would make the provider fail the
/// whole turn instead (`docs/tools/tools.md`).
pub fn run_read_with_home(
    arguments: &str,
    vision: Option<bool>,
    config_home: Option<&Path>,
) -> ToolOutcome {
    run_read_in(arguments, vision, config_home, None)
}

/// [`run_read_with_home`] with the directory a relative path resolves
/// against — the session's `/cd` directory, else the process cwd
/// (`docs/state/change-directory.md`).
pub fn run_read_in(
    arguments: &str,
    vision: Option<bool>,
    config_home: Option<&Path>,
    work_dir: Option<&Path>,
) -> ToolOutcome {
    let args: ReadArgs = match zeroth_tools::parse_args(arguments) {
        Ok(a) => a,
        Err(e) => return arg_error(e),
    };
    if args.path.trim().is_empty() {
        return ToolOutcome::error("path must not be empty");
    }
    let resolved = resolve_tool_path(&args.path, work_dir);
    let path = resolved.as_path();
    if is_credential_store(path, config_home) {
        return ToolOutcome::error(
            "refusing to read a Zeroth credential store; use the relevant sign-in or /secrets command",
        );
    }
    if std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
        return ToolOutcome::error(format!(
            "{} is a directory — use `glob` or `bash` (`ls`) instead",
            args.path
        ));
    }
    if zeroth_tools::is_image_path(&args.path) && vision == Some(false) {
        return ToolOutcome::error(format!(
            "cannot view {}: the current model does not support image input — \
             work with the file another way, or ask the user to switch to a \
             vision-capable model with /model",
            args.path
        ));
    }
    if zeroth_tools::is_image_path(&args.path) {
        // Refuse an enormous source from its metadata before loading it: the
        // decoder needs the whole encoded file, and a file past the source cap
        // cannot be attached even after downscaling. Auto-resize still handles
        // the ordinary large screenshot under the cap.
        if let Ok(metadata) = std::fs::metadata(path)
            && metadata.len() > zeroth_tools::READ_IMAGE_SOURCE_MAX_BYTES as u64
        {
            const MB: u64 = 1024 * 1024;
            return ToolOutcome::error(format!(
                "image {} is too large to read ({:.1} MB; the source limit is {} MB) —                  downscale it with a bash command first",
                args.path,
                metadata.len() as f64 / MB as f64,
                zeroth_tools::READ_IMAGE_SOURCE_MAX_BYTES / (1024 * 1024),
            ));
        }
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(err) => return ToolOutcome::error(format!("could not read {}: {err}", args.path)),
        };
        return read_image(&args.path, &bytes);
    }
    // `outline: true` — the file's definitions, one line each, instead of its
    // text. The cheap way to learn a large file's shape before reading it.
    if args.outline {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) => return ToolOutcome::error(format!("could not read {}: {err}", args.path)),
        };
        let out = outline(&text, args.limit.unwrap_or(400).clamp(1, 2_000));
        let (output, truncated) = zeroth_tools::truncate_output(out, TOOL_OUTPUT_MAX_BYTES);
        return ToolOutcome::ok(output).with_truncated(truncated);
    }
    read_text_window(path, &args.path, args.offset, args.limit)
}

/// The image branch of `read` (`docs/tools/tools.md`): bound the size, sniff the
/// real format from the bytes (the MIME must match the content, not the
/// extension, or a provider decodes garbage), read the header dimensions, and
/// return the facts as the text output with the base64 `data:` URL riding
/// [`ToolOutcome::image`] — the agent loop attaches it as a follow-up user
/// message. Every failure is a recoverable error the model reads.
pub fn read_image(path: &str, bytes: &[u8]) -> ToolOutcome {
    const MB: f64 = 1024.0 * 1024.0;
    // Sniff the content (magic bytes), the clipboard module's pattern — an
    // io::Error is impossible over an in-memory cursor but handled anyway.
    let reader = match image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format() {
        Ok(reader) => reader,
        Err(err) => return ToolOutcome::error(format!("could not inspect {path}: {err}")),
    };
    // The sniffed format is kept, not just its MIME: the auto-resize below
    // needs a decoder for it.
    let Some((format, (mime, label))) = reader
        .format()
        .and_then(|format| Some((format, vision_format(format)?)))
    else {
        return ToolOutcome::error(format!(
            "{path} is not a supported image (its content is not png/jpeg/gif/webp) — \
             read it as text or convert it first"
        ));
    };
    let (width, height) = match reader.into_dimensions() {
        Ok(dimensions) => dimensions,
        Err(err) => {
            return ToolOutcome::error(format!("could not decode {path} as an image: {err}"));
        }
    };
    // `/settings` **Auto-resize images**: a 12-megapixel photo is megabytes of
    // base64 the model reads no better than the same picture at 2000 pixels,
    // and past the byte cap it could not be sent at all. The *file* is
    // untouched — only what rides the request shrinks — so the fact line
    // leads with the file's own size and names the sent one after
    // (`docs/ui/images.md`). Through the session's payload cache: a picture the
    // model reads twice is shrunk once.
    let sent =
        zeroth_media::images::downscale_for_model_at(std::path::Path::new(path), bytes, format);
    let (payload, mime, label) = match &sent {
        Some(small) => {
            let (mime, label) = vision_format(small.format).unwrap_or((mime, label));
            (small.bytes.as_slice(), mime, label)
        }
        None => (bytes, mime, label),
    };
    if payload.len() > zeroth_tools::READ_IMAGE_MAX_BYTES {
        return ToolOutcome::error(format!(
            "image {path} is too large to attach ({:.1} MB; the limit is {:.2} MB) — \
             turn on Auto-resize images in /settings, or downscale it with a bash command first",
            payload.len() as f64 / MB,
            zeroth_tools::READ_IMAGE_MAX_BYTES as f64 / MB,
        ));
    }
    // The session keeps this one encoding: every later turn re-sends the
    // picture, and reads it back from the cache rather than from the file
    // (`docs/architecture/memory.md`).
    let url = zeroth_media::images::remember_attachment(std::path::Path::new(path), payload, mime);
    // The cell this read resolves draws the picture from the file, so the
    // renderer hears that it is there — over a verdict that it was gone: a
    // resumed conversation that found this path missing, its `/tmp`
    // screenshot wiped by a reboot, before the agent took it again
    // (`docs/ui/images.md`, *A picture whose file is gone*).
    zeroth_media::images::remember_size(path, (width, height));
    let text = match &sent {
        Some(small) => zeroth_tools::format_read_image_resized(
            label,
            width,
            height,
            bytes.len(),
            small.size,
            small.bytes.len(),
        ),
        None => zeroth_tools::format_read_image(label, width, height, bytes.len()),
    };
    ToolOutcome::ok(text).with_image(url)
}

/// `show_image`: verify that `path` is a supported image (png/jpeg/gif/webp),
/// record its dimensions for the TUI's inline image renderer, and return a
/// one-line confirmation without attaching the image pixels to the model's
/// context.
pub fn run_show_image(arguments: &str) -> ToolOutcome {
    run_show_image_in(arguments, None)
}

pub fn run_show_image_in(arguments: &str, work_dir: Option<&Path>) -> ToolOutcome {
    let args: ShowImageArgs = match zeroth_tools::parse_args(arguments) {
        Ok(a) => a,
        Err(e) => return arg_error(e),
    };
    if args.path.trim().is_empty() {
        return ToolOutcome::error("path must not be empty");
    }
    let resolved = resolve_tool_path(&args.path, work_dir);
    let path = resolved.as_path();
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(err) => return ToolOutcome::error(format!("could not read {}: {err}", args.path)),
    };
    if metadata.is_dir() {
        return ToolOutcome::error(format!("{} is a directory", args.path));
    }
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(err) => return ToolOutcome::error(format!("could not read {}: {err}", args.path)),
    };
    let reader = match image::ImageReader::new(std::io::BufReader::new(file)).with_guessed_format()
    {
        Ok(reader) => reader,
        Err(err) => return ToolOutcome::error(format!("could not inspect {}: {err}", args.path)),
    };
    let Some((_format, (_mime, label))) = reader
        .format()
        .and_then(|format| Some((format, vision_format(format)?)))
    else {
        return ToolOutcome::error(format!(
            "{} is not a supported image (its content is not png/jpeg/gif/webp)",
            args.path
        ));
    };
    let (width, height) = match reader.into_dimensions() {
        Ok(dimensions) => dimensions,
        Err(err) => {
            return ToolOutcome::error(format!(
                "could not decode {} as an image: {err}",
                args.path
            ));
        }
    };
    zeroth_media::images::remember_size(&args.path, (width, height));
    let byte_len = usize::try_from(metadata.len()).unwrap_or(usize::MAX);
    ToolOutcome::ok(zeroth_tools::format_show_image(
        label, width, height, byte_len,
    ))
}

/// `write`: create parent dirs and write the file, reporting a diff vs the old
/// contents (or a `Wrote …` summary for a new file).
pub fn run_write(arguments: &str) -> ToolOutcome {
    run_write_in(arguments, None)
}

pub fn run_write_in(arguments: &str, work_dir: Option<&Path>) -> ToolOutcome {
    let args: WriteArgs = match zeroth_tools::parse_args(arguments) {
        Ok(a) => a,
        Err(e) => return arg_error(e),
    };
    if args.path.trim().is_empty() {
        return ToolOutcome::error("path must not be empty");
    }
    let resolved = resolve_tool_path(&args.path, work_dir);
    let path = resolved.as_path();
    if let Some(refusal) = symlink_refusal(path, &args.path) {
        return refusal;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
        return ToolOutcome::error(format!("{} is a directory", args.path));
    }
    let existed = path.exists();
    let old = if existed {
        std::fs::read_to_string(path).unwrap_or_default()
    } else {
        String::new()
    };
    if let Err(err) = create_parents(path) {
        return ToolOutcome::error(format!("could not create parent directories: {err}"));
    }
    if let Err(err) = replace_atomically(path, &args.content) {
        return ToolOutcome::error(format!("could not write {}: {err}", args.path));
    }
    let display = describe_change_in(&args.path, &old, &args.content, !existed, work_dir);
    // The cell keeps the numbered body; the model reads one line, because the
    // content it just sent replays verbatim on the call itself
    // (`docs/tools/tools.md`, `docs/architecture/context.md`). A write that changed nothing has
    // no body to spare it, so it stays single-text.
    if old == args.content {
        return ToolOutcome::ok(display);
    }
    ToolOutcome::ok(display).with_context(zeroth_tools::write_ack(&args.path, !existed))
}

/// `edit`: exact-string replacement (the pure [`zeroth_tools::apply_edit`]), written
/// back to disk, reported as a diff — against the session's `/cd` directory
/// (`docs/state/change-directory.md`).
pub fn run_edit_in(arguments: &str, work_dir: Option<&Path>) -> ToolOutcome {
    let args: EditArgs = match zeroth_tools::parse_args(arguments) {
        Ok(a) => a,
        Err(e) => return arg_error(e),
    };
    if args.path.trim().is_empty() {
        return ToolOutcome::error("path must not be empty");
    }
    let resolved = resolve_tool_path(&args.path, work_dir);
    let path = resolved.as_path();
    if let Some(refusal) = symlink_refusal(path, &args.path) {
        return refusal;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
        return ToolOutcome::error(format!("{} is a directory", args.path));
    }
    let old = match std::fs::read_to_string(path) {
        Ok(c) => c,
        Err(err) => return ToolOutcome::error(format!("could not read {}: {err}", args.path)),
    };
    let result = match args.apply(&old) {
        Ok(r) => r,
        Err(e) => return ToolOutcome::error(e.to_string()),
    };
    if let Err(err) = replace_atomically(path, &result.new_content) {
        return ToolOutcome::error(format!("could not write {}: {err}", args.path));
    }
    // [`run_write`]'s split: the diff hunks are the cell, the ack is the
    // conversation. `apply_edit` refuses a no-op, so there is always a change.
    ToolOutcome::ok(describe_change_in(
        &args.path,
        &old,
        &result.new_content,
        false,
        work_dir,
    ))
    .with_context(zeroth_tools::edit_ack(&args.path, result.replacements))
}

/// The filesystem path a tool argument names: an absolute path is itself, a
/// relative one joins the session's working directory — `/cd`'s directory
/// when one is attached, else the process cwd. Lexical, like every other path
/// the session touches; the OS still resolves `..` and symlinks on open.
fn resolve_tool_path(given: &str, work_dir: Option<&Path>) -> std::path::PathBuf {
    if given == "~"
        && let Some(home) = zeroth_model::paths::home_dir()
    {
        return home;
    }
    if let Some(rest) = given.strip_prefix("~/")
        && let Some(home) = zeroth_model::paths::home_dir()
    {
        return home.join(rest);
    }
    let given = Path::new(given);
    if given.is_absolute() {
        return given.to_path_buf();
    }
    let base = work_dir.map_or_else(
        || std::env::current_dir().unwrap_or_default(),
        Path::to_path_buf,
    );
    base.join(given)
}

/// Whether `path` resolves to one of the app's credential stores.
fn is_credential_store(path: &Path, config_home: Option<&Path>) -> bool {
    let Ok(path) = path.canonicalize() else {
        return false;
    };
    let stores = config_home.into_iter().flat_map(|home| {
        [
            ".env",
            zeroth_model::secrets::SECRETS_FILE_NAME,
            "mcp-auth.json",
        ]
        .map(|name| home.join(name))
    });
    stores
        .chain(std::env::var_os("ZEROTH_ENV_FILE").map(std::path::PathBuf::from))
        .any(|candidate| {
            candidate
                .canonicalize()
                .is_ok_and(|candidate| candidate == path)
        })
}

fn arg_error(err: String) -> ToolOutcome {
    ToolOutcome::error(format!("invalid arguments: {err}"))
}

/// Stream-reads `[offset .. offset + limit]` lines from `path` with a reusable
/// line buffer so large files never allocate their full contents in memory.
pub fn read_text_window(
    path: &Path,
    display_path: &str,
    offset: Option<usize>,
    limit: Option<usize>,
) -> ToolOutcome {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(err) => return ToolOutcome::error(format!("could not read {display_path}: {err}")),
    };
    let start = offset.unwrap_or(1).max(1);
    let limit = limit.unwrap_or(zeroth_tools::READ_DEFAULT_LIMIT);
    let mut reader = std::io::BufReader::new(file);
    let mut raw_line = Vec::new();
    let mut total = 0usize;
    let mut lines: Vec<String> = Vec::new();
    let mut collected_bytes = 0usize;
    let mut byte_capped = false;

    loop {
        let (n, line_truncated) = match read_line_bounded(&mut reader, &mut raw_line) {
            Ok((0, _)) => break,
            Ok(read) => read,
            Err(err) => return ToolOutcome::error(format!("could not read {display_path}: {err}")),
        };
        let _ = n;
        total += 1;
        if line_truncated {
            byte_capped = true;
        }
        if total < start {
            continue;
        }
        if lines.len() >= limit || byte_capped {
            break;
        }
        if raw_line.last() == Some(&b'\n') {
            raw_line.pop();
            if raw_line.last() == Some(&b'\r') {
                raw_line.pop();
            }
        }
        let line = String::from_utf8_lossy(&raw_line).into_owned();
        collected_bytes = collected_bytes.saturating_add(line.len() + 16);
        lines.push(line);
        if collected_bytes > TOOL_OUTPUT_MAX_BYTES + 4096 {
            byte_capped = true;
        }
    }

    if total == 0 {
        return ToolOutcome::ok(format!("(file {display_path} is empty)"));
    }
    if start > total {
        return ToolOutcome::ok(format!(
            "(file has {total} line{}; offset {start} is past the end)",
            if total == 1 { "" } else { "s" }
        ));
    }
    let last_line_num = start + lines.len().saturating_sub(1);
    let width = last_line_num.max(1).to_string().len();
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        let n = start + i;
        out.push_str(&format!("{n:>width$} {line}\n"));
    }
    if out.ends_with('\n') {
        out.pop();
    }
    let (output, truncated) = zeroth_tools::truncate_output(out, TOOL_OUTPUT_MAX_BYTES);
    ToolOutcome::ok(output).with_truncated(truncated || byte_capped)
}

/// The `(MIME, display label)` for a sniffed format — `None` for anything a
/// vision-capable OpenAI-compatible endpoint doesn't accept.
pub fn vision_format(format: image::ImageFormat) -> Option<(&'static str, &'static str)> {
    match format {
        image::ImageFormat::Png => Some(("image/png", "PNG")),
        image::ImageFormat::Jpeg => Some(("image/jpeg", "JPEG")),
        image::ImageFormat::Gif => Some(("image/gif", "GIF")),
        image::ImageFormat::WebP => Some(("image/webp", "WebP")),
        _ => None,
    }
}

/// A `write`/`edit` target that is a symlink — even a dangling one — is
/// refused rather than followed. The permission gate's path jail canonicalizes
/// too, but the model's path is checked there and written here; a link planted
/// between the two (or a dangling link `exists()` cannot see) would otherwise
/// hand the write to `~/.ssh`, `.git/hooks` or another directory the jail
/// never approved (`docs/state/permissions.md`).
pub fn symlink_refusal(path: &Path, shown: &str) -> Option<ToolOutcome> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Some(ToolOutcome::error(format!(
            "refusing to follow the symlink {shown}: write/edit need the real file, not a link"
        ))),
        _ => None,
    }
}

/// Create the parent directories of `path`, if any (a bare filename has none).
pub fn create_parents(path: &Path) -> std::io::Result<()> {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => std::fs::create_dir_all(parent),
        _ => Ok(()),
    }
}

/// Publish a complete replacement beside `path`, so a failed write never
/// truncates the existing file.
pub fn replace_atomically(path: &Path, contents: &str) -> std::io::Result<()> {
    replace_atomically_with(path, |file| {
        std::io::Write::write_all(file, contents.as_bytes())
    })
}

/// The model-facing result of a `write`/`edit` — also exactly what the cell
/// shows (the TUI restyles the rows; see `docs/tools/tools.md`). A brand-new file is
/// a `Wrote {N} lines to {path}` head over the numbered contents
/// ([`zeroth_tools::write_report`]); a change to existing content is an
/// `Updated {path} (+A -D)` head over the numbered diff hunks
/// ([`zeroth_tools::update_report`]). The numbers match the `read` tool's, so the
/// model can cite them in a follow-up `edit`; the head's path is the compact
/// cwd-relative display form ([`zeroth_tools::display_path`] — `../` climbs for a
/// target outside the cwd), while the cell header keeps the model's own
/// argument verbatim.
/// The report a `write`/`edit` hands the cell, against the session's `/cd`
/// directory.
pub fn describe_change_in(
    path: &str,
    old: &str,
    new: &str,
    created: bool,
    work_dir: Option<&Path>,
) -> String {
    let shown = shown_path(path, work_dir);
    if created {
        zeroth_tools::write_report(&shown, new)
    } else {
        zeroth_tools::update_report(&shown, old, new)
    }
}

/// Reads one newline-terminated line, retaining at most [`READ_LINE_MAX_BYTES`]
/// of it, and reports whether the line was longer than that. The full line is
/// still consumed from the reader, so the next call starts at the next line.
pub fn read_line_bounded(
    reader: &mut impl std::io::BufRead,
    buf: &mut Vec<u8>,
) -> std::io::Result<(usize, bool)> {
    buf.clear();
    let mut total = 0usize;
    let mut truncated = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            break;
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let take = newline.map_or(available.len(), |at| at + 1);
        if !truncated {
            let room = READ_LINE_MAX_BYTES.saturating_sub(buf.len());
            let want = room.min(take);
            buf.extend_from_slice(&available[..want]);
            if want < take {
                truncated = true;
            }
        }
        reader.consume(take);
        total = total.saturating_add(take);
        if newline.is_some() {
            break;
        }
    }
    Ok((total, truncated))
}

pub fn replace_atomically_with(
    path: &Path,
    write_contents: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
) -> std::io::Result<()> {
    use std::io::ErrorKind;

    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let permissions = match std::fs::metadata(path) {
        Ok(metadata) => Some(metadata.permissions()),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let mut builder = tempfile::Builder::new();
    if let Some(ref permissions) = permissions {
        builder.permissions(permissions.clone());
    } else {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(std::fs::Permissions::from_mode(0o666));
        }
    }
    let mut temporary = builder.tempfile_in(parent)?;
    write_contents(temporary.as_file_mut())?;
    if let Some(permissions) = permissions {
        temporary.as_file().set_permissions(permissions)?;
    }
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    #[cfg(unix)]
    std::fs::File::open(parent)?.sync_all()?;
    Ok(())
}

/// The display form of a tool path — [`zeroth_tools::display_path`] against the
/// session's working directory (the same directory every relative tool path
/// resolves in), the path unchanged when it is unreadable.
pub fn shown_path(path: &str, work_dir: Option<&Path>) -> String {
    match work_dir {
        Some(dir) => zeroth_tools::display_path(path, dir),
        None => match std::env::current_dir() {
            Ok(cwd) => zeroth_tools::display_path(path, &cwd),
            Err(_) => path.to_string(),
        },
    }
}

/// The most bytes one `read` line may retain. A minified file can be one
/// line far larger than the tool's output cap; the window reader consumes the
/// rest of such a line without growing its buffer.
pub const READ_LINE_MAX_BYTES: usize = TOOL_OUTPUT_MAX_BYTES + 4096;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_image_reports_dimensions_without_attaching_to_context() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dot.png");
        let img = image::RgbaImage::new(32, 16);
        img.save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
        let args = r#"{"path":"dot.png"}"#;
        let out = run_show_image_in(args, Some(dir.path()));
        assert!(out.ok, "unexpected error: {}", out.output);
        assert!(
            out.output.starts_with("Shown image (PNG, 32x16,"),
            "{}",
            out.output
        );
        assert!(
            out.image.is_none(),
            "show_image must not attach pixels into model context"
        );
    }

    #[test]
    fn empty_or_directory_paths_fail_with_clear_errors() {
        let dir = tempfile::tempdir().unwrap();
        let dir_arg = format!(r#"{{"path":"{}"}}"#, dir.path().display());
        let read_dir = run_read_in(&dir_arg, None, None, None);
        assert!(!read_dir.ok && read_dir.output.contains("is a directory"));
        let empty_read = run_read_in(r#"{"path":"   "}"#, None, None, Some(dir.path()));
        assert!(!empty_read.ok && empty_read.output.contains("must not be empty"));
        let empty_write = run_write_in(r#"{"path":"","content":"x"}"#, Some(dir.path()));
        assert!(!empty_write.ok && empty_write.output.contains("must not be empty"));
    }
}
