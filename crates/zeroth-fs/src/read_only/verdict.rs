//! 权限用的只读判定：这条命令是否**可证明**只读，auto 模式可以不经分类器直接跑
//! （`docs/state/permissions.md`）。
//!
//! 严格：词法器（[`super::lex`]）看不穿的每种 shell 结构都直接拒绝，每个程序都
//! 必须在白名单里，且只允许它那张表列出的标志（[`super::allowlist`]）。漏判的
//! 代价是多重一次分类器；绝不允许没问过就跑起一次写。
//!
//! 与 [`super::classify`] 分开是刻意的：那条路径只影响折叠卡片怎么写，这条路径
//! 决定能不能执行。改展示文案时不该有任何机会碰到权限判定。

use super::allowlist::git;
use super::allowlist::{self, Rules};
use super::lex::{Segment, parse};
use super::shared::{FIND_WRITES, uniq_positionals};

/// The most simple commands one line may chain and still be judged.
const MAX_SEGMENTS: usize = 50;

/// Programs that are read-only with any words at all (Claude Code's
/// `makeRegexForSafeCommand` list): none of them has a flag that writes a
/// file or runs a program, and the shell constructs that could (a redirect,
/// a substitution) are refused before the words are read.
const ANY_ARGS: &[&str] = &[
    "cal", "uptime", "cat", "head", "tail", "wc", "stat", "strings", "hexdump", "od", "nl", "id",
    "uname", "free", "df", "du", "locale", "groups", "nproc", "basename", "dirname", "realpath",
    "cut", "paste", "tr", "column", "tac", "rev", "fold", "expand", "unexpand", "fmt", "comm",
    "cmp", "numfmt", "readlink", "diff", "true", "false", "sleep", "which", "type", "expr", "test",
    "getconf", "seq", "tsort", "pr", "ls", "echo",
];

/// Whether `command` provably only reads — every simple command an
/// allowlisted program with flags its table names, and no shell construct
/// the words cannot vouch for (a redirect to a file, a variable, a glob, a
/// substitution, a background job, a comment, a line break). The fast path
/// auto mode takes before its classifier (`docs/state/permissions.md`).
#[must_use]
pub fn is_read_only(command: &str) -> bool {
    let Some(parsed) = parse(command) else {
        return false;
    };
    if parsed.hazards.any() || parsed.segments.is_empty() || parsed.segments.len() > MAX_SEGMENTS {
        return false;
    }
    // Another process's environment holds its secrets.
    if command.contains("/proc/") && command.contains("environ") {
        return false;
    }
    // A `cd` moves a `git` call into a repository the words do not name —
    // one whose config may run a program on any git command.
    let programs: Vec<&str> = parsed
        .segments
        .iter()
        .filter_map(Segment::program)
        .collect();
    if programs.contains(&"cd") && programs.contains(&"git") {
        return false;
    }
    parsed.segments.iter().all(segment_read_only)
}

/// One simple command's verdict.
fn segment_read_only(segment: &Segment) -> bool {
    let Some(program) = segment.program() else {
        return false;
    };
    let args = segment.args();
    let plain = Rules::default();
    match program {
        program if ANY_ARGS.contains(&program) => true,
        "pwd" | "whoami" => args.is_empty(),
        "cd" => args.len() <= 1,
        "node" => matches!(args, [only] if only == "-v" || only == "--version"),
        "python" | "python3" => matches!(args, [only] if only == "--version"),
        // `uniq INPUT OUTPUT` writes; read-only it filters its stdin.
        "uniq" => uniq_positionals(args) == 0,
        "find" => !args.iter().any(|word| FIND_WRITES.contains(&word.as_str())),
        "jq" => !args.iter().any(|word| {
            matches!(
                word.as_str(),
                "-f" | "--from-file"
                    | "--rawfile"
                    | "--slurpfile"
                    | "--run-tests"
                    | "-L"
                    | "--library-path"
            ) || word
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|token| token == "env")
                || word.contains("system(")
        }),
        "grep" | "egrep" | "fgrep" => allowlist::accepts(
            args,
            allowlist::GREP,
            Rules {
                attached_numbers: allowlist::GREP_ATTACHED,
                ..plain
            },
        ),
        "rg" => allowlist::accepts(
            args,
            allowlist::RG,
            Rules {
                attached_numbers: allowlist::GREP_ATTACHED,
                ..plain
            },
        ),
        "fd" | "fdfind" => allowlist::accepts(args, allowlist::FD, plain),
        "tree" => allowlist::accepts(args, allowlist::TREE, plain),
        "sort" => allowlist::accepts(args, allowlist::SORT, plain),
        "file" => allowlist::accepts(args, allowlist::FILE, plain),
        "sha256sum" | "sha1sum" | "md5sum" => allowlist::accepts(args, allowlist::CHECKSUM, plain),
        // BSD `ps e` prints every process's environment.
        "ps" => {
            allowlist::accepts(args, allowlist::PS, plain)
                && !args.iter().any(|word| {
                    !word.starts_with('-')
                        && word.chars().all(|c| c.is_ascii_alphabetic())
                        && word.contains('e')
                })
        }
        // A dashless word that is not `+FORMAT` sets the clock.
        "date" => {
            allowlist::accepts(args, allowlist::DATE, plain) && date_positionals_are_formats(args)
        }
        "hostname" => {
            allowlist::accepts(args, allowlist::HOSTNAME, plain)
                && args.iter().all(|word| word.starts_with('-'))
        }
        "base64" => allowlist::accepts(
            args,
            allowlist::BASE64,
            Rules {
                double_dash_is_a_word: true,
                ..plain
            },
        ),
        "pgrep" => allowlist::accepts(args, allowlist::PGREP, plain),
        "xargs" => allowlist::xargs(args),
        "sed" => allowlist::sed(args),
        "git" => git::read_only(args),
        _ => false,
    }
}

/// Every positional `date` word is a `+FORMAT` (the values of its
/// value-taking flags aside).
fn date_positionals_are_formats(args: &[String]) -> bool {
    let mut skip = false;
    for word in args {
        if skip {
            skip = false;
            continue;
        }
        if matches!(
            word.as_str(),
            "-d" | "--date" | "-r" | "--reference" | "--iso-8601" | "--rfc-3339"
        ) {
            skip = true;
            continue;
        }
        if !word.starts_with('-') && !word.starts_with('+') {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    // 两处跨层断言：这几条命令的“读”分类与“可证明只读”判定的对照。
    use super::super::classify::{ReadKind, read_kind};

    // ===== is_read_only: provably only reads, so auto mode needs no classifier =====

    #[test]

    fn everyday_inspection_commands_are_read_only() {
        for command in [
            "ls -la",
            "ls",
            "cat README.md",
            "head -n 50 src/main.rs",
            "tail -n 20 server.log",
            "wc -l src/lib.rs",
            "grep -rn \"fn main\" src",
            "grep -A20 -n render src/ui/live.rs",
            // Quoting is resolved, so a single-quoted `$` is a character the

            // pattern matches, never an expansion (the reference refuses any `$`

            // because its parser cannot tell).
            "grep -n 'end$' notes.md",
            "rg -n foo",
            "rg --files",
            "find . -name '*.rs' -type f",
            "fd -e rs",
            "tree -L 2",
            "du -sh .",
            "stat Cargo.toml",
            "file logo.png",
            "diff a.txt b.txt",
            "sed -n '1,40p' src/app.rs",
            "sed -n '5p' notes.md",
            "jq '.name' package.json",
            "which cargo",
            "pwd",
            "echo hello && ls",
            "cd src && ls",
            "cd src",
            "ls 2>/dev/null",
            "grep foo notes.md 2>&1",
            "cat names.txt | sort | uniq -c",
            "find . -name '*.rs' | xargs grep -n todo",
            "ps aux",
            "date +%s",
            "sha256sum Cargo.lock",
            "sort -n -k 2 data.txt",
            "uniq -c",
            "base64 -d blob.txt",
            "pgrep -f node",
            "node --version",
            "python3 --version",
            "grep -rn foo src",
            "cat README.md | head -20",
            "git log --oneline",
        ] {
            assert!(is_read_only(command), "{command}");
        }
    }

    #[test]

    fn git_inspection_subcommands_are_read_only() {
        for command in [
            "git status",
            "git status --short",
            "git log --oneline -10",
            "git log -n 5 --stat",
            "git diff",
            "git diff HEAD~1 --stat",
            "git diff --cached -U0",
            "git show HEAD",
            "git branch -a",
            "git branch --show-current",
            "git branch -vv",
            "git tag -l",
            "git rev-parse --show-toplevel",
            "git ls-files",
            "git blame -L 10,20 src/main.rs",
            "git grep -n todo",
            "git remote -v",
            "git stash list",
            "git describe --tags",
            "git config --get user.email",
            "git log --oneline | head -5",
        ] {
            assert!(is_read_only(command), "{command}");
        }
    }

    #[test]

    fn a_command_that_changes_anything_is_not_read_only() {
        for command in [
            "rm -rf /tmp/scratch",
            "mkdir build",
            "touch notes.md",
            "cp a b",
            "mv a b",
            "python3 about.py",
            "curl https://example.com",
            "npm install",
            "git push",
            "git commit -m wip",
            "git checkout main",
            "git branch new-feature",
            "git branch -D old",
            "git tag v1.0",
            "git stash",
            "tee out.txt",
            "printf 'x\\n'",
            "awk '{print}' notes.md",
            "less notes.md",
            "xargs rm",
            "find . | xargs cat",
        ] {
            assert!(!is_read_only(command), "{command}");
        }
    }

    #[test]

    fn a_reading_program_given_a_writing_flag_is_not_read_only() {
        for command in [
            "find . -delete",
            "find . -exec cat {} +",
            "find . -execdir ls ;",
            "find . -fprint out.txt",
            "sort -o out.txt names.txt",
            "sed -i 's/a/b/' notes.md",
            "sed 's/a/b/' notes.md",
            "sed -n '/fn/p' main.rs",
            "sed -n '1,5p;w out' main.rs",
            "tree -o tree.txt",
            "fd -x rm",
            "rg --pre ./decode.sh secret",
            "uniq names.txt out.txt",
            "jq -f prog.jq data.json",
            "jq 'env' data.json",
            "date 0101120030",
            "ps auxe",
            "git diff --output=patch.diff",
            "git log --format=%H --output=x",
            "git grep -O vim todo",
            "git branch --abbrev 5",
        ] {
            assert!(!is_read_only(command), "{command}");
        }
    }

    #[test]

    fn shell_constructs_the_check_cannot_see_through_are_not_read_only() {
        for command in [
            "ls > out.txt",
            "cat notes.md >> log.txt",
            "cat < notes.md",
            "echo $HOME",
            "cat $(ls)",
            "cat `ls`",
            "grep \"end$HOME\" notes.md",
            "ls *.rs",
            "cat src/{a,b}.rs",
            "ls &",
            "(ls)",
            "ls; rm notes.md",
            "ls\nrm notes.md",
            "ls # just looking",
            "cat a\\;b",
            "FOO=1 ls",
            "sudo ls",
            "timeout 5 cat notes.md",
            "cat 'unterminated",
            "cd /repo && git status",
            "git -C other status",
            "git -c core.pager=less log",
            "cat /proc/1/environ",
            "cat <<EOF\nhi\nEOF",
            "",
            "git",
        ] {
            assert!(!is_read_only(command), "{command:?}");
        }
    }

    #[test]

    fn a_flag_needing_a_value_must_get_one() {
        assert!(is_read_only("grep -e foo notes.md"));

        assert!(
            !is_read_only("grep -e"),
            "a trailing value flag has nothing to read"
        );

        assert!(
            !is_read_only("grep -m x notes.md"),
            "a number flag must get a number"
        );

        assert!(
            !is_read_only("grep -e -v notes.md"),
            "a value that is itself a flag is refused"
        );

        assert!(is_read_only("git log --since=yesterday"));

        assert!(
            !is_read_only("git status --porcelain=v2"),
            "a flag that takes no value refuses one"
        );
    }

    #[test]

    fn a_bundle_of_short_flags_must_be_all_plain_flags() {
        assert!(is_read_only("grep -rni todo src"));

        assert!(is_read_only("ls -lahR"));

        assert!(
            !is_read_only("grep -rf patterns.txt src"),
            "a value-taking flag inside a bundle is refused"
        );

        assert!(
            !is_read_only("grep -rQ todo src"),
            "an unknown flag is refused"
        );
    }

    #[test]

    fn a_double_dash_ends_the_flags() {
        assert!(is_read_only("grep -n -- -v notes.md"));

        assert!(is_read_only("git log -- src/main.rs"));
    }

    #[test]

    fn a_quoted_flag_is_still_the_flag_it_spells() {
        assert!(!is_read_only("sort \"-o\" out.txt names.txt"));

        assert!(!is_read_only("find . ''-delete"));
    }

    #[test]

    fn redirect_edges_are_judged_by_their_target() {
        for command in [
            "echo a2>out.txt",
            "ls 2>&1 >out.txt",
            "ls >/dev/nullo",
            "ls 3>/dev/null",
            "cat notes.md | tee copy.md",
            "ls >| out.txt",
            "cat <<< text",
        ] {
            assert!(!is_read_only(command), "{command}");
        }

        assert!(is_read_only("ls missing 2>/dev/null"));

        assert!(is_read_only("ls missing >/dev/null 2>&1"));

        assert!(is_read_only("ls missing &>/dev/null"));
    }

    #[test]

    fn what_a_reader_cannot_see_is_refused() {
        for command in [
            "ls -la \\\n",
            "ls\u{00A0}-la",
            "ls\u{0007}",
            "\"ls -la\"",
            "ls\u{200B}; rm x",
        ] {
            assert!(!is_read_only(command), "{command:?}");
        }
    }

    #[test]

    fn finds_grouping_parens_are_only_words() {
        assert!(is_read_only(
            "find . \\( -name '*.rs' -o -name '*.toml' \\) -type f"
        ));

        assert_eq!(
            read_kind("find . \\( -name '*.rs' -o -name '*.toml' \\)"),
            Some(ReadKind::Search)
        );
    }

    #[test]

    fn git_edges_follow_the_subcommand_rules() {
        for command in [
            "git log --oneline -n5",
            "git diff -U3 HEAD",
            "git branch --merged main",
            "git branch --contains abc123",
            "git tag -l 'v*'",
            "git stash show -p",
            "git remote show origin",
            "git --version",
        ] {
            assert!(is_read_only(command), "{command}");
        }

        for command in [
            "git reflog expire --all",
            "git remote add origin https://example.com/x.git",
            "git stash pop",
            "git config user.name me",
            "git worktree add ../x",
            "git branch -m old new",
            "git log --exec-path=/tmp",
        ] {
            assert!(!is_read_only(command), "{command}");
        }
    }

    #[test]

    fn xargs_hands_only_to_reading_targets() {
        assert!(is_read_only("find . -name '*.md' | xargs -0 grep -l todo"));

        assert!(is_read_only("ls | xargs -I {} echo {}"));

        assert!(is_read_only("ls | xargs wc -l"));

        for command in [
            "ls | xargs -I {} cat {}",
            "ls | xargs -I x echo x",
            "ls | xargs -i echo",
            "ls | xargs sh -c 'rm $0'",
            "ls | xargs grep --pre ./run.sh x",
        ] {
            assert!(!is_read_only(command), "{command}");
        }
    }

    #[test]

    fn a_line_break_after_a_join_only_continues_the_command() {
        assert_eq!(
            read_kind("ls src &&\n  cat README.md"),
            Some(ReadKind::List)
        );

        assert!(
            !is_read_only("ls src &&\n  cat README.md"),
            "any line break refuses the strict check"
        );
    }
}
