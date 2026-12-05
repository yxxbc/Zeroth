//! diff 单元格 `-`/`+` 行对的字符级细化（[`crate::ui::inline_diff`]，
//! `docs/ui/inline-diff.md`）。
//!
//! 断言钉住的是"哪几个字符亮起"：把字节区间读回子串，正是单元格实际染色的
//! 内容。

use super::super::inline_diff::{RefineRow, refine_pair, refine_rows};

/// 一次细化读回的文字：两侧各自被标出的子串。
struct Marks {
    removed: Vec<String>,
    added: Vec<String>,
}

/// 把字节区间读回子串——单元格真正画在亮色上的东西。
fn read(line: &str, ranges: &[std::ops::Range<usize>]) -> Vec<String> {
    ranges.iter().map(|r| line[r.clone()].to_string()).collect()
}

/// 细化一对行并读回两侧的标记；不可细化时为 `None`。
fn refine(old: &str, new: &str) -> Option<Marks> {
    refine_pair(old, new).map(|diff| Marks {
        removed: read(old, &diff.removed),
        added: read(new, &diff.added),
    })
}

/// 必定可细化的一对行。
fn paired(old: &str, new: &str) -> Marks {
    refine(old, new).expect("these two lines share enough to be a pair")
}

/// 一行的行号与文字，构造 [`RefineRow::Line`] 的简写。
fn line(sign: char, text: &str) -> RefineRow<'_> {
    RefineRow::Line(sign, text)
}

mod marking {
    use super::*;

    #[test]
    fn a_changed_surname_letter_alone_is_marked() {
        // 原始报告的场景：姓里改了一个字母。只标那个字母——`Bruce River`
        // 两侧都没动，标它等于指向编辑从未碰过的文字。
        let old = "Bruce Rivera";
        let new = "Bruce Rivero";
        let marks = paired(old, new);
        assert_eq!(marks.removed, ["a"]);
        assert_eq!(marks.added, ["o"]);
    }

    #[test]
    fn a_mid_line_code_edit_marks_just_its_token() {
        let marks = paired("let x = 1;", "let x = 2;");
        assert_eq!(marks.removed, ["1"]);
        assert_eq!(marks.added, ["2"]);
    }

    #[test]
    fn an_insertion_leaves_the_removed_side_blank() {
        // 加一个参数：旧行没有东西可标，新行标出恰好出现的那段。
        let old = "fn run(a) {";
        let new = "fn run(a, b) {";
        let marks = paired(old, new);
        assert!(
            marks.removed.is_empty(),
            "nothing was removed: {:?}",
            marks.removed
        );
        assert_eq!(marks.added, [", b"]);
    }

    #[test]
    fn adjacent_changed_characters_form_one_run() {
        // 标色是按字符判断的，但一连串变化的字符画成一整块——否则 `z(1)`
        // 会碎成四个色点。
        let marks = paired("call(foo.bar)", "call(foo.baz(1))");
        assert_eq!(marks.removed, ["r"]);
        assert_eq!(marks.added, ["z(1)"]);
    }

    #[test]
    fn text_untouched_between_two_edits_stays_unmarked() {
        // 标色要守的规矩：只有变了的才上色。两个值分别改在行的两端，夹在
        // 中间的 `and beta = ` 没动，于是保持行本来的平淡色调。
        let old = "alpha = 1 and beta = 2";
        let new = "alpha = 9 and beta = 8";
        let marks = paired(old, new);
        assert_eq!(marks.removed, ["1", "2"]);
        assert_eq!(marks.added, ["9", "8"]);
    }

    #[test]
    fn an_indent_only_change_is_refined_because_the_code_is_common() {
        // 唯一一种平时看不见的改动：代码完全一样，守卫放行，于是被标出的
        // 正是前导空白本身。
        let old = "    value = 1";
        let new = "        value = 1";
        let marks = paired(old, new);
        assert_eq!(marks.added, ["    "]);
        assert!(marks.removed.is_empty());
    }

    #[test]
    fn appending_a_character_marks_nothing_removed() {
        // `1` -> `10` 并没有*改变*那个 `1`，只是在它后面加了 `0`。把 `1`
        // 标红等于宣称一次没发生过的编辑。
        let marks = paired("let x = 1;", "let x = 10;");
        assert!(
            marks.removed.is_empty(),
            "nothing was removed: {:?}",
            marks.removed
        );
        assert_eq!(marks.added, ["0"]);
    }

    #[test]
    fn utf8_edits_never_split_a_code_point() {
        // 区间是字节下标，所以多字节的改动绝不能切开码点（渲染器按它们
        // 切片）。
        let old = "let s = \"héllo wörld\";";
        let new = "let s = \"héllo wörld!\";";
        let diff = refine_pair(old, new).unwrap();
        for r in diff.removed.iter().chain(&diff.added) {
            assert!(old.is_char_boundary(r.start) || new.is_char_boundary(r.start));
        }
        assert!(read(new, &diff.added).concat().contains('!'));
    }
}

mod guarding {
    use super::*;

    #[test]
    fn whole_line_replacements_are_not_refined() {
        // 整体替换没有"哪里变了"可指；全标比不标更吵，于是该行保持平淡
        // 色调（这是本来就有的渲染）。
        assert!(refine_pair("import os", "def main(argv, env):").is_none());
    }

    #[test]
    fn a_short_line_mostly_replaced_stays_flat() {
        // `old = 1` -> `new = 2` 只剩 `=` 相同：一行五分之四的实质都变了，
        // "整行都变了"——平淡色调已经这么说——才是最诚实的概括，把除一个
        // 字符外的全部标色什么也没多讲。守卫看的是比例，因此决定因素是
        // *比例*，而不是改动的大小。
        assert!(refine_pair("    old = 1", "    new = 2").is_none());
    }

    #[test]
    fn a_shared_indent_by_itself_is_not_similarity() {
        // 空白不计入相似度——否则同一文件里每对同缩进的行都会被读成"相关"。
        assert!(refine_pair("        alpha()", "        zulu_bravo(charlie)").is_none());
    }

    #[test]
    fn identical_lines_have_nothing_to_refine() {
        assert!(refine_pair("same", "same").is_none());
    }
}

mod speed {
    use super::*;

    /// 一次细化必须在一个动画帧之内完成。
    const FRAME: std::time::Duration = std::time::Duration::from_millis(32);

    #[test]
    fn a_long_line_with_one_changed_token_refines_fast() {
        // 真实的压缩包场景：24 KB 一行，只改了一个记号。前缀/后缀修剪让它
        // 付得起这个代价——实时单元格每帧都要重绘。
        let head = "abcdefghij,".repeat(1000);
        let tail = "klmnopqrst,".repeat(1000);
        let old = format!("{head}aaaaaa,{tail}");
        let new = format!("{head}bbbbbb,{tail}");
        let start = std::time::Instant::now();
        let marks = paired(&old, &new);
        assert!(
            start.elapsed() < FRAME,
            "a huge line with a small edit must stay inside a frame"
        );
        assert_eq!(marks.removed, ["aaaaaa"]);
        assert_eq!(marks.added, ["bbbbbb"]);
    }

    #[test]
    fn a_pathological_pair_is_answered_within_the_bound() {
        // 两行几乎处处不同：LCS 在 INLINE_DIFF_MAX_CELLS 之后被跳过，守卫
        // 随即直接拒掉这一对——那么大的改动是替换，不是编辑。这里要紧的是
        // 它判断得*快*，不建 O(n×m) 的表。
        let old = format!("head {} tail", "q0,".repeat(4000));
        let new = format!("head {} tail", "q1,".repeat(4000));
        let start = std::time::Instant::now();
        let verdict = refine_pair(&old, &new);
        assert!(
            start.elapsed() < FRAME,
            "the bound must keep a pathological pair off the frame budget"
        );
        assert!(verdict.is_none(), "mostly-different lines stay flat");
    }
}

mod runs {
    use super::*;

    #[test]
    fn a_removed_run_pairs_with_the_added_run_after_it() {
        // 同一 hunk 里改了两行：`-a -b +a' +b'` 按位置配对。
        let rows = [
            line(' ', "context()"),
            line('-', "let x = 1;"),
            line('-', "let y = 2;"),
            line('+', "let x = 7;"),
            line('+', "let y = 8;"),
        ];
        let out = refine_rows(&rows);
        assert_eq!(out.len(), rows.len());
        assert!(out[0].is_empty(), "a context row is never refined");
        assert_eq!(read("let x = 1;", &out[1]), ["1"]);
        assert_eq!(read("let y = 2;", &out[2]), ["2"]);
        assert_eq!(read("let x = 7;", &out[3]), ["7"]);
        assert_eq!(read("let y = 8;", &out[4]), ["8"]);
    }

    #[test]
    fn a_break_row_stops_pairing_across_the_gap() {
        // `⋮` 间隙意味着两侧在文件里相隔数行；把它们配起来等于凭空发明一种
        // diff 从未声明的关系。
        let rows = [
            line('-', "let x = 1;"),
            RefineRow::Break,
            line('+', "let x = 2;"),
        ];
        let out = refine_rows(&rows);
        assert!(out.iter().all(Vec::is_empty), "no pair spans the gap");
    }

    #[test]
    fn a_pure_insertion_run_is_left_alone() {
        // 纯插入：每一行都是新的，没有可比较的对象，整行就是变化。
        let rows = [line(' ', "context()"), line('+', "brand_new();")];
        assert!(refine_rows(&rows).iter().all(Vec::is_empty));
    }

    #[test]
    fn an_unequal_run_pairs_its_overlap_only() {
        // `-1 +2` 通常是"这一行改过，另外插入了一行"：配对仍然细化，多出的
        // 那一行保持平淡。
        let rows = [
            line('-', "total = 1"),
            line('+', "total = 2"),
            line('+', "extra_line_entirely_new()"),
        ];
        let out = refine_rows(&rows);
        assert_eq!(read("total = 1", &out[0]), ["1"]);
        assert_eq!(read("total = 2", &out[1]), ["2"]);
        assert!(out[2].is_empty(), "the unpaired addition stays plain");
    }
}
