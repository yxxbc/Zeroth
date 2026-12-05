//! `read_only` 里两个模块共用的谓词：`find` 的写谓词表，和 `uniq` 的文件参数计数。
//!
//! 展示分类（[`super::classify`]）与权限判定（[`super::verdict`]）都要用它们，
//! 所以单独放一层，避免其中一方依赖另一方。

/// `find` predicates that run a program, delete, or write a file.
pub(super) const FIND_WRITES: &[&str] = &[
    "-delete", "-exec", "-execdir", "-ok", "-okdir", "-fprint", "-fprint0", "-fprintf", "-fls",
];

/// How many of `uniq`'s words are files (the values of `-f`/`-s`/`-w`
/// excepted).
pub(super) fn uniq_positionals(args: &[String]) -> usize {
    let mut count = 0;
    let mut skip = false;
    for word in args {
        if skip {
            skip = false;
        } else if matches!(word.as_str(), "-f" | "-s" | "-w") {
            skip = true;
        } else if !word.starts_with('-') || word == "-" {
            count += 1;
        }
    }
    count
}
