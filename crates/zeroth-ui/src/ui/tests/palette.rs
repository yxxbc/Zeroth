//! 各主题的调色板，以及线程局部的“当前主题”（`docs/ui/theme.md`）。
//!
//! 这里既检查调色板表本身，也检查渲染器能否在运行时被环境主题重新上色。

use super::*;
use crate::ui::palette::{activate_theme, active_theme, palette, palette_of, with_theme};
use crate::ui::theme::*;
use crate::ui::wrap::{blend_color, contrast_ratio, legible_on, lerp_color};
use zeroth_app::app::Theme;
use zeroth_text::highlight::CodeTheme;

/// 取出 RGB 颜色的三个分量。
fn rgb_triplet(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        other => panic!("expected an RGB colour, got {other:?}"),
    }
}

/// 粗略的相对亮度：只用于比较两种颜色谁更深、谁更浅。
fn brightness(color: Color) -> u32 {
    let (r, g, b) = rgb_triplet(color);
    2 * u32::from(r) + 7 * u32::from(g) + u32::from(b)
}

#[test]
fn fresh_threads_all_start_on_the_branded_theme() {
    // 每个测试跑在自己的线程上，新线程一律从默认主题起步；
    // 下面的访问器都读取它的调色板：天蓝强调色、绿色、以及 mocha 代码主题。
    assert_eq!(active_theme(), Theme::Zeroth);
    assert_eq!(menu_selected_color(), Color::Rgb(0x7F, 0xE9, 0xF5));
    assert_eq!(system_color(), menu_selected_color(), "one accent");
    assert_eq!(tool_ok_color(), Color::Rgb(0x86, 0xE8, 0xB0));
    assert_eq!(error_color(), Color::Rgb(0xFF, 0x7E, 0x9D));
    assert_eq!(palette().code, CodeTheme::Dracula);
}

#[test]
fn with_theme_limits_the_scope_and_reinstates_the_outer_choice() {
    let observed = with_theme(Theme::Dracula, || {
        assert_eq!(active_theme(), Theme::Dracula);
        menu_selected_color()
    });
    assert_eq!(observed, Color::Rgb(0x8B, 0xE9, 0xFD), "Dracula's cyan");
    assert_eq!(active_theme(), Theme::Zeroth, "restored on the way out");
    assert_eq!(menu_selected_color(), Color::Rgb(0x7F, 0xE9, 0xF5));
}

#[test]
fn a_panicking_theme_scope_still_reinstates_the_outer_choice() {
    let result = std::panic::catch_unwind(|| {
        with_theme(Theme::Nord, || panic!("an assertion inside the scope"));
    });
    assert!(result.is_err());
    assert_eq!(
        active_theme(),
        Theme::Zeroth,
        "a panicking scope must not recolour the tests after it"
    );
}

#[test]
fn activate_theme_persists_for_the_rest_of_the_thread() {
    activate_theme(Theme::Gruvbox);
    assert_eq!(active_theme(), Theme::Gruvbox);
    assert_eq!(
        menu_selected_color(),
        Color::Rgb(0x8E, 0xC0, 0x7C),
        "the aqua accent"
    );
    assert_eq!(palette().code, CodeTheme::GruvboxDark);
    // 切回默认值，把线程还给后面的测试。
    activate_theme(Theme::default());
    assert_eq!(active_theme(), Theme::Zeroth);
}

#[test]
fn chrome_and_code_theme_advance_in_lockstep() {
    // 主题目录与代码主题目录是两张同序的表，按位置一一配对：
    // 每个条目对应一套设计系统。品牌主题沿用 Dracula 的语法配色，
    // 它之后的条目继续维持历史上的顺序。
    assert_eq!(palette_of(Theme::Zeroth).code, CodeTheme::Dracula);
    let after_brand = Theme::ALL.iter().skip(1).zip(CodeTheme::ALL.iter().skip(1));
    for (shade, code) in after_brand {
        assert_eq!(palette_of(*shade).code, *code, "{shade:?}");
    }
}

#[test]
fn each_theme_keeps_its_four_semantic_hues_apart() {
    for shade in Theme::ALL {
        let colors = palette_of(shade);
        let roles = [colors.accent, colors.success, colors.error, colors.warning];
        // 两两比较，任何两个语义角色都不能撞色。
        for left in 0..roles.len() {
            for right in left + 1..roles.len() {
                assert_ne!(
                    roles[left], roles[right],
                    "{shade:?}: two semantic roles share a colour"
                );
            }
        }
        assert_ne!(
            colors.text, colors.dim,
            "{shade:?}: the dim must read as dim"
        );
        assert_ne!(
            colors.accent, colors.dim,
            "{shade:?}: the accent must stand out"
        );
        assert_ne!(
            colors.user_fg, colors.user_bg,
            "{shade:?}: the bubble's ink must show on its ground"
        );
        assert_ne!(
            colors.accent, colors.on_accent,
            "{shade:?}: a chip's ink must show on its accent fill"
        );
    }
}

#[test]
fn one_dark_reproduces_the_original_palette_exactly() {
    // 这主题保存着 TUI 最初发布的配色——过去硬编码的每一个 RGB——
    // 喜欢旧观感的人仍然可以原样使用。
    with_theme(Theme::OneDark, || {
        // 正文与标识。
        assert_eq!(ai_color(), Color::Rgb(0xFF, 0xFF, 0xFF));
        assert_eq!(model_id_color(), Color::Rgb(0xC8, 0xC8, 0xC8));
        assert_eq!(tool_dim_color(), Color::Rgb(0x8A, 0x8A, 0x8A));
        assert_eq!(border_color(), Color::Rgb(0xAA, 0xAA, 0xAA));
        // 用户气泡。
        assert_eq!(user_color(), Color::Rgb(0x6E, 0x6E, 0x6E));
        assert_eq!(user_bg_color(), Color::Rgb(0x2D, 0x2D, 0x2D));
        // 菜单与选择。
        assert_eq!(resume_selected_bg(), Color::Rgb(0x3A, 0x40, 0x46));
        assert_eq!(menu_selected_color(), Color::Rgb(0x56, 0xB6, 0xC2));
        assert_eq!(inline_code_color(), Color::Rgb(0x56, 0xB6, 0xC2));
        assert_eq!(footer_focus_fg(), Color::Rgb(0x1E, 0x1E, 0x1E));
        assert_eq!(agent_view_label_bg(), Color::Rgb(0x56, 0xB6, 0xC2));
        assert_eq!(agent_view_label_fg(), Color::Rgb(0x1E, 0x1E, 0x1E));
        assert_eq!(link_url_color(), Color::Rgb(0x61, 0xAF, 0xEF));
        // 语义色。
        assert_eq!(tool_ok_color(), Color::Rgb(0x3F, 0xB9, 0x50));
        assert_eq!(error_color(), Color::Rgb(0xE0, 0x6C, 0x75));
        assert_eq!(status_retry_color(), Color::Rgb(0xE5, 0xC0, 0x7B));
        assert_eq!(context_tool_color(), Color::Rgb(0xC6, 0x78, 0xDD));
        // 差异底色与标记。
        assert_eq!(tool_diff_add_bg(), Color::Rgb(0x21, 0x3A, 0x2B));
        assert_eq!(tool_diff_del_bg(), Color::Rgb(0x4A, 0x22, 0x1D));
        assert_eq!(tool_diff_add_mark_bg(), Color::Rgb(0x2E, 0x6F, 0x3E));
        assert_eq!(tool_diff_del_mark_bg(), Color::Rgb(0x8B, 0x2F, 0x27));
        // 脉冲与页首渐变。
        assert_eq!(tool_pulse_dim(), Color::Rgb(0x4A, 0x4A, 0x4A));
        assert_eq!(tool_pulse_bright(), tool_dim_color());
        assert_eq!(header_gradient_start(), Color::Rgb(0x56, 0xB6, 0xC2));
        assert_eq!(header_gradient_end(), Color::Rgb(0x61, 0xAF, 0xEF));
        assert_eq!(palette().code, CodeTheme::OneDark);
    });
}

#[test]
fn the_ansi_theme_never_spells_an_rgb_colour() {
    let colors = palette_of(Theme::Ansi);
    let all_roles = [
        colors.text,
        colors.text_muted,
        colors.dim,
        colors.border,
        colors.user_fg,
        colors.user_bg,
        colors.selection_bg,
        colors.accent,
        colors.on_accent,
        colors.link,
        colors.success,
        colors.error,
        colors.warning,
        colors.purple,
        colors.diff_add_bg,
        colors.diff_del_bg,
        colors.diff_add_mark_bg,
        colors.diff_del_mark_bg,
        colors.pulse_dim,
    ];
    for ink in all_roles {
        assert!(
            !matches!(ink, Color::Rgb(..)),
            "the terminal theme leaves every colour to the terminal: {ink:?}"
        );
    }
    assert_eq!(colors.code, CodeTheme::Ansi);
    with_theme(Theme::Ansi, || {
        assert_eq!(menu_selected_color(), Color::Cyan);
        assert_eq!(
            ai_color(),
            Color::Reset,
            "the reply text is the terminal's own"
        );
        // 混合在这里只会跳变，不会取中间值：先看渐变近端，再看远端。
        assert_eq!(
            lerp_color(header_gradient_start(), header_gradient_end(), 0.49),
            Color::Cyan
        );
        assert_eq!(
            lerp_color(header_gradient_start(), header_gradient_end(), 0.5),
            Color::Blue
        );
    });
}

#[test]
fn the_light_theme_turns_the_inks_and_tints_inside_out() {
    let light = palette_of(Theme::Latte);
    assert!(Theme::Latte.is_light());
    assert!(
        brightness(light.text) < brightness(light.user_bg),
        "dark ink on a pale bubble: {:?} on {:?}",
        light.text,
        light.user_bg
    );
    assert!(
        brightness(light.diff_add_bg) > brightness(light.text)
            && brightness(light.diff_del_bg) > brightness(light.text),
        "pale diff tints under dark text"
    );
    assert!(
        brightness(light.pulse_dim) > brightness(light.dim),
        "on a light ground the *dim* end of the breath is the paler colour"
    );
    for shade in Theme::ALL
        .iter()
        .filter(|entry| !entry.is_light() && **entry != Theme::Ansi)
    {
        let dark = palette_of(*shade);
        assert!(
            brightness(dark.text) > brightness(dark.user_bg),
            "{shade:?}: a dark theme's ink is lighter than its bubble"
        );
    }
}

#[test]
fn gradients_and_blends_track_the_palette() {
    // 每个主题里，旗帜渐变都从强调色走到链接色（吉祥物、闪光、方块和
    // 两条盲文轨道都沿着它走），而高光峰值取正文色。
    for shade in Theme::ALL {
        with_theme(shade, || {
            assert_eq!(header_gradient_start(), menu_selected_color(), "{shade:?}");
            assert_eq!(header_gradient_end(), link_url_color(), "{shade:?}");
            assert_eq!(shimmer_highlight(), ai_color(), "{shade:?}");
            assert_eq!(tool_pulse_bright(), tool_dim_color(), "{shade:?}");
        });
    }
    // RGB 两端可以真正混合：黑与白的中点就是中灰。
    assert_eq!(
        lerp_color(Color::Rgb(0, 0, 0), Color::Rgb(0xFF, 0xFF, 0xFF), 0.5),
        Color::Rgb(0x80, 0x80, 0x80)
    );
    assert_eq!(
        blend_color(Color::Rgb(0xFF, 0xFF, 0xFF), Color::Rgb(0, 0, 0), 1.0),
        Color::Rgb(0xFF, 0xFF, 0xFF),
        "alpha 1 is pure fg"
    );
    assert_eq!(
        blend_color(Color::Rgb(0xFF, 0xFF, 0xFF), Color::Rgb(0, 0, 0), 0.0),
        Color::Rgb(0, 0, 0),
        "alpha 0 is pure bg"
    );
    // 命名色无法参与混合：越过中点就直接取端点。
    assert_eq!(
        blend_color(Color::White, Color::DarkGray, 0.6),
        Color::White
    );
    assert_eq!(
        blend_color(Color::White, Color::DarkGray, 0.4),
        Color::DarkGray
    );
    assert_eq!(
        lerp_color(Color::Cyan, Color::Rgb(1, 2, 3), 0.99),
        Color::Rgb(1, 2, 3)
    );
}

#[test]
fn a_toast_failure_is_the_theme_red_toned_toward_dim() {
    // 提示条属于安静的界面——信息行用暗色——所以失败行取主题红，往暗色
    // 拉一把：一眼仍是红，但绝不像错误圆点那么响（docs/ui/toast.md）。
    let channel_range = |color: Color| {
        let (r, g, b) = rgb_triplet(color);
        r.max(g).max(b) - r.min(g).min(b)
    };
    let squared_distance = |a: Color, b: Color| {
        let ((r0, g0, b0), (r1, g1, b1)) = (rgb_triplet(a), rgb_triplet(b));
        [(r0, r1), (g0, g1), (b0, b1)]
            .into_iter()
            .map(|(x, y)| u32::from(x.abs_diff(y)).pow(2))
            .sum::<u32>()
    };
    for shade in Theme::ALL.into_iter().filter(|entry| *entry != Theme::Ansi) {
        with_theme(shade, || {
            let toast_red = toast_error_color();
            let (r, g, b) = rgb_triplet(toast_red);
            assert!(r > g && r > b, "{shade:?}: still a red: {toast_red:?}");
            assert!(
                channel_range(toast_red) < channel_range(error_color()),
                "{shade:?}: quieter than the error red: {toast_red:?} vs {:?}",
                error_color()
            );
            // 红色通道占优还不够：暗色偏蓝时，偏灰的混合仍能留住红通道。
            // 必须确保颜色在距离上更靠近红色。
            assert!(
                squared_distance(toast_red, error_color())
                    < squared_distance(toast_red, toast_color()),
                "{shade:?}: nearer the red than the dim: {toast_red:?}"
            );
        });
    }
    // 命名色没有分量可混：终端主题保留终端自己的红。
    with_theme(Theme::Ansi, || assert_eq!(toast_error_color(), Color::Red));
}

#[test]
fn a_rendered_cell_takes_the_colours_of_the_active_theme() {
    // 环境调色板的意义就在这里：同一个构造函数，无论当前激活哪个主题，
    // 都画出同一种单元格；切换主题后整屏重绘即可换色，渲染器根本不需要
    // 知道发生过切换。
    let bullet_fg = |shade: Theme| {
        with_theme(shade, || {
            message_lines(Role::System, "notice", 40)[0].spans[0]
                .style
                .fg
        })
    };
    assert_eq!(bullet_fg(Theme::Zeroth), Some(Color::Rgb(0x7F, 0xE9, 0xF5)));
    assert_eq!(
        bullet_fg(Theme::Dracula),
        Some(Color::Rgb(0x8B, 0xE9, 0xFD))
    );
    assert_eq!(bullet_fg(Theme::Ansi), Some(Color::Cyan));
    let bubble_bg =
        |shade: Theme| with_theme(shade, || message_lines(Role::User, "hi", 40)[0].style.bg);
    assert_eq!(bubble_bg(Theme::Latte), Some(Color::Rgb(0xCC, 0xD0, 0xDA)));
    assert_eq!(bubble_bg(Theme::Nord), Some(Color::Rgb(0x3B, 0x42, 0x52)));
}

#[test]
fn tool_output_uses_a_distinct_ink_tier_between_muted_and_dim() {
    // 审计量出的老问题：`text` 与 `text_muted` 相差 ΔE≈7，工具日志看起来
    // 就像“稍微脏一点的回复”。现在输出有独立的调色板角色，亮度严格落在
    // 参数墨色与 `dim` 之间（`docs/ui/tool-streaming.md` 的 *The ink tiers*）。
    for shade in Theme::ALL {
        with_theme(shade, || {
            let output = tool_output_color();
            if !matches!(output, Color::Rgb(..)) {
                return; // ANSI 表没有分量可测
            }
            let muted = tool_args_color();
            let dim = tool_dim_color();
            assert_ne!(output, muted, "{shade:?}: output is not the argument ink");
            assert_ne!(output, dim, "{shade:?}: output is not the hint ink");
            let (output_l, muted_l, dim_l) =
                (brightness(output), brightness(muted), brightness(dim));
            let between = (output_l > muted_l && output_l < dim_l)
                || (output_l < muted_l && output_l > dim_l);
            assert!(
                between,
                "{shade:?}: ink {output_l} is not between muted {muted_l} and dim {dim_l}"
            );
        });
    }
    // 品牌主题选定的这一档在底色上要够清楚，又不能糊进回复正文的墨色里。
    let output = with_theme(Theme::Zeroth, tool_output_color);
    assert_eq!(output, Color::Rgb(0x9E, 0xA3, 0xC7));
    let ratio = contrast_ratio(output, Color::Rgb(0x1E, 0x1E, 0x2E)).expect("RGB");
    assert!((4.5..9.0).contains(&ratio), "tool ink contrast {ratio}");
}

#[test]
fn an_explicit_code_theme_wins_until_it_is_cleared() {
    // `/settings` 里的 *Markdown Catppuccin*：围栏代码固定用 Catppuccin
    // Mocha，而界面其余部分可以换别的主题（`docs/ui/markdown.md`）。
    crate::ui::set_code_theme(None);
    let inherited = with_theme(Theme::Ansi, crate::ui::palette::code_theme);
    assert_eq!(
        inherited,
        CodeTheme::Ansi,
        "no override follows the palette"
    );
    crate::ui::set_code_theme(Some(CodeTheme::CatppuccinMocha));
    let overridden = with_theme(Theme::Ansi, crate::ui::palette::code_theme);
    assert_eq!(overridden, CodeTheme::CatppuccinMocha);
    crate::ui::set_code_theme(None);
    assert_eq!(
        with_theme(Theme::Ansi, crate::ui::palette::code_theme),
        CodeTheme::Ansi,
        "clearing restores the palette"
    );
}

#[test]
fn contrast_ratio_matches_the_wcag_luminance_formula() {
    // WCAG 2.x：(较亮 + 0.05) / (较暗 + 0.05)，基于 sRGB 相对亮度——
    // 两端之间是 21:1，同一颜色对自身是 1:1。
    let black = Color::Rgb(0, 0, 0);
    let white = Color::Rgb(0xFF, 0xFF, 0xFF);
    let ratio = |a, b| contrast_ratio(a, b).expect("two RGB colours");
    assert!((ratio(black, white) - 21.0).abs() < 0.01);
    assert!((ratio(white, black) - 21.0).abs() < 0.01, "order-free");
    assert!((ratio(white, white) - 1.0).abs() < 1e-6);
    // 参考值：#767676 是白底上仍能满足 AA 4.5:1 的最浅灰。
    let grey = ratio(Color::Rgb(0x76, 0x76, 0x76), white);
    assert!(
        (grey - 4.54).abs() < 0.01,
        "#767676 on white is 4.54:1: {grey}"
    );
    // 曾经报出的撞色：Dracula 的注释灰与新增文本标记亮度相同，
    // 文字会直接消失在它自己的高亮里。
    let collision = ratio(Color::Rgb(0x62, 0x72, 0xA4), Color::Rgb(0x39, 0x81, 0x53));
    assert!(collision < 1.05, "{collision}");
    // 终端调色板的颜色没有分量可测（即 ANSI 主题，见 `docs/ui/theme.md`）。
    assert_eq!(contrast_ratio(Color::Green, white), None);
    assert_eq!(contrast_ratio(white, Color::Reset), None);
}

#[test]
fn an_ink_that_already_contrasts_is_untouched() {
    // Dracula 的字符串黄落在新增文本标记上：4.2:1，无需提亮。
    let mark = Color::Rgb(0x39, 0x81, 0x53);
    let yellow = Color::Rgb(0xF1, 0xFA, 0x8C);
    let text = Color::Rgb(0xF8, 0xF8, 0xF2);
    assert_eq!(legible_on(yellow, mark, text, 3.0), yellow);
}

#[test]
fn a_colliding_ink_moves_just_close_enough_to_the_theme_ink() {
    // 报出的撞色：Dracula 注释灰落在绿色标记上，只有 1.0:1。它朝主题正文
    // 移动，直到读得清就停下：结果仍是注释色的浅一号亲戚，而不是正文色。
    let mark = Color::Rgb(0x39, 0x81, 0x53);
    let comment = Color::Rgb(0x62, 0x72, 0xA4);
    let text = Color::Rgb(0xF8, 0xF8, 0xF2);
    let lifted = legible_on(comment, mark, text, 3.0);
    let ratio = contrast_ratio(lifted, mark).unwrap();
    assert!(ratio >= 3.0, "reads: {ratio}");
    assert!(ratio < 3.3, "and no further than it must: {ratio}");
    let (r, _, b) = rgb_triplet(lifted);
    assert!(b > r, "still the comment's blue-grey: {lifted:?}");
}

#[test]
fn an_ink_travels_past_the_theme_ink_when_that_is_not_enough() {
    // Solarized 自带的正文色在新增文本标记上只有 2.6:1；注释色即使一路
    // 提到正文色也还是不够，于是继续朝白色走，直到读得清。
    let mark = Color::Rgb(0x42, 0x62, 0x1B);
    let text = Color::Rgb(0x93, 0xA1, 0xA1);
    assert!(contrast_ratio(text, mark).unwrap() < 3.0);
    let lifted = legible_on(Color::Rgb(0x58, 0x6E, 0x75), mark, text, 3.0);
    assert!(contrast_ratio(lifted, mark).unwrap() >= 3.0, "{lifted:?}");
}

#[test]
fn on_a_light_theme_the_correction_moves_toward_black() {
    // Latte 的墨色深、标记浅，所以“提亮”一个墨色其实是把它压暗：它的
    // 桃色落在浅红标记上只有 1.3:1。目标值若超过 Latte 正文在那里能达到
    // 的 3.4:1，就会越过正文继续走——朝黑色，而不是白色。
    let mark = Color::Rgb(0xE3, 0x92, 0xA6);
    let text = Color::Rgb(0x4C, 0x4F, 0x69);
    let peach = Color::Rgb(0xFE, 0x64, 0x0B);
    let lifted = legible_on(peach, mark, text, 4.5);
    assert!(contrast_ratio(lifted, mark).unwrap() >= 4.5, "{lifted:?}");
    assert!(
        brightness(lifted) < brightness(mark),
        "darker than its ground: {lifted:?}"
    );
}

#[test]
fn a_terminal_palette_colour_is_never_corrected() {
    // ANSI 主题的颜色归终端管：没有分量可测，也就没有东西可纠正。
    let text = Color::Rgb(0xF8, 0xF8, 0xF2);
    assert_eq!(
        legible_on(Color::Green, Color::DarkGray, Color::Reset, 4.5),
        Color::Green
    );
    assert_eq!(
        legible_on(Color::Rgb(0x30, 0x30, 0x30), Color::DarkGray, text, 4.5),
        Color::Rgb(0x30, 0x30, 0x30)
    );
}

#[test]
fn every_theme_has_a_tool_card_background() {
    for shade in Theme::ALL {
        let colors = palette_of(shade);
        // 终端主题把底色交还给终端，其余主题必须自带一个底色。
        if shade == Theme::Ansi {
            assert_eq!(colors.tool_bg, Color::Reset);
        } else {
            assert_ne!(colors.tool_bg, Color::Reset, "{shade:?}");
        }
    }
    assert_eq!(tool_bg_color(), palette().tool_bg);
}
