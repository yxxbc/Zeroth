//! `git` 的只读子命令——agent 检查仓库时真正会用到的那些。
//!
//! 子命令必须是 `git` 的**第一个**词：放在它前面的全局选项（`git -c
//! core.pager=… log`、`git -C dir status`、`--exec-path`）直接拒绝，因为 `-c`
//! 能打开 git 自己会去跑的程序。
//!
//! 每张表都按标志名排序、扁平存放；判断逻辑在 [`read_only`]，不在表里。

use super::super::allowlist::{Flags, Rules, accepts};

use super::super::allowlist::Takes::{Count, Nothing, Word};

/// `git diff`：只列比较与统计类开关。`--output` 写文件，刻意缺席。
const DIFF: Flags = &[
    ("--abbrev", Count),
    ("--binary", Nothing),
    ("--break-rewrites", Nothing),
    ("--cached", Nothing),
    ("--check", Nothing),
    ("--color", Nothing),
    ("--color-words", Nothing),
    ("--diff-algorithm", Word),
    ("--diff-filter", Word),
    ("--dirstat", Nothing),
    ("--exit-code", Nothing),
    ("--find-copies", Nothing),
    ("--find-copies-harder", Nothing),
    ("--find-renames", Nothing),
    ("--full-index", Nothing),
    ("--function-context", Nothing),
    ("--histogram", Nothing),
    ("--ignore-all-space", Nothing),
    ("--ignore-blank-lines", Nothing),
    ("--ignore-space-at-eol", Nothing),
    ("--ignore-space-change", Nothing),
    ("--inter-hunk-context", Count),
    ("--irreversible-delete", Nothing),
    ("--minimal", Nothing),
    ("--name-only", Nothing),
    ("--name-status", Nothing),
    ("--no-color", Nothing),
    ("--no-ext-diff", Nothing),
    ("--no-index", Nothing),
    ("--no-renames", Nothing),
    ("--numstat", Nothing),
    ("--patch-with-stat", Nothing),
    ("--patience", Nothing),
    ("--pickaxe-all", Nothing),
    ("--pickaxe-regex", Nothing),
    ("--quiet", Nothing),
    ("--relative", Word),
    ("--shortstat", Nothing),
    ("--staged", Nothing),
    ("--stat", Nothing),
    ("--summary", Nothing),
    ("--unified", Count),
    ("--word-diff", Nothing),
    ("--word-diff-regex", Word),
    ("--ws-error-highlight", Word),
    ("-B", Nothing),
    ("-C", Nothing),
    ("-D", Nothing),
    ("-G", Word),
    ("-M", Nothing),
    ("-O", Word),
    ("-R", Nothing),
    ("-S", Word),
    ("-U", Count),
    ("-b", Nothing),
    ("-l", Nothing),
    ("-p", Nothing),
    ("-s", Nothing),
    ("-u", Nothing),
    ("-w", Nothing),
];

/// `git log`：历史浏览。`--output` 同样缺席。
const LOG: Flags = &[
    ("--abbrev-commit", Nothing),
    ("--after", Word),
    ("--all", Nothing),
    ("--ancestry-path", Nothing),
    ("--author", Word),
    ("--author-date-order", Nothing),
    ("--before", Word),
    ("--boundary", Nothing),
    ("--branches", Nothing),
    ("--cherry-mark", Nothing),
    ("--cherry-pick", Nothing),
    ("--color", Nothing),
    ("--committer", Word),
    ("--date", Word),
    ("--date-order", Nothing),
    ("--decorate", Nothing),
    ("--dense", Nothing),
    ("--diff-filter", Word),
    ("--first-parent", Nothing),
    ("--follow", Nothing),
    ("--format", Word),
    ("--full-history", Nothing),
    ("--graph", Nothing),
    ("--grep", Word),
    ("--left-right", Nothing),
    ("--max-age", Count),
    ("--max-count", Count),
    ("--merges", Nothing),
    ("--min-age", Count),
    ("--name-only", Nothing),
    ("--name-status", Nothing),
    ("--no-color", Nothing),
    ("--no-decorate", Nothing),
    ("--no-ext-diff", Nothing),
    ("--no-max-parents", Nothing),
    ("--no-merges", Nothing),
    ("--no-min-parents", Nothing),
    ("--no-patch", Nothing),
    ("--no-walk", Nothing),
    ("--numstat", Nothing),
    ("--oneline", Nothing),
    ("--patch", Nothing),
    ("--pickaxe-all", Nothing),
    ("--pickaxe-regex", Nothing),
    ("--pretty", Word),
    ("--relative-date", Nothing),
    ("--remotes", Nothing),
    ("--reverse", Nothing),
    ("--shortstat", Nothing),
    ("--simplify-merges", Nothing),
    ("--since", Word),
    ("--skip", Count),
    ("--source", Nothing),
    ("--sparse", Nothing),
    ("--stat", Nothing),
    ("--tags", Nothing),
    ("--topo-order", Nothing),
    ("--unified", Count),
    ("--until", Word),
    ("--walk-reflogs", Nothing),
    ("-G", Word),
    ("-S", Word),
    ("-U", Count),
    ("-n", Count),
    ("-p", Nothing),
    ("-s", Nothing),
];

/// `git show`：单个对象的展示。
const SHOW: Flags = &[
    ("--abbrev-commit", Nothing),
    ("--color", Nothing),
    ("--color-words", Nothing),
    ("--date", Word),
    ("--decorate", Nothing),
    ("--diff-filter", Word),
    ("--first-parent", Nothing),
    ("--format", Word),
    ("--graph", Nothing),
    ("--name-only", Nothing),
    ("--name-status", Nothing),
    ("--no-color", Nothing),
    ("--no-decorate", Nothing),
    ("--no-ext-diff", Nothing),
    ("--no-patch", Nothing),
    ("--numstat", Nothing),
    ("--oneline", Nothing),
    ("--patch", Nothing),
    ("--pretty", Word),
    ("--quiet", Nothing),
    ("--raw", Nothing),
    ("--relative-date", Nothing),
    ("--shortstat", Nothing),
    ("--stat", Nothing),
    ("--unified", Count),
    ("--word-diff", Nothing),
    ("--word-diff-regex", Word),
    ("-U", Count),
    ("-m", Nothing),
    ("-p", Nothing),
    ("-s", Nothing),
];

/// `git shortlog`：按作者汇总。
const SHORTLOG: Flags = &[
    ("--after", Word),
    ("--all", Nothing),
    ("--author", Word),
    ("--before", Word),
    ("--branches", Nothing),
    ("--committer", Nothing),
    ("--email", Nothing),
    ("--format", Word),
    ("--group", Word),
    ("--no-merges", Nothing),
    ("--numbered", Nothing),
    ("--remotes", Nothing),
    ("--since", Word),
    ("--summary", Nothing),
    ("--tags", Nothing),
    ("--until", Word),
    ("-c", Nothing),
    ("-e", Nothing),
    ("-n", Nothing),
    ("-s", Nothing),
];

/// `git reflog`：`expire`/`delete`/`exists` 由调用方另行拒绝。
const REFLOG: Flags = &[
    ("--after", Word),
    ("--all", Nothing),
    ("--author", Word),
    ("--before", Word),
    ("--branches", Nothing),
    ("--committer", Word),
    ("--date", Word),
    ("--decorate", Nothing),
    ("--graph", Nothing),
    ("--grep", Word),
    ("--max-count", Count),
    ("--no-decorate", Nothing),
    ("--oneline", Nothing),
    ("--relative-date", Nothing),
    ("--remotes", Nothing),
    ("--since", Word),
    ("--tags", Nothing),
    ("--until", Word),
    ("-n", Count),
];

/// `git stash list`。
const STASH_LIST: Flags = &[
    ("--all", Nothing),
    ("--branches", Nothing),
    ("--date", Word),
    ("--decorate", Nothing),
    ("--graph", Nothing),
    ("--max-count", Count),
    ("--no-decorate", Nothing),
    ("--oneline", Nothing),
    ("--relative-date", Nothing),
    ("--remotes", Nothing),
    ("--tags", Nothing),
    ("-n", Count),
];

/// `git stash show`：只展示，不弹出也不丢弃。
const STASH_SHOW: Flags = &[
    ("--abbrev", Count),
    ("--color", Nothing),
    ("--diff-filter", Word),
    ("--name-only", Nothing),
    ("--name-status", Nothing),
    ("--no-color", Nothing),
    ("--no-ext-diff", Nothing),
    ("--no-patch", Nothing),
    ("--numstat", Nothing),
    ("--patch", Nothing),
    ("--shortstat", Nothing),
    ("--stat", Nothing),
    ("--word-diff", Nothing),
    ("--word-diff-regex", Word),
    ("-p", Nothing),
    ("-s", Nothing),
];

/// `git status`。
const STATUS: Flags = &[
    ("--ahead-behind", Nothing),
    ("--branch", Nothing),
    ("--column", Nothing),
    ("--find-renames", Word),
    ("--ignore-submodules", Word),
    ("--ignored", Nothing),
    ("--long", Nothing),
    ("--no-ahead-behind", Nothing),
    ("--no-column", Nothing),
    ("--no-renames", Nothing),
    ("--porcelain", Nothing),
    ("--renames", Nothing),
    ("--short", Nothing),
    ("--untracked-files", Word),
    ("--verbose", Nothing),
    ("-M", Word),
    ("-b", Nothing),
    ("-s", Nothing),
    ("-u", Word),
    ("-v", Nothing),
];

/// `git blame`：只看归属。
const BLAME: Flags = &[
    ("--abbrev", Count),
    ("--color", Nothing),
    ("--date", Word),
    ("--ignore-rev", Word),
    ("--ignore-revs-file", Word),
    ("--incremental", Nothing),
    ("--line-porcelain", Nothing),
    ("--no-color", Nothing),
    ("--porcelain", Nothing),
    ("--root", Nothing),
    ("--score-debug", Nothing),
    ("--show-email", Nothing),
    ("--show-name", Nothing),
    ("--show-number", Nothing),
    ("--show-stats", Nothing),
    ("-C", Nothing),
    ("-L", Word),
    ("-M", Nothing),
    ("-e", Nothing),
    ("-f", Nothing),
    ("-l", Nothing),
    ("-n", Nothing),
    ("-p", Nothing),
    ("-s", Nothing),
    ("-t", Nothing),
    ("-w", Nothing),
];

/// `git ls-files`：`-x`/`--exclude` 只过滤，不删。
const LS_FILES: Flags = &[
    ("--abbrev", Count),
    ("--cached", Nothing),
    ("--debug", Nothing),
    ("--deleted", Nothing),
    ("--directory", Nothing),
    ("--eol", Nothing),
    ("--error-unmatch", Nothing),
    ("--exclude", Word),
    ("--exclude-from", Word),
    ("--exclude-per-directory", Word),
    ("--exclude-standard", Nothing),
    ("--full-name", Nothing),
    ("--ignored", Nothing),
    ("--killed", Nothing),
    ("--modified", Nothing),
    ("--no-empty-directory", Nothing),
    ("--others", Nothing),
    ("--recurse-submodules", Nothing),
    ("--stage", Nothing),
    ("--unmerged", Nothing),
    ("-X", Word),
    ("-c", Nothing),
    ("-d", Nothing),
    ("-f", Nothing),
    ("-i", Nothing),
    ("-k", Nothing),
    ("-m", Nothing),
    ("-o", Nothing),
    ("-s", Nothing),
    ("-t", Nothing),
    ("-u", Nothing),
    ("-v", Nothing),
    ("-x", Word),
    ("-z", Nothing),
];

/// `git config` 的读取分支只认 `--get`，由调用方先确认。
const CONFIG_GET: Flags = &[
    ("--bool", Nothing),
    ("--bool-or-int", Nothing),
    ("--default", Word),
    ("--expiry-date", Nothing),
    ("--global", Nothing),
    ("--int", Nothing),
    ("--local", Nothing),
    ("--name-only", Nothing),
    ("--null", Nothing),
    ("--path", Nothing),
    ("--show-origin", Nothing),
    ("--show-scope", Nothing),
    ("--system", Nothing),
    ("--type", Word),
    ("--worktree", Nothing),
    ("-z", Nothing),
];

/// `git merge-base`。
const MERGE_BASE: Flags = &[
    ("--all", Nothing),
    ("--fork-point", Nothing),
    ("--independent", Nothing),
    ("--is-ancestor", Nothing),
    ("--octopus", Nothing),
];

/// `git rev-parse`：解析引用。
const REV_PARSE: Flags = &[
    ("--abbrev-ref", Nothing),
    ("--absolute-git-dir", Nothing),
    ("--git-common-dir", Nothing),
    ("--git-dir", Nothing),
    ("--is-bare-repository", Nothing),
    ("--is-inside-git-dir", Nothing),
    ("--is-inside-work-tree", Nothing),
    ("--is-shallow-repository", Nothing),
    ("--path-prefix", Word),
    ("--quiet", Nothing),
    ("--short", Word),
    ("--show-cdup", Nothing),
    ("--show-prefix", Nothing),
    ("--show-superproject-working-tree", Nothing),
    ("--show-toplevel", Nothing),
    ("--symbolic", Nothing),
    ("--symbolic-full-name", Nothing),
    ("--verify", Nothing),
    ("-q", Nothing),
];

/// `git rev-list`：遍历提交。
const REV_LIST: Flags = &[
    ("--abbrev", Count),
    ("--abbrev-commit", Nothing),
    ("--after", Word),
    ("--all", Nothing),
    ("--ancestry-path", Nothing),
    ("--author", Word),
    ("--before", Word),
    ("--branches", Nothing),
    ("--committer", Word),
    ("--count", Nothing),
    ("--dense", Nothing),
    ("--first-parent", Nothing),
    ("--format", Word),
    ("--full-history", Nothing),
    ("--graph", Nothing),
    ("--grep", Word),
    ("--max-age", Count),
    ("--max-count", Count),
    ("--max-parents", Count),
    ("--merges", Nothing),
    ("--min-age", Count),
    ("--min-parents", Count),
    ("--no-max-parents", Nothing),
    ("--no-merges", Nothing),
    ("--no-min-parents", Nothing),
    ("--oneline", Nothing),
    ("--pretty", Word),
    ("--remotes", Nothing),
    ("--reverse", Nothing),
    ("--since", Word),
    ("--skip", Count),
    ("--source", Nothing),
    ("--sparse", Nothing),
    ("--tags", Nothing),
    ("--until", Word),
    ("--walk-reflogs", Nothing),
    ("-n", Count),
];

/// `git describe`。
const DESCRIBE: Flags = &[
    ("--abbrev", Count),
    ("--always", Nothing),
    ("--broken", Nothing),
    ("--candidates", Count),
    ("--contains", Nothing),
    ("--dirty", Nothing),
    ("--exact-match", Nothing),
    ("--exclude", Word),
    ("--first-match", Nothing),
    ("--long", Nothing),
    ("--match", Word),
    ("--tags", Nothing),
];

/// `git cat-file`：只读出对象内容。
const CAT_FILE: Flags = &[
    ("--allow-undetermined-type", Nothing),
    ("--batch-check", Nothing),
    ("-e", Nothing),
    ("-p", Nothing),
    ("-s", Nothing),
    ("-t", Nothing),
];

/// `git for-each-ref`。
const FOR_EACH_REF: Flags = &[
    ("--contains", Word),
    ("--count", Count),
    ("--format", Word),
    ("--merged", Word),
    ("--no-contains", Word),
    ("--no-merged", Word),
    ("--points-at", Word),
    ("--sort", Word),
];

/// `git grep`：在历史里搜索。
const GREP: Flags = &[
    ("--after-context", Count),
    ("--and", Nothing),
    ("--basic-regexp", Nothing),
    ("--before-context", Count),
    ("--break", Nothing),
    ("--cached", Nothing),
    ("--color", Nothing),
    ("--context", Count),
    ("--count", Nothing),
    ("--extended-regexp", Nothing),
    ("--files-with-matches", Nothing),
    ("--files-without-match", Nothing),
    ("--fixed-strings", Nothing),
    ("--full-name", Nothing),
    ("--heading", Nothing),
    ("--ignore-case", Nothing),
    ("--invert-match", Nothing),
    ("--line-number", Nothing),
    ("--max-depth", Count),
    ("--no-color", Nothing),
    ("--no-index", Nothing),
    ("--not", Nothing),
    ("--only-matching", Nothing),
    ("--or", Nothing),
    ("--perl-regexp", Nothing),
    ("--quiet", Nothing),
    ("--recurse-submodules", Nothing),
    ("--threads", Count),
    ("--untracked", Nothing),
    ("--word-regexp", Nothing),
    ("-A", Count),
    ("-B", Count),
    ("-C", Count),
    ("-E", Nothing),
    ("-F", Nothing),
    ("-G", Nothing),
    ("-H", Nothing),
    ("-L", Nothing),
    ("-P", Nothing),
    ("-c", Nothing),
    ("-e", Word),
    ("-h", Nothing),
    ("-i", Nothing),
    ("-l", Nothing),
    ("-n", Nothing),
    ("-o", Nothing),
    ("-q", Nothing),
    ("-v", Nothing),
    ("-w", Nothing),
];

/// `git worktree list`。
const WORKTREE_LIST: Flags = &[
    ("--expire", Word),
    ("--porcelain", Nothing),
    ("--verbose", Nothing),
    ("-v", Nothing),
];

/// `git tag`：不带位置词才列标签，由调用方另行判定。
const TAG: Flags = &[
    ("--column", Nothing),
    ("--contains", Word),
    ("--format", Word),
    ("--ignore-case", Nothing),
    ("--list", Nothing),
    ("--merged", Word),
    ("--no-column", Nothing),
    ("--no-contains", Word),
    ("--no-merged", Word),
    ("--points-at", Word),
    ("--sort", Word),
    ("-i", Nothing),
    ("-l", Nothing),
    ("-n", Count),
];

/// `git branch`：同上，靠调用方区分“列”与“建”。
const BRANCH: Flags = &[
    ("--abbrev", Count),
    ("--all", Nothing),
    ("--color", Nothing),
    ("--column", Nothing),
    ("--contains", Word),
    ("--ignore-case", Nothing),
    ("--list", Nothing),
    ("--merged", Nothing),
    ("--no-abbrev", Nothing),
    ("--no-color", Nothing),
    ("--no-column", Nothing),
    ("--no-contains", Word),
    ("--no-merged", Nothing),
    ("--points-at", Word),
    ("--remotes", Nothing),
    ("--show-current", Nothing),
    ("--sort", Word),
    ("--verbose", Nothing),
    ("-a", Nothing),
    ("-i", Nothing),
    ("-l", Nothing),
    ("-r", Nothing),
    ("-v", Nothing),
    ("-vv", Nothing),
];

/// `git {args}` 是否只读。`args[0]` 是子命令。
pub(crate) fn read_only(args: &[String]) -> bool {
    let Some((sub, rest)) = args.split_first() else {
        return false;
    };
    let plain = Rules::default();
    // 把数字直接粘在短开关后面的两种写法：`-U0`、`-n5`，以及 `-5`。
    let numbered = Rules {
        attached_numbers: &['U', 'n'],
        dash_number: true,
        ..Rules::default()
    };
    // 只允许 `-U0`，不允许裸 `-5`。
    let unified = Rules {
        attached_numbers: &['U'],
        ..Rules::default()
    };
    // `git grep -A3` 这类上下文开关也能粘连。
    let contexts = Rules {
        attached_numbers: &['A', 'B', 'C'],
        ..Rules::default()
    };
    match sub.as_str() {
        "--version" => rest.is_empty(),
        "status" => accepts(rest, STATUS, plain),
        "log" => accepts(rest, LOG, numbered),
        "diff" => accepts(rest, DIFF, unified),
        "show" => accepts(rest, SHOW, numbered),
        "shortlog" => accepts(rest, SHORTLOG, plain),
        // `git reflog expire|delete|exists` 会改写 reflog。
        "reflog" => {
            accepts(rest, REFLOG, numbered)
                && !first_positional(rest)
                    .is_some_and(|word| matches!(word, "expire" | "delete" | "exists"))
        }
        "stash" => match rest.split_first() {
            Some((what, rest)) if what == "list" => accepts(rest, STASH_LIST, numbered),
            Some((what, rest)) if what == "show" => accepts(rest, STASH_SHOW, plain),
            _ => false,
        },
        "blame" => accepts(rest, BLAME, plain),
        "ls-files" => accepts(rest, LS_FILES, plain),
        // 只有写成字面量 `git config --get …` 才是读。
        "config" => match rest.split_first() {
            Some((get, rest)) if get == "--get" => accepts(rest, CONFIG_GET, plain),
            _ => false,
        },
        "remote" => remote(rest),
        "merge-base" => accepts(rest, MERGE_BASE, plain),
        "rev-parse" => accepts(rest, REV_PARSE, plain),
        "rev-list" => accepts(rest, REV_LIST, numbered),
        "describe" => accepts(rest, DESCRIBE, plain),
        "cat-file" => accepts(rest, CAT_FILE, plain),
        "for-each-ref" => accepts(rest, FOR_EACH_REF, plain),
        "grep" => accepts(rest, GREP, contexts),
        "worktree" => match rest.split_first() {
            Some((what, rest)) if what == "list" => accepts(rest, WORKTREE_LIST, plain),
            _ => false,
        },
        // 不带 `-l` 又给位置词的 `tag` 是在**创建**标签。
        "tag" => accepts(rest, TAG, plain) && (positionals(rest).is_empty() || lists(rest)),
        "branch" => branch(rest),
        _ => false,
    }
}

/// `git branch` 默认是列；位置词只有在被 `-l`/`--list` 当图案、或被
/// `--merged`/`--no-merged` 当提交时才算读。`--abbrev` 必须带 `=`：拆开写，
/// 那个数字会被读成要创建的分支名。
fn branch(rest: &[String]) -> bool {
    if !accepts(rest, BRANCH, Rules::default()) || rest.iter().any(|word| word == "--abbrev") {
        return false;
    }
    if lists(rest) {
        return true;
    }
    let mut previous: Option<&str> = None;
    for word in rest {
        if word == "--" {
            return false;
        }
        let takes_value = matches!(
            previous,
            Some("--contains" | "--no-contains" | "--points-at" | "--sort")
        );
        let merges = matches!(previous, Some("--merged" | "--no-merged"));
        if !word.starts_with('-') && !takes_value && !merges {
            return false;
        }
        previous = Some(word);
    }
    true
}

/// `git remote -v`/`--verbose`，或者 `git remote show NAME` 加一个 `-n`。
fn remote(rest: &[String]) -> bool {
    match rest.split_first() {
        None => true,
        Some((show, rest)) if show == "show" => {
            let names: Vec<&String> = rest.iter().filter(|word| *word != "-n").collect();
            names.len() == 1
                && names[0]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        }
        Some(_) => rest.iter().all(|word| word == "-v" || word == "--verbose"),
    }
}

/// 这些词是在要一份清单：`-l`、`--list`，或者含 `l` 的短开关串。
fn lists(words: &[String]) -> bool {
    words.iter().any(|word| {
        word == "--list" || (word.starts_with('-') && !word.starts_with("--") && word.contains('l'))
    })
}

/// 所有不以 `-` 开头的词——大致如此：取值标志的参数也会被数进来，而这只可能让
/// 一次列出看起来像一次创建，方向是安全的。
fn positionals(words: &[String]) -> Vec<&String> {
    words.iter().filter(|word| !word.starts_with('-')).collect()
}

/// 第一个不以 `-` 开头的词。
fn first_positional(words: &[String]) -> Option<&str> {
    words
        .iter()
        .map(String::as_str)
        .find(|word| !word.starts_with('-'))
}
