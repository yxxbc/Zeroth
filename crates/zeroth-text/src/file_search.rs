//! `@` 文件路径选择器的纯核心：光标下 `@token` 的提取，以及工作区路径对查询的
//! 模糊匹配与排序。
//!
//! 真正的目录遍历和异步请求/应答在边界层（它在后台线程里调 [`rank_files`]），
//! 这里全是纯函数，可以直接单测。参考实现是 openai/codex 的 `file_search.rs` 与
//! `bottom_pane/chat_composer.rs` 里的 `@` 词识别，但那份实现带着 nucleo 引擎、
//! 异步会话、`.gitignore` 遍历和工具/技能提及——这里一样都没有
//! （`docs/input/file-search.md`）。

use std::cmp::Ordering;
use std::ops::Range;

/// 命中在词首（开头，或紧跟在路径分隔符之后）时的加分。
const BOUNDARY_BONUS: i32 = 16;
/// 命中落在文件名（最后一个 `/` 之后）里的加分。
const BASENAME_BONUS: i32 = 4;
/// 与上一个命中紧挨着时的加分——连续的片段比零散的字母更像真匹配。
const CONTIGUOUS_BONUS: i32 = 12;
/// 候选每长 8 个字符扣 1 分：同样的匹配，短路径排在长路径前面。
const LENGTH_PENALTY_DIVISOR: i32 = 8;

/// 光标下正在输入的 `@` 词：整词的字节 `range`（含 `@`，选择器用它把路径换进
/// 文本框），以及 `@` 之后的 `query`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtToken {
    /// `@token` 在输入文本里的字节范围。
    pub range: Range<usize>,
    /// `@` 之后的文本，也就是模糊搜索的查询。
    pub query: String,
}

/// 一个排好序的匹配：相对 `path` 与它的 `score`（越大越靠前）。
///
/// 不记录“哪些字符被命中”：列表里装着遍历到的全部匹配，而屏幕上永远只有那么
/// 几行，选择器只对要画的那几行调 [`fuzzy_match`] 现算。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMatch {
    /// 相对文件路径；目录带结尾的 `/`。
    pub path: String,
    /// 匹配得分，越大越靠前。
    pub score: i32,
}

impl FileMatch {
    /// 是不是目录。遍历时给目录带结尾的 `/`，所以类型由路径自己携带。
    #[must_use]
    pub fn is_dir(&self) -> bool {
        self.path.ends_with('/')
    }

    /// 显示用的 [`name`](Self::name) 在 [`path`](Self::path) 里的起始字节——
    /// 有了它，路径上的命中偏移就能换算到名字那一列。
    #[must_use]
    pub fn name_start(&self) -> usize {
        let body = self.body();
        body.rfind('/').map_or(0, |slash| slash + 1)
    }

    /// 路径的最后一段（目录不带结尾的 `/`）——选择器的名字列。
    #[must_use]
    pub fn name(&self) -> &str {
        &self.body()[self.name_start()..]
    }

    /// 最后一层目录为止的前缀；根目录下的条目为空（选择器画成 `./`）。
    #[must_use]
    pub fn parent(&self) -> &str {
        &self.path[..self.name_start()]
    }

    /// 去掉目录结尾斜杠的路径。
    fn body(&self) -> &str {
        self.path.strip_suffix('/').unwrap_or(&self.path)
    }
}

/// `text` 里光标 `cursor` 处正在输入的 `@` 词。
///
/// 从光标往回找到最近一段空白之后的位置作为词首；只有那里的第一个字符是 `@`
/// 才算——于是“行首或空白之后”这条边界由构造保证，`email@host` 永远不会触发。
/// 词尾延伸到下一个空白（没有就到文本末），所以在词中间改字仍然作用于整段。
///
/// 光标不在这样的词里时返回 `None`。
#[must_use]
pub fn at_token(text: &str, cursor: usize) -> Option<AtToken> {
    let cursor = cursor.min(text.len());
    let head = text.get(..cursor)?;

    // 词首：光标之前最后一个空白字符之后；没有空白就是文本开头。
    let start = head
        .char_indices()
        .rev()
        .find(|(_, ch)| ch.is_whitespace())
        .map_or(0, |(at, ch)| at + ch.len_utf8());
    if !text.get(start..)?.starts_with('@') {
        return None;
    }

    // 词尾：光标处或之后第一个空白字符；没有就到文本末。
    let tail = text.get(cursor..)?;
    let end = tail
        .char_indices()
        .find(|(_, ch)| ch.is_whitespace())
        .map_or(text.len(), |(at, _)| cursor + at);

    // `@` 占一个字节，跳过它。
    let query = text.get(start + 1..end)?.to_string();
    Some(AtToken {
        range: start..end,
        query,
    })
}

/// 把 `query` 当作**按序出现的字符**去匹配 `candidate`：查询里每个字符都能在
/// 候选里按顺序找到时返回 `Some((得分, 命中位置))`，否则 `None`。
///
/// 大小写折叠只做 ASCII（`a` ≡ `A`，但 `é` ≢ `É`，非 ASCII 必须逐字相同）。空
/// 查询匹配一切，得分 0——这正是“只敲一个 `@` 列出所有文件”的情形。返回的
/// 位置是命中字符在 `candidate` 里的字节偏移。
#[must_use]
pub fn fuzzy_match(query: &str, candidate: &str) -> Option<(i32, Vec<usize>)> {
    let wanted: Vec<char> = query.chars().collect();
    let mut hits = Vec::with_capacity(wanted.len());
    let score = Matcher::new(&wanted, candidate).score(|at| hits.push(at))?;
    Some((score, hits))
}

/// 一次模糊匹配的游标与计分器。
///
/// 命中位置通过回调交出去：排序整份遍历结果时回调是空的，于是每个路径都不分配；
/// 选择器只为要画的那几行要位置。
struct Matcher<'a> {
    /// 查询的字符，已经收集好——整份遍历只收集这一次。
    wanted: &'a [char],
    candidate: &'a str,
    /// 文件名起点：遍历到的目录带结尾的 `/`，它的名字在斜杠**之前**，否则每个
    /// 目录都会丢掉文件名加分。
    name_from: usize,
}

impl<'a> Matcher<'a> {
    fn new(wanted: &'a [char], candidate: &'a str) -> Self {
        let body = candidate.strip_suffix('/').unwrap_or(candidate);
        let name_from = body.rfind('/').map_or(0, |slash| slash + 1);
        Self {
            wanted,
            candidate,
            name_from,
        }
    }

    /// 走一遍候选，把每个命中字符的字节偏移交给 `on_hit`；查询没能完整匹配时
    /// 返回 `None`。
    fn score(&self, mut on_hit: impl FnMut(usize)) -> Option<i32> {
        if self.wanted.is_empty() {
            return Some(0);
        }
        let mut next_wanted = 0;
        let mut score = 0;
        // 上一个命中的字符序号（不是字节），用来判断是否连续。
        let mut previous: Option<usize> = None;

        for (position, (byte, ch)) in self.candidate.char_indices().enumerate() {
            if next_wanted >= self.wanted.len() {
                // 最后一个命中之后的字符不改变得分。
                break;
            }
            if !ch.eq_ignore_ascii_case(&self.wanted[next_wanted]) {
                continue;
            }
            score += if self.at_boundary(byte) {
                BOUNDARY_BONUS
            } else {
                1
            };
            if byte >= self.name_from {
                score += BASENAME_BONUS;
            }
            if previous.is_some_and(|last| last + 1 == position) {
                score += CONTIGUOUS_BONUS;
            }
            on_hit(byte);
            previous = Some(position);
            next_wanted += 1;
        }

        if next_wanted != self.wanted.len() {
            return None;
        }
        // 轻微偏好短路径，免得一个紧凑的匹配被埋在很长的路径里。
        score -= i32::try_from(self.candidate.chars().count()).unwrap_or(i32::MAX)
            / LENGTH_PENALTY_DIVISOR;
        Some(score)
    }

    /// 命中在词首：文本开头，或紧跟在路径分隔符/分隔用的标点之后。
    fn at_boundary(&self, byte: usize) -> bool {
        byte == 0
            || matches!(
                self.candidate
                    .get(..byte)
                    .and_then(|head| head.chars().next_back()),
                Some('/' | '_' | '-' | '.' | ' ')
            )
    }
}

/// 用 `query` 给 `candidates` 排序：保留**每一个**模糊匹配，按得分降序，同分则
/// 路径短的在前，再同则按字典序。
///
/// 空查询没什么可排的，就按 [`listing_order`] 的读法列出，像一次目录列举。选择器
/// 会滚动并数出全部匹配，所以这里不设上限——限制来自遍历本身。列表按值接收，每个
/// 命中的路径**移动**进 [`FileMatch`]，排一整个遍历结果不复制任何路径。
#[must_use]
pub fn rank_files(query: &str, candidates: Vec<String>) -> Vec<FileMatch> {
    let wanted: Vec<char> = query.chars().collect();
    if wanted.is_empty() {
        let mut listed: Vec<FileMatch> = candidates
            .into_iter()
            .map(|path| FileMatch { path, score: 0 })
            .collect();
        listed.sort_by(listing_order);
        return listed;
    }

    // 每个匹配连同它的字符长度一起存：长度在这里数一次，而不是在排序的每一次
    // 比较里数两次。
    let mut scored: Vec<(usize, FileMatch)> = candidates
        .into_iter()
        .filter_map(|path| {
            let score = Matcher::new(&wanted, &path).score(|_| {})?;
            let width = path.chars().count();
            Some((width, FileMatch { path, score }))
        })
        .collect();
    scored.sort_by(|(a_width, a), (b_width, b)| {
        b.score
            .cmp(&a.score)
            .then_with(|| a_width.cmp(b_width))
            .then_with(|| a.path.cmp(&b.path))
    });
    scored.into_iter().map(|(_, hit)| hit).collect()
}

/// 光敲一个 `@` 时的列举顺序：一层一层往下读——先当前目录自己的条目，再下一层；
/// 同一父目录的兄弟聚在一起，父目录之间按它们自己被列出的顺序（逐段比较路径），
/// 父目录内部先目录后文件，名字按大小写不敏感比较，仅大小写不同时按拼写定序，
/// 所以这是个全序。
///
/// 全序是必须的：文件系统交给遍历的条目顺序没有任何承诺，两次按键之间列表不能
/// 重新洗牌。它会在最多 `FILE_INDEX_CAP` 个条目的排序里被反复调用，所以常见情形
/// 走便宜的路：兄弟目录的父路径逐字节相同，直接跳过逐段比较；纯 ASCII 名字逐字节
/// 折叠，不必过 `char` 的 Unicode 表。
fn listing_order(a: &FileMatch, b: &FileMatch) -> Ordering {
    let (a_parent, b_parent) = (a.parent(), b.parent());
    depth_of(a_parent)
        .cmp(&depth_of(b_parent))
        .then_with(|| {
            if a_parent == b_parent {
                return Ordering::Equal;
            }
            // 深度相同，段数就相同。
            a_parent
                .split('/')
                .zip(b_parent.split('/'))
                .find_map(|(x, y)| {
                    let order = name_order(x, y);
                    order.is_ne().then_some(order)
                })
                .unwrap_or(Ordering::Equal)
        })
        .then_with(|| sibling_order(a.name(), a.is_dir(), b.name(), b.is_dir()))
}

/// 父路径的层数。
fn depth_of(parent: &str) -> usize {
    parent.matches('/').count()
}

/// 同一目录里两个条目的先后：目录在前，然后名字按大小写不敏感比较，仅大小写
/// 不同时按拼写定序——`apple/`、`Zed/`、`a.md`、`B.txt`、`b.txt`。
///
/// 名字取条目自己的那份（目录不带结尾的 `/`）。这既是列举顺序的最后一环，也是
/// 遍历读每个目录时排出的顺序——于是交给列举排序的列表本来就接近有序。
#[must_use]
pub fn sibling_order(a_name: &str, a_is_dir: bool, b_name: &str, b_is_dir: bool) -> Ordering {
    b_is_dir
        .cmp(&a_is_dir)
        .then_with(|| name_order(a_name, b_name))
}

/// 两个名字按大小写不敏感比较，拼写打破平局——`a.txt`、`B.txt`、`b.txt`——于是
/// 两个不同的名字绝不会比较相等。
fn name_order(a: &str, b: &str) -> Ordering {
    let by_case = if a.is_ascii() && b.is_ascii() {
        // ASCII 的逐字节折叠与 `char::to_lowercase` 结果一致，但不过 Unicode 表。
        a.bytes()
            .map(|byte| byte.to_ascii_lowercase())
            .cmp(b.bytes().map(|byte| byte.to_ascii_lowercase()))
    } else {
        a.chars()
            .flat_map(char::to_lowercase)
            .cmp(b.chars().flat_map(char::to_lowercase))
    };
    by_case.then_with(|| a.cmp(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matched(path: &str) -> FileMatch {
        FileMatch {
            path: path.to_string(),
            score: 0,
        }
    }

    // ===== at_token =====

    #[test]
    fn a_token_starts_after_whitespace_and_holds_the_query() {
        let token = at_token("see @alp", 8).expect("有 token");
        assert_eq!(token.query, "alp");
        assert_eq!(token.range, 4..8);
    }

    #[test]
    fn an_email_address_is_not_a_token() {
        assert!(at_token("mail@host.com", 13).is_none());
    }

    #[test]
    fn a_lone_at_is_an_empty_query() {
        let token = at_token("@", 1).expect("有 token");
        assert_eq!(token.query, "");
        assert_eq!(token.range, 0..1);
    }

    #[test]
    fn the_whole_token_is_taken_even_from_its_middle() {
        let token = at_token("@foo bar", 3).expect("有 token");
        assert_eq!(token.query, "foo");
        assert_eq!(token.range, 0..4);
    }

    #[test]
    fn no_at_means_no_token() {
        assert!(at_token("hello world", 11).is_none());
    }

    // ===== fuzzy_match =====

    #[test]
    fn a_match_reports_each_hit_in_order() {
        let (_, hits) = fuzzy_match("ab", "xaxb").expect("能匹配");
        assert_eq!(hits, vec![1, 3]);
    }

    #[test]
    fn case_is_folded() {
        assert!(fuzzy_match("AB", "ab").is_some());
    }

    #[test]
    fn out_of_order_or_absent_characters_do_not_match() {
        assert!(fuzzy_match("ba", "ab").is_none());
        assert!(fuzzy_match("z", "abc").is_none());
    }

    #[test]
    fn an_empty_query_matches_everything_at_zero() {
        assert_eq!(fuzzy_match("", "anything"), Some((0, vec![])));
    }

    // ===== 名字/父目录/类型的拆分 =====

    #[test]
    fn a_match_splits_into_name_parent_and_kind() {
        let file = matched("public/assets/cv.pdf");
        assert!(!file.is_dir());
        assert_eq!(file.name(), "cv.pdf");
        assert_eq!(file.name_start(), 14);
        assert_eq!(file.parent(), "public/assets/");

        let dir = matched("public/assets/");
        assert!(dir.is_dir());
        assert_eq!(dir.name(), "assets");
        assert_eq!(dir.name_start(), 7);
        assert_eq!(dir.parent(), "public/");

        let root_dir = matched("public/");
        assert!(root_dir.is_dir());
        assert_eq!(root_dir.name(), "public");
        assert_eq!(root_dir.name_start(), 0);
        assert_eq!(root_dir.parent(), "", "根目录下的条目没有前缀");

        let root_file = matched("README.md");
        assert!(!root_file.is_dir());
        assert_eq!(root_file.name(), "README.md");
        assert_eq!(root_file.name_start(), 0);
        assert_eq!(root_file.parent(), "");
    }

    // ===== rank_files =====

    #[test]
    fn a_directory_named_after_the_query_keeps_its_basename_bonus() {
        // 目录结尾的 `/` 不能把文件名加分吃掉，否则 `docs/beta/` 会输给
        // 只是碰巧含有这几个字母的文件。
        let files = vec!["docs/beta/".to_string(), "xbeta.txt".to_string()];
        let ranked = rank_files("beta", files);
        assert_eq!(ranked[0].path, "docs/beta/", "{ranked:?}");
    }

    #[test]
    fn a_contiguous_basename_match_wins() {
        let files = vec![
            "src/my_admin_index.rs".to_string(),
            "src/main.rs".to_string(),
        ];
        let ranked = rank_files("main", files);
        assert_eq!(ranked[0].path, "src/main.rs");
    }

    #[test]
    fn non_matches_are_dropped_and_every_match_kept() {
        let files = vec![
            "a.rs".to_string(),
            "b.rs".to_string(),
            "zzz.txt".to_string(),
        ];
        let ranked = rank_files("rs", files);
        let paths: Vec<&str> = ranked.iter().map(|hit| hit.path.as_str()).collect();
        assert_eq!(paths, ["a.rs", "b.rs"]);
    }

    #[test]
    fn thirty_matches_stay_thirty() {
        // 选择器会滚动并数出全部匹配，排序不设上限：同分时长路径在后，
        // 名字按字典序；`README.md` 的 `M` 之后没有 `o`，直接落选。
        let mut files: Vec<String> = (0..29).map(|i| format!("src/f{i:02}_mod.rs")).collect();
        files.push("src/mod.rs".to_string());
        files.push("README.md".to_string());
        let ranked = rank_files("mod", files);
        assert_eq!(ranked.len(), 30, "一个都不少：{ranked:?}");
        assert_eq!(ranked[0].path, "src/mod.rs", "{ranked:?}");
        assert_eq!(ranked[1].path, "src/f00_mod.rs", "{ranked:?}");
        assert_eq!(ranked[29].path, "src/f28_mod.rs", "{ranked:?}");
        assert!(
            ranked.iter().all(|hit| hit.path != "README.md"),
            "{ranked:?}"
        );
    }

    /// 空查询把 `walked` 列出成的路径序列。
    fn listed(walked: &[&str]) -> Vec<String> {
        let walked = walked.iter().map(|path| (*path).to_string()).collect();
        rank_files("", walked)
            .into_iter()
            .map(|hit| hit.path)
            .collect()
    }

    #[test]
    fn a_bare_at_reads_like_a_directory_listing() {
        // 先当前目录自己的条目（目录在前，再文件，大小写不敏感），再一层层往下；
        // 兄弟按父目录被列出的顺序聚在一起。
        let walked = [
            "src/ui/menu.rs",
            "README.md",
            "src/",
            "a/",
            "src/main.rs",
            "Cargo.toml",
            "src/ui/",
            "a/b.rs",
            "docs/",
            "docs/x.md",
            "src/app/",
            "src/app/mod.rs",
            "zeta.txt",
            "Alpha.txt",
        ];
        assert_eq!(
            listed(&walked),
            [
                "a/",
                "docs/",
                "src/",
                "Alpha.txt",
                "Cargo.toml",
                "README.md",
                "zeta.txt",
                "a/b.rs",
                "docs/x.md",
                "src/app/",
                "src/ui/",
                "src/main.rs",
                "src/app/mod.rs",
                "src/ui/menu.rs",
            ]
        );
    }

    #[test]
    fn the_listing_does_not_depend_on_the_walk_order() {
        // 文件系统不承诺条目顺序，所以列举必须是它自己的全序；仅大小写不同的
        // 名字按拼写定序，于是同样的文件两次按键之间不会换位置。
        let walked = ["b.txt", "B.txt", "a.txt", "dir/", "Dir/", "dir/x", "Dir/x"];
        let forward = listed(&walked);
        let mut reversed = walked;
        reversed.reverse();
        assert_eq!(listed(&reversed), forward);
        assert_eq!(
            forward,
            ["Dir/", "dir/", "a.txt", "B.txt", "b.txt", "Dir/x", "dir/x"]
        );
    }

    #[test]
    fn case_folds_beyond_ascii_as_well() {
        // 非 ASCII 名字一样折叠（`Éclair` 与 `éclair` 仅大小写不同，按拼写定序），
        // 折叠后按码位排序——所以 `é` 排在 `z` 之后。
        let walked = ["éclair.txt", "Zed.txt", "Éclair.txt", "eclair.txt"];
        assert_eq!(
            listed(&walked),
            ["eclair.txt", "Zed.txt", "Éclair.txt", "éclair.txt"]
        );
    }

    #[test]
    fn one_folders_entries_list_folders_first_then_names() {
        // 一个目录内部的顺序：遍历读它时排一次，列举排序时它又是最后一环。
        let mut entries = [
            ("b.txt", false),
            ("Zed", true),
            ("B.txt", false),
            ("a.md", false),
            ("apple", true),
        ];
        entries.sort_by(|a, b| sibling_order(a.0, a.1, b.0, b.1));
        assert_eq!(
            entries,
            [
                ("apple", true),
                ("Zed", true),
                ("a.md", false),
                ("B.txt", false),
                ("b.txt", false),
            ]
        );
    }
}
