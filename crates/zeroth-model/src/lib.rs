//! The shared vocabulary of a Zeroth conversation: the message and history
//! types, the hook configuration and report types, the trust page, and the
//! wire names every tool call travels under.
//!
//! Nothing here touches a terminal, a socket or the app state machine; every
//! item is data plus a pure parse, which is what lets the TUI, the backend and
//! the app agree on one shape.

/// The application version from the root `Cargo.toml` (`[package].version`),
/// shared across all workspace crates so UI headers, sidebars, User-Agent
/// strings, and session metadata stay in sync with releases.
pub const APP_VERSION: &str = parse_root_version(include_str!("../../../Cargo.toml"));

const fn parse_root_version(toml: &str) -> &str {
    let bytes = toml.as_bytes();
    let mut i = 0;
    let mut in_package = false;
    while i < bytes.len() {
        let line_start = i;
        while i < bytes.len() && bytes[i] != b'\n' {
            i += 1;
        }
        let mut line_end = i;
        if line_end > line_start && bytes[line_end - 1] == b'\r' {
            line_end -= 1;
        }
        let mut s = line_start;
        while s < line_end && (bytes[s] == b' ' || bytes[s] == b'\t') {
            s += 1;
        }
        if s < line_end && bytes[s] == b'[' {
            in_package = slice_eq(bytes, s, line_end, b"[package]");
        } else if in_package && starts_with_bytes(bytes, s, line_end, b"version") {
            let mut p = s + b"version".len();
            while p < line_end && (bytes[p] == b' ' || bytes[p] == b'\t') {
                p += 1;
            }
            if p < line_end && bytes[p] == b'=' {
                p += 1;
                while p < line_end && (bytes[p] == b' ' || bytes[p] == b'\t') {
                    p += 1;
                }
                if p < line_end && bytes[p] == b'"' {
                    let val_start = p + 1;
                    let mut val_end = val_start;
                    while val_end < line_end && bytes[val_end] != b'"' {
                        val_end += 1;
                    }
                    if val_end < line_end {
                        // Safe: val_start..val_end are bounded by ASCII `"` bytes in valid UTF-8.
                        let Ok(ver) = std::str::from_utf8(slice_sub(bytes, val_start, val_end))
                        else {
                            panic!("non-UTF-8 version in root Cargo.toml");
                        };
                        return ver;
                    }
                }
            }
        }
        i += 1;
    }
    panic!("no [package] version in root Cargo.toml");
}

const fn slice_eq(bytes: &[u8], start: usize, end: usize, target: &[u8]) -> bool {
    if end - start != target.len() {
        return false;
    }
    let mut k = 0;
    while k < target.len() {
        if bytes[start + k] != target[k] {
            return false;
        }
        k += 1;
    }
    true
}

const fn starts_with_bytes(bytes: &[u8], start: usize, end: usize, prefix: &[u8]) -> bool {
    if end - start < prefix.len() {
        return false;
    }
    let mut k = 0;
    while k < prefix.len() {
        if bytes[start + k] != prefix[k] {
            return false;
        }
        k += 1;
    }
    true
}

const fn slice_sub(bytes: &[u8], start: usize, end: usize) -> &[u8] {
    let (_, rest) = bytes.split_at(start);
    let (sub, _) = rest.split_at(end - start);
    sub
}

pub mod ask;
pub mod background;
pub mod cancel;
pub mod catalog;
pub mod classifier;
pub mod context;
pub mod context_usage;
pub mod demo;
pub mod drafts;
pub mod events;
pub mod hooks;
pub mod images;
pub mod input;
pub mod keys;
pub mod limits;
pub mod paths;
pub mod permission;
pub mod secrets;
pub mod session;
pub mod settings;
pub mod skills;
pub mod status;
pub mod tasks;
pub mod tips;
pub mod tool_names;
pub mod tools;
pub mod trust;
pub mod types;
pub mod web;
