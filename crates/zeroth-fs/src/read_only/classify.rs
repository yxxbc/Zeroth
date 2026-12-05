//! 展示用的读操作分类：这条命令**读的是什么**——搜索、读文件，还是列目录。
//!
//! 只服务折叠单元格的计数（“搜索了 1 个模式，读了 2 个文件”），所以宽松：
//! 认出程序名就够，glob 和变量都不拦，只有可能把**写**藏起来的东西（重定向到
//! 文件、命令替换、`find -delete` / `sort -o` 这类写标志）才判成“不是读”。
//! 这里的任何结论都**不**授予执行权限——那是 [`super::verdict`] 的事，两者故意
//! 分开（`docs/ui/tool-groups.md`）。

use super::allowlist;
use super::lex::{Segment, parse};
use super::shared::{FIND_WRITES, uniq_positionals};

/// Literal words of a single supported search command, for display only.
/// This never grants execution permission or interprets a compound shell.
pub fn search_words(command: &str) -> Option<Vec<String>> {
    let parsed = parse(command)?;
    if parsed.hazards.any() || parsed.segments.len() != 1 {
        return None;
    }
    let segment = parsed.segments.into_iter().next()?;
    matches!(segment.program()?, "rg" | "grep" | "egrep" | "fgrep").then_some(segment.words)
}

/// What a command reads — the collapsed cell's three clauses, in the order
/// the reference names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReadKind {
    /// A search: `grep`, `rg`, `find`, `fd`, `which`, …
    Search,
    /// A file read: `cat`, `head`, `tail`, `wc`, `jq`, `sed -n '1,40p'`, …
    Read,
    /// A directory listing: `ls`, `tree`, `du`.
    List,
}

/// Programs that list a directory.
const LIST_PROGRAMS: &[&str] = &["ls", "tree", "du", "eza", "exa"];

/// Programs that search.
const SEARCH_PROGRAMS: &[&str] = &[
    "find", "grep", "egrep", "fgrep", "rg", "ag", "ack", "locate", "which", "whereis", "fd",
    "fdfind",
];

/// Programs that read a file (or their stdin) and print what they find.
const READ_PROGRAMS: &[&str] = &[
    "cat", "head", "tail", "less", "more", "wc", "stat", "file", "strings", "jq", "awk", "cut",
    "sort", "uniq", "tr", "nl", "bat", "sed",
];

/// Programs that neither read nor write anything worth a clause — they ride
/// along in a reading command without making one on their own. `cd` is here
/// (unlike in the reference) because `cd src && ls` lists as surely as `ls
/// src` does.
const NEUTRAL_PROGRAMS: &[&str] = &["echo", "printf", "true", "false", ":"];

/// Programs that change the shell's directory. They are harmless in a
/// read-only pipeline, but a `cd` is why the reader is looking: folding
/// `cd src && ls` into the "Listed 1 directory" line hides the move. A
/// command that contains one keeps its own cell
/// (`docs/ui/tool-groups.md`).
const DIRECTORY_PROGRAMS: &[&str] = &["cd", "pushd", "popd"];

/// What `command` reads, when reading is all it does — `None` for anything
/// that runs or changes something, and for a command of neutral words alone
/// (`echo hi`). A pipeline or list takes its strongest kind: a listing
/// wherever one appears, else a search, else a read (the reference's
/// precedence, so `ls | grep x` is a listing and `cat f | grep x` a search).
#[must_use]
pub fn read_kind(command: &str) -> Option<ReadKind> {
    let parsed = parse(command)?;
    if parsed.hazards.hides_a_write() {
        return None;
    }
    let mut kinds = [false; 3];
    let mut reads = false;
    for segment in &parsed.segments {
        let program = segment.program()?;
        if DIRECTORY_PROGRAMS.contains(&program) {
            return None;
        }
        if NEUTRAL_PROGRAMS.contains(&program) {
            continue;
        }
        let kind = segment_read_kind(segment)?;
        reads = true;
        kinds[kind as usize] = true;
    }
    if !reads {
        return None;
    }
    let [search, read, list] = kinds;
    if list {
        Some(ReadKind::List)
    } else if search {
        Some(ReadKind::Search)
    } else if read {
        Some(ReadKind::Read)
    } else {
        None
    }
}

/// One simple command's kind, or `None` when it is no read — an unknown
/// program, or a reading program given a flag that writes.
fn segment_read_kind(segment: &Segment) -> Option<ReadKind> {
    let program = segment.program()?;
    let args = segment.args();
    // Any word giving one of these flags — as a short flag anywhere in a
    // bundle (`-aR`, `-xrm`), or as a long option however GNU getopt lets it
    // be shortened (`--out=` for `--output=`).
    let any = |short: &[char], long: &[&str]| {
        args.iter()
            .any(|word| bundles(word, short) || long.iter().any(|option| names_long(word, option)))
    };
    if LIST_PROGRAMS.contains(&program) {
        // `tree -o FILE` writes the listing; `-R` re-runs it in every
        // directory with `-o 00Tree.html`.
        let writes = program == "tree" && any(&['o', 'R'], &["--output"]);
        return (!writes).then_some(ReadKind::List);
    }
    if SEARCH_PROGRAMS.contains(&program) {
        let writes = match program {
            "find" => args.iter().any(|word| FIND_WRITES.contains(&word.as_str())),
            // A program run per match.
            "fd" | "fdfind" => any(&['x', 'X'], &["--exec", "--exec-batch"]),
            // A preprocessor, and a program asked for the hostname.
            "rg" => any(&[], &["--pre", "--hostname-bin"]),
            "ag" | "ack" => any(&[], &["--pager"]),
            _ => false,
        };
        return (!writes).then_some(ReadKind::Search);
    }
    if READ_PROGRAMS.contains(&program) {
        let writes = match program {
            "sort" => any(&['o'], &["--output", "--compress-program"]),
            // `-C` compiles a magic file into a `.mgc` beside it.
            "file" => any(&['C'], &["--compile"]),
            // A copy of what is shown, into a log file.
            "less" => any(&['o', 'O'], &["--log-file", "--LOG-FILE"]),
            // A pager of the caller's choosing; `bat cache` builds and clears
            // bat's own.
            "bat" => any(&[], &["--pager"]) || args.first().is_some_and(|word| word == "cache"),
            // `uniq INPUT OUTPUT` writes its second positional.
            "uniq" => uniq_positionals(args) > 1,
            "awk" => args.iter().any(|word| {
                ["system", "getline", ">", "|", "fflush", "close("]
                    .iter()
                    .any(|danger| word.contains(danger))
            }),
            "sed" => !allowlist::sed(args),
            _ => false,
        };
        return (!writes).then_some(ReadKind::Read);
    }
    None
}

/// Whether `word` is a bundle of short flags holding one of `letters` —
/// `-aR`, `-xrm` (an attached value reads as a bundle too, so `-exml` is
/// taken for an `x`: refusing a read costs a cell, never a hidden write).
fn bundles(word: &str, letters: &[char]) -> bool {
    word.len() > 1
        && word.starts_with('-')
        && !word.starts_with("--")
        && word[1..].chars().any(|letter| letters.contains(&letter))
}

/// Whether `word` gives the long option `option` — whole, with a value
/// (`--output=x`), or shortened the way GNU getopt allows (`--out=x`), which
/// a check of the full name alone walks past. An ambiguous prefix counts too:
/// the program refuses it, so nothing is lost.
fn names_long(word: &str, option: &str) -> bool {
    let name = word.split_once('=').map_or(word, |(name, _)| name);
    name.len() > 2 && name.starts_with("--") && option.starts_with(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    // ===== read_kind: what a command reads, for the collapsed cell =====

    #[test]

    fn a_listing_reads_as_a_list() {
        for command in ["ls", "ls -la", "tree src", "du -sh .", "ls -la ~/projects"] {
            assert_eq!(read_kind(command), Some(ReadKind::List), "{command}");
        }
    }

    #[test]

    fn a_search_reads_as_a_search() {
        for command in [
            "grep -rn 'fn main' src",
            "rg foo",
            "find . -name '*.rs' -type f",
            "which cargo",
            "fd main",
            "egrep -n 'a|b' notes.md",
            "locate bashrc",
        ] {
            assert_eq!(read_kind(command), Some(ReadKind::Search), "{command}");
        }
    }

    #[test]

    fn a_file_read_reads_as_a_read() {
        for command in [
            "cat about.py",
            "head -n 20 src/main.rs",
            "tail -f server.log",
            "wc -l src/lib.rs",
            "sed -n '1,40p' src/app.rs",
            "jq .name package.json",
            "stat Cargo.toml",
        ] {
            assert_eq!(read_kind(command), Some(ReadKind::Read), "{command}");
        }
    }

    #[test]

    fn a_pipeline_takes_the_strongest_kind_list_then_search_then_read() {
        // The reference's precedence: a listing piped into a search is still

        // the listing it started as, and a read filtered by a search is a search.

        assert_eq!(read_kind("ls | grep foo"), Some(ReadKind::List));

        assert_eq!(
            read_kind("cat notes.md | grep todo"),
            Some(ReadKind::Search)
        );

        assert_eq!(
            read_kind("grep -rn x src | head -5"),
            Some(ReadKind::Search)
        );

        assert_eq!(read_kind("cat notes.md | wc -l"), Some(ReadKind::Read));

        assert_eq!(read_kind("ls src && cat README.md"), Some(ReadKind::List));
    }

    #[test]

    fn neutral_commands_ride_along_but_never_make_a_read_alone() {
        assert_eq!(read_kind("echo --- && ls"), Some(ReadKind::List));

        // A `cd` in the command keeps its own cell: the move is what the

        // reader needs to see (`docs/ui/tool-groups.md`).

        assert_eq!(read_kind("cd src && ls -la"), None);

        assert_eq!(
            read_kind("cat a.txt; echo; cat b.txt"),
            Some(ReadKind::Read)
        );

        for command in ["echo hi", "true", "printf 'x'", ":"] {
            assert_eq!(read_kind(command), None, "{command}");
        }
    }

    #[test]

    fn anything_that_is_not_reading_is_no_read() {
        for command in [
            "rm -rf build",
            "ls && rm notes.md",
            "git status",
            "python3 about.py",
            "npm test",
            "cargo build",
            "FOO=1 ls",
            "sudo cat /etc/shadow",
            "/bin/ls",
            "",
            "   ",
        ] {
            assert_eq!(read_kind(command), None, "{command:?}");
        }
    }

    #[test]

    fn a_quoted_program_name_is_still_the_program() {
        assert_eq!(read_kind("\"ls\" -la"), Some(ReadKind::List));

        assert_eq!(read_kind("'cat' notes.md"), Some(ReadKind::Read));
    }

    #[test]

    fn a_redirect_to_a_file_is_a_write_but_to_dev_null_is_not() {
        assert_eq!(read_kind("cat notes.md > copy.md"), None);

        assert_eq!(read_kind("grep x a >> log.txt"), None);

        assert_eq!(
            read_kind("grep -rn foo src 2>/dev/null"),
            Some(ReadKind::Search)
        );

        assert_eq!(read_kind("ls missing 2>&1"), Some(ReadKind::List));

        assert_eq!(
            read_kind("find / -name x 2> /dev/null"),
            Some(ReadKind::Search)
        );

        assert_eq!(read_kind("ls &>/dev/null"), Some(ReadKind::List));
    }

    #[test]

    fn structure_a_read_cannot_see_through_is_no_read() {
        for command in [
            "ls &",
            "(ls)",
            "cat $(git ls-files)",
            "cat `ls`",
            "cat <(ls)",
            "cat 'unterminated",
            "ls |",
            "ls && && ls",
        ] {
            assert_eq!(read_kind(command), None, "{command}");
        }
    }

    #[test]

    fn display_only_shell_features_still_read() {
        // A variable or a glob changes *which* files are read, never that it is

        // reading — the cell may collapse; the permission check is another matter.

        assert_eq!(read_kind("grep \"$PATTERN\" src"), Some(ReadKind::Search));

        assert_eq!(read_kind("ls *.rs"), Some(ReadKind::List));

        assert_eq!(read_kind("cat src/{a,b}.rs"), Some(ReadKind::Read));
    }

    #[test]

    fn a_reading_program_with_a_writing_flag_is_no_read() {
        for command in [
            "find . -delete",
            "find . -name '*.tmp' -exec rm {} +",
            "find . -fprint out.txt",
            "fd -e tmp -x rm",
            "rg --pre ./decode.sh secret",
            "sort -o sorted.txt names.txt",
            "sort -uo sorted.txt names.txt",
            "sed -i 's/a/b/' notes.md",
            "tree -o tree.txt",
            "uniq names.txt deduped.txt",
            "awk '{ system(\"rm x\") }' f",
            "awk '{ print > \"out\" }' f",
            // A program the caller names runs: a hostname helper, a pager.
            "rg --hostname-bin=./helper foo",
            "rg --hostname-bin ./helper foo",
            "ag --pager=./helper foo",
            "ack --pager ./helper foo",
            "bat --pager=./helper notes.md",
            // A compiled magic file, a pager's log, bat's own cache.
            "file -C -m magic",
            "file -Cm magic",
            "file --compile -m magic",
            "less -o copy.txt notes.md",
            "less -Ocopy.txt notes.md",
            "less --log-file=copy.txt notes.md",
            "bat cache --build",
            // The writing flag inside a bundle, or attached to its value.
            "tree -aR -L 2",
            "tree -ao tree.txt",
            "fd -Hx rm",
            "fd -xrm",
            "fd -Xrm",
            // GNU getopt takes any unambiguous prefix of a long option.
            "sort --out=sorted.txt names.txt",
            "sort --outp=sorted.txt names.txt",
            "sort --compress-prog=./helper names.txt",
            "tree --output tree.txt",
        ] {
            assert_eq!(read_kind(command), None, "{command}");
        }
    }

    #[test]

    fn the_flags_beside_a_writing_one_still_read() {
        for (command, kind) in [
            ("rg --pre-glob '*.gz' foo", ReadKind::Search),
            ("fd -e rs", ReadKind::Search),
            ("fd -H -t f", ReadKind::Search),
            ("tree -L 2 -I node_modules", ReadKind::List),
            ("tree --dirsfirst", ReadKind::List),
            ("file -m magic f", ReadKind::Read),
            ("less -R notes.md", ReadKind::Read),
            ("bat --paging=never notes.md", ReadKind::Read),
            ("sort --check names.txt", ReadKind::Read),
            ("sort -rn names.txt", ReadKind::Read),
        ] {
            assert_eq!(read_kind(command), Some(kind), "{command}");
        }
    }

    #[test]

    fn every_line_of_a_multi_line_command_must_read() {
        assert_eq!(read_kind("ls src\ncat README.md"), Some(ReadKind::List));

        assert_eq!(read_kind("ls src\nrm README.md"), None);
    }
}
