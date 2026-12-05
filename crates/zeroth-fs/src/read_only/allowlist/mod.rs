//! 各程序的**标志白名单**——只放数据，不放判定。
//!
//! [`super::super::verdict`] 拿这里的表判断一条命令是否可证明只读：表里认得的
//! 程序，只允许它那一行列出的标志；没列的标志、该取值却没给的标志、挤在短开关
//! 串里取值标志（`-rf patterns`）一律拒绝。于是没人列过的写标志（`sort -o`、
//! `tree -o`、`rg --pre`）不可能冒充“不认识的开关”混进来。
//!
//! 每张表都是按标志名排好序的扁平切片，查表走二分；键是事实（`grep -A` 收一个
//! 数字），注释只写一件事：哪些开关**刻意缺席**、为什么。

/// 一个标志后面要吃什么。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Takes {
    /// 不吃东西——纯开关。写成 `=值` 会被拒。
    Nothing,
    /// 一个整数。
    Count,
    /// 一个不是标志的词。
    Word,
    /// 单个字符。
    Letter,
}

pub(super) mod git;

/// 一张扁平的标志表，按标志名升序。
pub(super) type Flags = &'static [(&'static str, Takes)];

/// 一张表之外，短开关怎么读。
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Rules {
    /// `--` 结束标志（多数程序）；为 `false` 时它只是普通词（`base64`）。
    pub(super) double_dash_is_a_word: bool,
    /// 允许把数字直接粘在后面的短开关：`grep -A20`、`git diff -U0`。
    pub(super) attached_numbers: &'static [char],
    /// `git log -5`：一个短横加数字等于 `-n 5`。
    pub(super) dash_number: bool,
}

use Takes::{Count, Letter, Nothing, Word};

/// 在表里查一个标志；表已排序，二分。
fn takes_of(flags: Flags, flag: &str) -> Option<Takes> {
    flags
        .binary_search_by(|(name, _)| (*name).cmp(flag))
        .ok()
        .map(|at| flags[at].1)
}

/// 一个值是否符合这个标志的要求。本身以 `-` 开头的值，就是表里没见过的标志。
fn value_ok(takes: Takes, value: &str) -> bool {
    match takes {
        Nothing => false,
        Count => !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()),
        Word => !value.starts_with('-'),
        Letter => value.chars().count() == 1,
    }
}

/// 每个词都要对得上表：位置词一律放行（它们只被**读**，不会被**跑**），每个
/// 标志必须是表里有的，且带着它该带的参数。
pub(super) fn accepts(args: &[String], flags: Flags, rules: Rules) -> bool {
    let mut at = 0;
    while let Some(word) = args.get(at) {
        // `--` 之后全是位置词，不必再看。
        if word == "--" && !rules.double_dash_is_a_word {
            return true;
        }
        let extra = if is_long(word) {
            match long_at(word, args.get(at + 1), flags) {
                Some(extra) => extra,
                None => return false,
            }
        } else if word.len() > 1 && word.starts_with('-') {
            match short_at(word, args.get(at + 1), flags, rules) {
                Some(extra) => extra,
                None => return false,
            }
        } else {
            0
        };
        at += 1 + extra;
    }
    true
}

/// `--名字` 或 `--名字=值`，且不是光秃秃的 `--`。
fn is_long(word: &str) -> bool {
    word.len() > 2 && word.starts_with("--")
}

/// 读一个长标志：返回它从后面吃掉了几个词（0 或 1），`None` 表示拒绝。
fn long_at(word: &str, next: Option<&String>, flags: Flags) -> Option<usize> {
    let body = word.strip_prefix("--")?;
    let (name, inline) = match body.split_once('=') {
        Some((name, value)) => (format!("--{name}"), Some(value)),
        None => (word.to_string(), None),
    };
    let takes = takes_of(flags, &name)?;
    match (takes, inline) {
        // 纯开关写成 `=值` 就是伪造。
        (Nothing, Some(_)) => None,
        (Nothing, None) => Some(0),
        (takes, Some(value)) => value_ok(takes, value).then_some(0),
        (takes, None) => value_ok(takes, next?.as_str()).then_some(1),
    }
}

/// 读一个短标志词：整词命中的（`-A`）按表取参数，否则只能是一串纯开关
/// （`-rni`），或者带粘连数字的那一个（`-A20`）。
fn short_at(word: &str, next: Option<&String>, flags: Flags, rules: Rules) -> Option<usize> {
    match takes_of(flags, word) {
        Some(Nothing) => Some(0),
        Some(takes) => value_ok(takes, next?.as_str()).then_some(1),
        None => bundle_ok(word, flags, rules).then_some(0),
    }
}

/// 表里没有整词条目的短标志词：`-5`（`git log`）、粘连数字（`-A20`），或者一串
/// 全是“不吃东西”的开关（`-rni`）。
fn bundle_ok(word: &str, flags: Flags, rules: Rules) -> bool {
    let letters = &word[1..];
    fn all_digits(text: &str) -> bool {
        !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
    }
    if rules.dash_number && all_digits(letters) {
        return true;
    }
    let mut chars = letters.chars();
    if let Some(first) = chars.next()
        && rules.attached_numbers.contains(&first)
        && all_digits(chars.as_str())
    {
        return true;
    }
    letters
        .chars()
        .all(|letter| takes_of(flags, &format!("-{letter}")) == Some(Nothing))
}

/// `grep`/`egrep`/`fgrep`：只列搜索相关的开关。`-o` 之外的写标志一个都没有，`--include` 之类的值由 `Word` 兜住。
pub(super) const GREP: Flags = &[
    ("--after-context", Count),
    ("--basic-regexp", Nothing),
    ("--before-context", Count),
    ("--binary", Nothing),
    ("--binary-files", Word),
    ("--byte-offset", Nothing),
    ("--color", Word),
    ("--colour", Word),
    ("--context", Count),
    ("--count", Nothing),
    ("--dereference-recursive", Nothing),
    ("--devices", Word),
    ("--directories", Word),
    ("--exclude", Word),
    ("--exclude-dir", Word),
    ("--exclude-from", Word),
    ("--extended-regexp", Nothing),
    ("--file", Word),
    ("--files-with-matches", Nothing),
    ("--files-without-match", Nothing),
    ("--fixed-strings", Nothing),
    ("--group-separator", Word),
    ("--help", Nothing),
    ("--ignore-case", Nothing),
    ("--include", Word),
    ("--initial-tab", Nothing),
    ("--invert-match", Nothing),
    ("--label", Word),
    ("--line-buffered", Nothing),
    ("--line-number", Nothing),
    ("--line-regexp", Nothing),
    ("--max-count", Count),
    ("--no-filename", Nothing),
    ("--no-group-separator", Nothing),
    ("--no-ignore-case", Nothing),
    ("--no-messages", Nothing),
    ("--null", Nothing),
    ("--null-data", Nothing),
    ("--only-matching", Nothing),
    ("--perl-regexp", Nothing),
    ("--quiet", Nothing),
    ("--recursive", Nothing),
    ("--regexp", Word),
    ("--silent", Nothing),
    ("--text", Nothing),
    ("--version", Nothing),
    ("--with-filename", Nothing),
    ("--word-regexp", Nothing),
    ("-A", Count),
    ("-B", Count),
    ("-C", Count),
    ("-D", Word),
    ("-E", Nothing),
    ("-F", Nothing),
    ("-G", Nothing),
    ("-H", Nothing),
    ("-L", Nothing),
    ("-P", Nothing),
    ("-R", Nothing),
    ("-T", Nothing),
    ("-U", Nothing),
    ("-V", Nothing),
    ("-Z", Nothing),
    ("-a", Nothing),
    ("-b", Nothing),
    ("-c", Nothing),
    ("-d", Word),
    ("-e", Word),
    ("-f", Word),
    ("-h", Nothing),
    ("-i", Nothing),
    ("-l", Nothing),
    ("-m", Count),
    ("-n", Nothing),
    ("-o", Nothing),
    ("-q", Nothing),
    ("-r", Nothing),
    ("-s", Nothing),
    ("-u", Nothing),
    ("-v", Nothing),
    ("-w", Nothing),
    ("-x", Nothing),
    ("-z", Nothing),
];

/// `rg`：ripgrep 的开关。`--pre`（执行外部命令）刻意缺席——它会跑程序。
pub(super) const RG: Flags = &[
    ("--after-context", Count),
    ("--before-context", Count),
    ("--case-sensitive", Nothing),
    ("--color", Word),
    ("--column", Nothing),
    ("--context", Count),
    ("--count", Nothing),
    ("--count-matches", Nothing),
    ("--debug", Nothing),
    ("--file", Word),
    ("--files", Nothing),
    ("--files-with-matches", Nothing),
    ("--files-without-match", Nothing),
    ("--fixed-strings", Nothing),
    ("--follow", Nothing),
    ("--glob", Word),
    ("--heading", Nothing),
    ("--help", Nothing),
    ("--hidden", Nothing),
    ("--iglob", Word),
    ("--ignore-case", Nothing),
    ("--invert-match", Nothing),
    ("--json", Nothing),
    ("--line-number", Nothing),
    ("--line-regexp", Nothing),
    ("--max-count", Count),
    ("--max-depth", Count),
    ("--maxdepth", Count),
    ("--multiline", Nothing),
    ("--multiline-dotall", Nothing),
    ("--no-filename", Nothing),
    ("--no-heading", Nothing),
    ("--no-ignore", Nothing),
    ("--no-ignore-vcs", Nothing),
    ("--no-line-number", Nothing),
    ("--no-messages", Nothing),
    ("--only-matching", Nothing),
    ("--pcre2", Nothing),
    ("--quiet", Nothing),
    ("--regexp", Word),
    ("--search-zip", Nothing),
    ("--smart-case", Nothing),
    ("--sort", Word),
    ("--sortr", Word),
    ("--stats", Nothing),
    ("--text", Nothing),
    ("--trim", Nothing),
    ("--type", Word),
    ("--type-list", Nothing),
    ("--type-not", Word),
    ("--unrestricted", Nothing),
    ("--version", Nothing),
    ("--vimgrep", Nothing),
    ("--with-filename", Nothing),
    ("--word-regexp", Nothing),
    ("-.", Nothing),
    ("-A", Count),
    ("-B", Count),
    ("-C", Count),
    ("-F", Nothing),
    ("-H", Nothing),
    ("-L", Nothing),
    ("-N", Nothing),
    ("-P", Nothing),
    ("-S", Nothing),
    ("-T", Word),
    ("-U", Nothing),
    ("-V", Nothing),
    ("-a", Nothing),
    ("-c", Nothing),
    ("-d", Count),
    ("-e", Word),
    ("-f", Word),
    ("-g", Word),
    ("-h", Nothing),
    ("-i", Nothing),
    ("-l", Nothing),
    ("-m", Count),
    ("-n", Nothing),
    ("-o", Nothing),
    ("-q", Nothing),
    ("-s", Nothing),
    ("-t", Word),
    ("-u", Nothing),
    ("-v", Nothing),
    ("-w", Nothing),
    ("-x", Nothing),
    ("-z", Nothing),
];

/// `fd`：`--exec`/`--exec-batch` 刻意缺席，理由同上。
pub(super) const FD: Flags = &[
    ("--absolute-path", Nothing),
    ("--and", Word),
    ("--base-directory", Word),
    ("--case-sensitive", Nothing),
    ("--changed-before", Word),
    ("--changed-within", Word),
    ("--color", Word),
    ("--exact-depth", Count),
    ("--exclude", Word),
    ("--extension", Word),
    ("--fixed-strings", Nothing),
    ("--follow", Nothing),
    ("--full-path", Nothing),
    ("--glob", Nothing),
    ("--help", Nothing),
    ("--hidden", Nothing),
    ("--ignore-case", Nothing),
    ("--ignore-file", Word),
    ("--max-depth", Count),
    ("--max-results", Count),
    ("--min-depth", Count),
    ("--no-ignore", Nothing),
    ("--no-ignore-parent", Nothing),
    ("--no-ignore-vcs", Nothing),
    ("--one-file-system", Nothing),
    ("--owner", Word),
    ("--path-separator", Word),
    ("--print0", Nothing),
    ("--prune", Nothing),
    ("--quiet", Nothing),
    ("--regex", Nothing),
    ("--search-path", Word),
    ("--show-errors", Nothing),
    ("--size", Word),
    ("--strip-cwd-prefix", Nothing),
    ("--threads", Count),
    ("--type", Word),
    ("--unrestricted", Nothing),
    ("--version", Nothing),
    ("-0", Nothing),
    ("-1", Nothing),
    ("-E", Word),
    ("-F", Nothing),
    ("-H", Nothing),
    ("-I", Nothing),
    ("-L", Nothing),
    ("-S", Word),
    ("-V", Nothing),
    ("-a", Nothing),
    ("-c", Word),
    ("-d", Count),
    ("-e", Word),
    ("-g", Nothing),
    ("-h", Nothing),
    ("-i", Nothing),
    ("-j", Count),
    ("-o", Word),
    ("-p", Nothing),
    ("-q", Nothing),
    ("-s", Nothing),
    ("-t", Word),
    ("-u", Nothing),
];

/// `tree`：`-o`（写文件）刻意缺席。
pub(super) const TREE: Flags = &[
    ("--charset", Word),
    ("--device", Nothing),
    ("--dirsfirst", Nothing),
    ("--du", Nothing),
    ("--filelimit", Count),
    ("--filesfirst", Nothing),
    ("--gitfile", Word),
    ("--gitignore", Nothing),
    ("--help", Nothing),
    ("--ignore-case", Nothing),
    ("--info", Nothing),
    ("--infofile", Word),
    ("--inodes", Nothing),
    ("--matchdirs", Nothing),
    ("--metafirst", Nothing),
    ("--nolinks", Nothing),
    ("--noreport", Nothing),
    ("--prune", Nothing),
    ("--si", Nothing),
    ("--sort", Word),
    ("--timefmt", Word),
    ("--version", Nothing),
    ("-A", Nothing),
    ("-C", Nothing),
    ("-D", Nothing),
    ("-F", Nothing),
    ("-H", Word),
    ("-I", Word),
    ("-J", Nothing),
    ("-L", Count),
    ("-N", Nothing),
    ("-P", Word),
    ("-Q", Nothing),
    ("-S", Nothing),
    ("-T", Word),
    ("-U", Nothing),
    ("-X", Nothing),
    ("-a", Nothing),
    ("-c", Nothing),
    ("-d", Nothing),
    ("-f", Nothing),
    ("-g", Nothing),
    ("-h", Nothing),
    ("-i", Nothing),
    ("-l", Nothing),
    ("-n", Nothing),
    ("-p", Nothing),
    ("-q", Nothing),
    ("-r", Nothing),
    ("-s", Nothing),
    ("-t", Nothing),
    ("-u", Nothing),
    ("-v", Nothing),
    ("-x", Nothing),
];

/// `sort`：`-o`（写文件）与 `--compress-program`（执行程序）刻意缺席。
pub(super) const SORT: Flags = &[
    ("--batch-size", Count),
    ("--buffer-size", Word),
    ("--check", Nothing),
    ("--dictionary-order", Nothing),
    ("--field-separator", Word),
    ("--general-numeric-sort", Nothing),
    ("--help", Nothing),
    ("--human-numeric-sort", Nothing),
    ("--ignore-case", Nothing),
    ("--ignore-leading-blanks", Nothing),
    ("--ignore-nonprinting", Nothing),
    ("--key", Word),
    ("--merge", Nothing),
    ("--month-sort", Nothing),
    ("--numeric-sort", Nothing),
    ("--parallel", Count),
    ("--random-sort", Nothing),
    ("--reverse", Nothing),
    ("--sort", Word),
    ("--stable", Nothing),
    ("--unique", Nothing),
    ("--version", Nothing),
    ("--version-sort", Nothing),
    ("--zero-terminated", Nothing),
    ("-C", Nothing),
    ("-M", Nothing),
    ("-R", Nothing),
    ("-S", Word),
    ("-V", Nothing),
    ("-b", Nothing),
    ("-c", Nothing),
    ("-d", Nothing),
    ("-f", Nothing),
    ("-g", Nothing),
    ("-h", Nothing),
    ("-i", Nothing),
    ("-k", Word),
    ("-m", Nothing),
    ("-n", Nothing),
    ("-r", Nothing),
    ("-s", Nothing),
    ("-t", Word),
    ("-u", Nothing),
    ("-z", Nothing),
];

/// `file`：只读，输出到 stdout，没有写开关。
pub(super) const FILE: Flags = &[
    ("--apple", Nothing),
    ("--brief", Nothing),
    ("--checking-printout", Nothing),
    ("--dereference", Nothing),
    ("--exclude", Word),
    ("--files-from", Word),
    ("--help", Nothing),
    ("--keep-going", Nothing),
    ("--list", Nothing),
    ("--magic-file", Word),
    ("--mime", Nothing),
    ("--mime-encoding", Nothing),
    ("--mime-type", Nothing),
    ("--no-buffer", Nothing),
    ("--no-dereference", Nothing),
    ("--no-pad", Nothing),
    ("--print0", Nothing),
    ("--raw", Nothing),
    ("--separator", Word),
    ("--special-files", Nothing),
    ("--uncompress", Nothing),
    ("--version", Nothing),
    ("-0", Nothing),
    ("-F", Word),
    ("-L", Nothing),
    ("-N", Nothing),
    ("-b", Nothing),
    ("-c", Nothing),
    ("-e", Word),
    ("-f", Word),
    ("-h", Nothing),
    ("-i", Nothing),
    ("-k", Nothing),
    ("-l", Nothing),
    ("-m", Word),
    ("-n", Nothing),
    ("-r", Nothing),
    ("-s", Nothing),
    ("-v", Nothing),
    ("-z", Nothing),
];

/// `sha256sum`/`sha1sum`/`md5sum`：`-c` 只校验、不写。
pub(super) const CHECKSUM: Flags = &[
    ("--binary", Nothing),
    ("--check", Nothing),
    ("--help", Nothing),
    ("--ignore-missing", Nothing),
    ("--quiet", Nothing),
    ("--status", Nothing),
    ("--strict", Nothing),
    ("--tag", Nothing),
    ("--text", Nothing),
    ("--version", Nothing),
    ("--warn", Nothing),
    ("--zero", Nothing),
    ("-b", Nothing),
    ("-c", Nothing),
    ("-t", Nothing),
    ("-w", Nothing),
    ("-z", Nothing),
];

/// `ps`：BSD 的裸 `e` 会打印所有进程的环境变量，由调用方另行拒绝。
pub(super) const PS: Flags = &[
    ("--deselect", Nothing),
    ("--forest", Nothing),
    ("--format", Word),
    ("--headers", Nothing),
    ("--help", Nothing),
    ("--info", Nothing),
    ("--no-headers", Nothing),
    ("--pid", Word),
    ("--quick-pid", Word),
    ("--sid", Word),
    ("--sort", Word),
    ("--tty", Word),
    ("--user", Word),
    ("--version", Nothing),
    ("--width", Count),
    ("-A", Nothing),
    ("-C", Word),
    ("-F", Nothing),
    ("-G", Word),
    ("-H", Nothing),
    ("-L", Nothing),
    ("-N", Nothing),
    ("-O", Word),
    ("-T", Nothing),
    ("-U", Word),
    ("-V", Nothing),
    ("-a", Nothing),
    ("-c", Nothing),
    ("-d", Nothing),
    ("-e", Nothing),
    ("-f", Nothing),
    ("-g", Word),
    ("-j", Nothing),
    ("-l", Nothing),
    ("-m", Nothing),
    ("-n", Word),
    ("-o", Word),
    ("-p", Word),
    ("-q", Word),
    ("-s", Word),
    ("-t", Word),
    ("-u", Word),
    ("-w", Nothing),
    ("-ww", Nothing),
    ("-y", Nothing),
];

/// `date`：只保留查询类开关；`-s`（设置时间）刻意缺席。
pub(super) const DATE: Flags = &[
    ("--date", Word),
    ("--debug", Nothing),
    ("--help", Nothing),
    ("--iso-8601", Word),
    ("--reference", Word),
    ("--rfc-3339", Word),
    ("--rfc-email", Nothing),
    ("--universal", Nothing),
    ("--utc", Nothing),
    ("--version", Nothing),
    ("-I", Nothing),
    ("-R", Nothing),
    ("-d", Word),
    ("-r", Word),
    ("-u", Nothing),
];

/// `hostname`：只保留查询类开关；任何改名的形式都缺席。
pub(super) const HOSTNAME: Flags = &[
    ("--alias", Nothing),
    ("--all-fqdns", Nothing),
    ("--all-ip-addresses", Nothing),
    ("--domain", Nothing),
    ("--fqdn", Nothing),
    ("--help", Nothing),
    ("--ip-address", Nothing),
    ("--long", Nothing),
    ("--short", Nothing),
    ("--verbose", Nothing),
    ("--version", Nothing),
    ("-A", Nothing),
    ("-I", Nothing),
    ("-V", Nothing),
    ("-a", Nothing),
    ("-d", Nothing),
    ("-f", Nothing),
    ("-h", Nothing),
    ("-i", Nothing),
    ("-s", Nothing),
    ("-v", Nothing),
];

/// `base64`：只输出到 stdout，没有写文件的开关。
pub(super) const BASE64: Flags = &[
    ("--break", Count),
    ("--decode", Nothing),
    ("--help", Nothing),
    ("--ignore-garbage", Nothing),
    ("--input", Word),
    ("--version", Nothing),
    ("--wrap", Count),
    ("-D", Nothing),
    ("-b", Count),
    ("-d", Nothing),
    ("-h", Nothing),
    ("-i", Word),
    ("-w", Count),
];

/// `pgrep`：只查进程。
pub(super) const PGREP: Flags = &[
    ("--count", Nothing),
    ("--delimiter", Word),
    ("--euid", Word),
    ("--exact", Nothing),
    ("--full", Nothing),
    ("--group", Word),
    ("--help", Nothing),
    ("--ignore-case", Nothing),
    ("--inverse", Nothing),
    ("--lightweight", Nothing),
    ("--list-full", Nothing),
    ("--list-name", Nothing),
    ("--logpidfile", Nothing),
    ("--newest", Nothing),
    ("--ns", Word),
    ("--nslist", Word),
    ("--older", Word),
    ("--oldest", Nothing),
    ("--parent", Word),
    ("--pgroup", Word),
    ("--pidfile", Word),
    ("--runstates", Word),
    ("--session", Word),
    ("--terminal", Word),
    ("--uid", Word),
    ("--version", Nothing),
    ("-F", Word),
    ("-G", Word),
    ("-L", Nothing),
    ("-O", Word),
    ("-P", Word),
    ("-U", Word),
    ("-V", Nothing),
    ("-a", Nothing),
    ("-c", Nothing),
    ("-d", Word),
    ("-f", Nothing),
    ("-g", Word),
    ("-i", Nothing),
    ("-l", Nothing),
    ("-n", Nothing),
    ("-o", Nothing),
    ("-r", Word),
    ("-s", Word),
    ("-t", Word),
    ("-u", Word),
    ("-v", Nothing),
    ("-w", Nothing),
    ("-x", Nothing),
];

/// `xargs` 自己的开关。GNU 的 `-i`/`-e` 取值可紧跟也可省略，光看词分不清，因此整条缺席。
pub(super) const XARGS: Flags = &[
    ("--delimiter", Letter),
    ("--exit", Nothing),
    ("--max-args", Count),
    ("--max-chars", Count),
    ("--max-lines", Count),
    ("--max-procs", Count),
    ("--no-run-if-empty", Nothing),
    ("--null", Nothing),
    ("--verbose", Nothing),
    ("-0", Nothing),
    ("-L", Count),
    ("-P", Count),
    ("-d", Letter),
    ("-n", Count),
    ("-r", Nothing),
    ("-s", Count),
    ("-t", Nothing),
    ("-x", Nothing),
];

/// `grep`/`rg` 允许把数字粘在后面的短开关。
pub(super) const GREP_ATTACHED: &[char] = &['A', 'B', 'C', 'm'];

/// `xargs` 可以把输入交给的程序——它们对追加的任何词都只读。
pub(super) const XARGS_TARGETS: &[&str] = &["echo", "printf", "wc", "grep", "head", "tail"];

/// 读一个 `xargs` 段：先过它自己的开关，再要求目标是 [`XARGS_TARGETS`] 里的
/// 程序，该目标的词按它自己的规矩再验一遍。`-I {}`（替身字符串固定为 `{}`）和
/// `-E EOF`（结束标记固定为 `EOF`）是仅有的两个取值标志。
pub(super) fn xargs(args: &[String]) -> bool {
    let mut at = 0;
    while let Some(word) = args.get(at) {
        match word.as_str() {
            "-I" => {
                if args.get(at + 1).map(String::as_str) != Some("{}") {
                    return false;
                }
                at += 2;
            }
            "-E" => {
                if args.get(at + 1).map(String::as_str) != Some("EOF") {
                    return false;
                }
                at += 2;
            }
            "--" => {
                at += 1;
                break;
            }
            flag if flag.starts_with('-') => {
                at += match takes_of(XARGS, flag) {
                    Some(Nothing) => 1,
                    // 取值标志：连同它的值一起跳过。
                    Some(takes) => {
                        if !args.get(at + 1).is_some_and(|value| value_ok(takes, value)) {
                            return false;
                        }
                        2
                    }
                    // 一串纯开关，比如 `-0r`。
                    None => {
                        if !bundle_ok(flag, XARGS, Rules::default()) {
                            return false;
                        }
                        1
                    }
                };
            }
            // 第一个位置词开始就是目标程序。
            _ => break,
        }
    }

    // 光秃秃的 `xargs` 等于跑 `echo`，什么都不读也什么都不写。
    let Some((target, rest)) = args.get(at..).and_then(<[String]>::split_first) else {
        return true;
    };
    if !XARGS_TARGETS.contains(&target.as_str()) {
        return false;
    }
    match target.as_str() {
        "grep" => accepts(
            rest,
            GREP,
            Rules {
                attached_numbers: GREP_ATTACHED,
                ..Rules::default()
            },
        ),
        _ => true,
    }
}

/// `sed` 只允许两种可证明只读的形状：`-n` 下的行范围打印（`sed -n '1,40p' f`），
/// 或者一次只过滤 stdin、没有文件可改写的 `s/…/…/` 替换。其余——`-i`、`w`、
/// `e`、正则地址、多条命令——全部拒绝。
pub(super) fn sed(args: &[String]) -> bool {
    let mut quiet = false;
    // 只有打印形状才允许的开关（`-z`）。
    let mut print_only = false;
    let mut scripts: Vec<&str> = Vec::new();
    // 脚本是否已经由 `-e` 给出：给过之后，位置词就是文件。
    let mut from_e = false;
    let mut files = 0usize;

    let mut at = 0;
    while let Some(word) = args.get(at) {
        match word.as_str() {
            "-n" | "--quiet" | "--silent" => quiet = true,
            "-E" | "-r" | "--regexp-extended" | "--posix" => {}
            "-z" | "--zero-terminated" => print_only = true,
            "-e" | "--expression" => {
                at += 1;
                let Some(script) = args.get(at) else {
                    return false;
                };
                scripts.push(script);
                from_e = true;
            }
            "--" => {
                files += args.len() - at - 1;
                if !from_e && scripts.is_empty() {
                    // `sed -- SCRIPT …`：第一个词仍然是脚本，不是文件。
                    files = files.saturating_sub(1);
                    if let Some(script) = args.get(at + 1) {
                        scripts.push(script);
                    }
                }
                break;
            }
            flag if flag.starts_with("--expression=") => {
                scripts.push(&flag["--expression=".len()..]);
                from_e = true;
            }
            flag if flag.starts_with('-') && flag.len() > 1 => {
                for letter in flag[1..].chars() {
                    match letter {
                        'n' => quiet = true,
                        'E' | 'r' => {}
                        'z' => print_only = true,
                        _ => return false,
                    }
                }
            }
            positional => {
                if !from_e && scripts.is_empty() {
                    scripts.push(positional);
                } else {
                    files += 1;
                }
            }
        }
        at += 1;
    }

    if scripts.is_empty() || scripts.iter().any(|script| !script.is_ascii()) {
        return false;
    }
    // 形状一：打印行范围/行号，允许有文件。
    if quiet
        && scripts
            .iter()
            .flat_map(|script| script.split(';'))
            .all(|command| is_print_command(command.trim()))
    {
        return true;
    }
    // 形状二：一次替换，只吃 stdin。
    !quiet && !print_only && files == 0 && scripts.len() == 1 && is_plain_substitution(scripts[0])
}

/// `p`、`5p`、`1,40p`——什么也不打印、打一行或一段。
fn is_print_command(command: &str) -> bool {
    let Some(address) = command.strip_suffix('p') else {
        return false;
    };
    fn number(text: &str) -> bool {
        !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
    }
    match address.split_once(',') {
        _ if address.is_empty() => true,
        Some((from, to)) => number(from) && number(to),
        None => number(address),
    }
}

/// `s/pattern/replacement/flags`：只认 `/` 作分隔符，flag 只认 `gpimIM` 加一个
/// 出现次数——这些都不写文件（`w`）、也不执行命令（`e`）。
fn is_plain_substitution(script: &str) -> bool {
    let Some(body) = script.strip_prefix("s/") else {
        return false;
    };
    // 按未转义的 `/` 切开。
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for c in body.chars() {
        if escaped {
            current.push(c);
            escaped = false;
        } else if c == '\\' {
            current.push(c);
            escaped = true;
        } else if c == '/' {
            parts.push(std::mem::take(&mut current));
        } else {
            current.push(c);
        }
    }
    parts.push(current);

    let [_, _, flags] = parts.as_slice() else {
        return false;
    };
    if parts
        .iter()
        .any(|part| part.contains(['{', '}', '#', '!', '~']))
    {
        return false;
    }
    let digits = flags.chars().filter(char::is_ascii_digit).count();
    digits <= 1
        && flags
            .chars()
            .all(|c| matches!(c, 'g' | 'p' | 'i' | 'm' | 'I' | 'M') || c.is_ascii_digit())
        && !flags.contains('0')
}
