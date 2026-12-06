//! 图片模块纯的那一半的测试：格子算术、承载标记、两个格式助手，加上两块缓存的规则。
//!
//! `store` 的绘制路径本身由冒烟脚本覆盖，但缓存里“文件变没变”那条规则可以在这里证明——
//! 一个 half-block 的 store 能往 `Buffer` 里画真实的彩色格子，不需要任何终端。
//!
//! 按关注点分成几个子模块；凡是“同一个性质在一批输入上成立”的，写成表驱动的一次断言，而
//! 不是铺开成一堆几乎相同的函数。

use std::sync::MutexGuard;

use ratatui::buffer::Buffer;
use ratatui::layout::{Rect, Size};
use ratatui::style::Color;
use ratatui_image::picker::ProtocolType;
use ratatui_image::{FontSize as PickerFontSize, Resize};

use super::*;

/// 改进程级策略的测试都握着这把锁，否则并行的测试会看见彼此的设置。
fn guard() -> MutexGuard<'static, ()> {
    policy_lock()
}

/// 一块纯色图，任意尺寸（至少一像素）。
fn solid(w: u32, h: u32) -> image::DynamicImage {
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        w.max(1),
        h.max(1),
        image::Rgba([1, 2, 3, 255]),
    ))
}

/// 一格 `(5, 10)` 像素的终端——下面凡是断言行列数的地方都用它。
const FONT: FontSize = (5, 10);

/// 开着图片、half-block、`FONT` 格子的一张策略。
fn halfblock() -> ImagePolicy {
    ImagePolicy {
        show: true,
        available: true,
        max_cols: 120,
        font: FONT,
        auto_resize: true,
        graphics: false,
    }
}

/// 把 `png` 写到 `path`，并把 mtime 钉在纪元后 `secs` 秒。
///
/// 文件系统自己的时钟粒度太粗，同一个测试里的两次写入很容易共用一个时间戳，而 store 要看见
/// 的恰恰是**不一样**的那个。
fn write_at(path: &std::path::Path, png: &[u8], secs: u64) {
    std::fs::write(path, png).unwrap();
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
        .unwrap();
}

/// 一块纯色 PNG——于是编码器吐出的每个 half-block 格子都戴着同一个颜色，断言可以直接点名它。
fn solid_png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(w, h, image::Rgb(rgb)))
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

/// 一帧，正好握着 `placement` 预留的那块——纯的行构造器就是这么发出的：`rows` 行 `cols` 列
/// 空格，每格带着它在那一行的承载标记。
fn reserved_frame(placement: &Placement) -> Buffer {
    let mut buf = Buffer::empty(Rect::new(0, 0, placement.cols, placement.rows));
    for y in 0..placement.rows {
        for x in 0..placement.cols {
            buf.cell_mut((x, y)).unwrap().underline_color = carrier(placement.id, y);
        }
    }
    buf
}

/// `buf` 每个格子戴的那一个前景色；不一致时 `None`——纯色图只画一种颜色，空块画
/// `Color::Reset`。
fn shared_fg(buf: &Buffer) -> Option<Color> {
    let mut cells = buf.content().iter();
    let first = cells.next()?.fg;
    cells.all(|cell| cell.fg == first).then_some(first)
}

// ===== 格子占地 =====

mod footprint {
    use super::*;

    #[test]
    fn fit_cells_agrees_with_the_encoder_to_the_cell() {
        // 预留在这里算（纯函数，按记下的像素尺寸），编码在边界上做（按文件）。两边差一格，
        // 每张图下面就空出一条缝——所以这是一次对着 `ratatui_image` 真实 `Resize::Fit` 的
        // 差分测试，而不是复述一条自拟的公式。
        let fonts = [(10u16, 20u16), (7, 15), (9, 18), (6, 13)];
        let sizes = [
            (1u32, 1u32),
            (32, 32),
            (700, 689),
            (1920, 1080),
            (600, 4000),
            (4000, 600),
            (2, 3000),
        ];
        let budgets = [(60u16, 30u16), (80, 40), (120, 60), (1, 1), (37, 91)];
        for font in fonts {
            for px in sizes {
                for budget in budgets {
                    let ours = fit_cells(px, font, budget);
                    let theirs = Resize::Fit(None).size_for(
                        &solid(px.0, px.1),
                        PickerFontSize::new(font.0, font.1),
                        Size::new(budget.0, budget.1),
                    );
                    assert_eq!(
                        ours,
                        (theirs.width, theirs.height),
                        "格子 {font:?}，像素 {px:?}，框 {budget:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_picture_smaller_than_the_box_keeps_its_natural_size() {
        // Fit 只缩不放：一个 32×32 的图标就是那几格，不是被撑成 120 列的横幅。
        assert_eq!(fit_cells((32, 32), (10, 20), (120, 60)), (4, 2));
    }

    #[test]
    fn the_tighter_of_the_two_axes_decides() {
        // 宽图被列数卡住，高图被行数卡住——两条边各自可能成为瓶颈。
        let (cols, rows) = fit_cells((4000, 600), (10, 20), (60, 30));
        assert_eq!(cols, 60, "列上限生效");
        assert!(rows <= 30, "行数跟着它往下走：{rows}");
        let (cols, rows) = fit_cells((600, 4000), (10, 20), (60, 30));
        assert_eq!(rows, 30, "行上限生效");
        assert!(cols < 60, "宽度让给高度：{cols}");
    }

    #[test]
    fn the_budget_never_exceeds_the_terminal_less_its_gutter() {
        for avail in [0u16, 1, 2, 3, 40, 200] {
            match image_budget(120, avail, FONT) {
                None => assert!(avail <= IMAGE_GUTTER_COLS, "只有放不下时才没有预算"),
                Some((cols, rows)) => {
                    assert!(cols <= avail.saturating_sub(IMAGE_GUTTER_COLS));
                    assert!(cols <= 120);
                    assert!(rows >= 1 && cols >= 1);
                }
            }
        }
        assert_eq!(image_budget(120, 0, FONT), None, "零列的终端");
        assert_eq!(image_budget(120, 1, FONT), None, "只有让出的那两列");
    }

    #[test]
    fn the_row_cap_is_the_column_cap_written_as_a_square_pixel_box() {
        // 行上限把列上限当成一个方形像素框来读，于是一张竖图被自己的高度卡住，而不是把整个
        // 宽度预算花在宽度上、再占几百行去配平。
        let (cols, rows) = image_budget(60, 200, (10, 20)).expect("放得下");
        assert_eq!(cols, 60);
        assert_eq!(rows, 30, "60 列 × 10 像素宽 = 600 像素高 = 30 行");
        let (_, rows) = image_budget(10, 200, (10, 20)).expect("放得下");
        assert_eq!(rows, 5);
    }

    #[test]
    fn image_cells_composes_the_two_steps() {
        assert_eq!(image_cells((32, 32), (10, 20), 120, 80), Some((4, 2)));
        assert_eq!(image_cells((32, 32), (10, 20), 120, 2), None);
    }
}

// ===== 每格的承载标记 =====

mod carrier_marker {
    use super::*;

    #[test]
    fn a_carrier_round_trips_its_id_and_row() {
        for (id, row) in [(1u32, 0u16), (7, 3), (IMAGE_ID_MAX, 255), (42, 17)] {
            assert_eq!(carrier_parts(carrier(id, row)), Some((id, row)));
        }
    }

    #[test]
    fn the_id_and_the_row_are_clamped_rather_than_overflowing() {
        let (id, row) = carrier_parts(carrier(IMAGE_ID_MAX + 1000, 9999)).expect("仍是承载标记");
        assert_eq!((id, row), (IMAGE_ID_MAX, 255));
    }

    #[test]
    fn an_image_carrier_is_never_read_as_a_link_and_vice_versa() {
        // 两个标记共用同一个 24 位通道，靠一个位切开；id 0 是保留给“不是标记”的。
        let image = carrier(3, 2);
        let link = Color::Rgb(0, 0, 3);
        assert_eq!(carrier_parts(image), Some((3, 2)));
        assert_eq!(carrier_parts(link), None, "链接 id 的标记位是 0");
        assert_ne!(image, link);
    }

    #[test]
    fn only_a_flagged_rgb_underline_decodes() {
        for colour in [
            Color::Reset,
            Color::Red,
            Color::Indexed(9),
            Color::Rgb(0, 0, 0),
            Color::Rgb(0x10, 0x20, 0x30),
        ] {
            assert_eq!(carrier_parts(colour), None, "{colour:?}");
        }
        // 带标记位但 id 是 0 的同样是垃圾。
        assert_eq!(carrier_parts(Color::Rgb(0x80, 0, 0)), None);
    }

    #[test]
    fn the_flag_bit_sits_above_any_plausible_link_id() {
        // 两个标记共用一个通道，靠这一个位切开：16 位的 id 字段里能放进 32767 个 id，链接那边
        // 现在用到几千，足够的余量——而且它压在 24 位之内，拖进任何颜色类型都不会被截掉。
        //
        // 这些都是编译期常量，所以钉的是**精确值**而不是「小于某数」：一个 id 上限
        // 挪动、或标记位换了个比特，这里立刻红，而不是等到某张图在真机上被截断。
        const PACKED: u32 = geometry::IMAGE_CARRIER_FLAG | (IMAGE_ID_MAX << 8) | 0xFF;
        assert_eq!(geometry::IMAGE_CARRIER_FLAG, 0x80_0000);
        assert_eq!(IMAGE_ID_MAX, 0x7FFF);
        // 24 位全满，且一位不越界。
        assert_eq!(PACKED, 0x00FF_FFFF);
    }
}

// ===== 放置去重表与策略 =====

mod placement_registry {
    use super::*;

    #[test]
    fn the_same_picture_at_the_same_size_is_one_placement() {
        let _g = guard();
        set_policy(halfblock());
        let a = place("/tmp/pic.png", (100, 60), 100).expect("放得下");
        let b = place("/tmp/pic.png", (100, 60), 100).expect("放得下");
        assert_eq!(a.id, b.id, "同一文件同一尺寸共用一个 id");
        // 换个终端宽度、于是换个格子数，就是另一块：画的东西不一样。
        assert_eq!(
            place("/tmp/wide.png", (3200, 2000), 200),
            place("/tmp/wide.png", (3200, 2000), 400),
            "比上限还宽的终端不再改变格子数，所以还是同一块"
        );
        let wide = place("/tmp/wide.png", (3200, 2000), 120).expect("放得下");
        let narrow = place("/tmp/wide.png", (3200, 2000), 40).expect("放得下");
        assert_ne!(narrow.id, wide.id, "更窄的终端是另一块，于是边界会重新编码");
        assert!(narrow.cols < wide.cols);
        assert_eq!(placement(a.id).map(|p| p.id), Some(a.id));
        set_policy(ImagePolicy::default());
    }

    #[test]
    fn place_in_fits_a_box_and_never_exceeds_it() {
        let _g = guard();
        set_policy(halfblock());
        let tall = place_in("/tmp/tall.png", (600, 4000), 100, 6).expect("放得下");
        assert!(tall.rows <= 6, "行数被调用方给的框卡住：{}", tall.rows);
        assert!(tall.cols >= 1);
        assert_eq!(
            place_in("/tmp/tall.png", (600, 4000), 100, 0),
            None,
            "零行的框"
        );
        set_policy(ImagePolicy::default());
    }

    #[test]
    fn nothing_is_reserved_while_images_are_off() {
        let _g = guard();
        for policy in [
            ImagePolicy {
                show: false,
                ..halfblock()
            },
            ImagePolicy {
                available: false,
                ..halfblock()
            },
        ] {
            set_policy(policy);
            assert_eq!(place("/tmp/pic.png", (100, 60), 100), None);
            assert_eq!(place_in("/tmp/pic.png", (100, 60), 100, 40), None);
        }
        set_policy(ImagePolicy::default());
    }

    #[test]
    fn a_scrolling_frame_reserves_nothing() {
        let _g = guard();
        set_policy(halfblock());
        assert!(!in_scrolling_frame());
        {
            let _frame = scrolling_frame();
            assert!(in_scrolling_frame());
            assert_eq!(
                place("/tmp/pic.png", (100, 60), 100),
                None,
                "滚动中的一帧不留行：图会在下一帧以另一个位置重画"
            );
        }
        assert!(
            place("/tmp/pic.png", (100, 60), 100).is_some(),
            "帧过了就恢复"
        );
        set_policy(ImagePolicy::default());
    }

    #[test]
    fn a_relative_image_path_resolves_against_the_work_dir() {
        // 一条 `read`/粘贴记下的可能是相对路径（工作区里的 `assets/crest.png`）。绘制边界
        // 必须先把它接到会话的工作目录上，否则编码器打开的是**进程**的当前目录——那是启动
        // 时的地方，不是用户正在干活的地方。
        let _g = guard();
        set_policy(halfblock());
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("assets");
        std::fs::create_dir_all(&sub).unwrap();
        let file = sub.join("crest.png");
        write_at(&file, &solid_png(100, 60, [0, 255, 0]), 1_000_000);

        set_work_dir(Some(dir.path().to_path_buf()));
        assert_eq!(resolve_image_path("assets/crest.png"), file);
        let placement = place("assets/crest.png", (100, 60), 100).expect("预留了");
        let mut store = ImageStore::with_protocol(ProtocolType::Halfblocks, FONT);
        let mut frame = reserved_frame(&placement);
        store.stamp(&mut frame);
        assert_eq!(shared_fg(&frame), Some(Color::Rgb(0, 255, 0)));

        set_work_dir(None);
        set_policy(ImagePolicy::default());
    }
}
// ===== 文件没了的图 =====

mod missing_pictures {
    use super::*;

    #[test]
    fn a_picture_the_boundary_found_missing_reserves_no_rows() {
        let _g = guard();
        set_policy(halfblock());
        let path = "/tmp/definitely-gone-zeroth.png";
        assert!(
            place(path, (100, 60), 100).is_some(),
            "还没查过：按有图预留"
        );
        remember_missing(path);
        assert!(known_missing(path));
        assert_eq!(place(path, (100, 60), 100), None, "查过没有，就不留行");
        set_policy(ImagePolicy::default());
    }

    #[test]
    fn a_recheck_marks_what_it_cannot_find_and_restores_what_it_can() {
        let _g = guard();
        set_policy(halfblock());
        let gone = "/tmp/zeroth-recheck-gone.png";
        let back = "/tmp/zeroth-recheck-back.png";
        remember_missing(gone);
        remember_missing(back);

        recheck_pictures([gone, back], |path| {
            (path == back).then_some((100u32, 60u32))
        });
        assert!(known_missing(gone), "还是找不到");
        assert!(!known_missing(back), "找到了，于是重新按有图预留");
        assert!(place(back, (100, 60), 100).is_some());
        set_policy(ImagePolicy::default());
    }

    #[test]
    fn the_default_policy_draws_nothing_until_the_boundary_reports_in() {
        // 启动时的那份默认策略“什么都没确认”：不画，于是第一帧不会为一个还不知道画不画得
        // 出来的终端预留行。
        let _g = guard();
        assert!(!ImagePolicy::default().available, "终端能不能画还没确认");
        assert!(ImagePolicy::default().show, "行本身是开着的");
        set_policy(ImagePolicy::default());
        assert_eq!(place("/tmp/pic.png", (100, 60), 100), None);
        set_policy(ImagePolicy::default());
    }

    #[test]
    fn native_mascot_graphics_require_an_available_graphics_protocol() {
        let _g = guard();
        set_policy(ImagePolicy {
            graphics: false,
            ..halfblock()
        });
        // half-block 兜底画的不是原生图形。
        assert!(!graphics_available());
        set_policy(ImagePolicy {
            graphics: true,
            ..halfblock()
        });
        assert!(graphics_available());
        // 连行都关掉时，即便有协议也不走原生图。
        set_policy(ImagePolicy {
            show: false,
            ..halfblock()
        });
        assert!(!graphics_available());
        set_policy(ImagePolicy::default());
    }
}

// ===== 两个格式助手 =====

mod format_helpers {
    use super::*;

    #[test]
    fn read_image_size_reads_the_tools_own_fact_line() {
        // 真行由模型层的格式器产出，所以这里直接问它要一条——而不是手抄一份可能早就变了的
        // 文案。
        let output = zeroth_model::types::format_read_image("JPEG", 700, 689, 64 * 1024);
        assert_eq!(read_image_size(&output), Some((700, 689)), "{output}");
        assert_eq!(
            read_image_size("Read image (PNG, 512x512, 17 KB)"),
            Some((512, 512))
        );
        assert_eq!(read_image_size("Read 12 lines"), None);
    }

    #[test]
    fn only_an_image_reads_output_reports_a_size() {
        // 文本 read 渲染成带行号的源码，一行 `12 max=3x4` 否则也会被读成一张 3×4 的图，然后
        // 为一个根本没有像素的文件预留行。
        assert_eq!(read_image_size("    12 let max = 3x4;"), None);
        assert_eq!(
            read_image_size("     1 grid = 1920x1080\n     2 done"),
            None,
            "带行号的源码行不是事实行"
        );
        assert_eq!(read_image_size(""), None);
    }

    #[test]
    fn read_image_size_takes_the_first_pair_so_a_resized_read_still_fits() {
        // 缩过的 read 先报文件自己的尺寸、再报缩小后的——画出来的画的是文件。
        assert_eq!(
            read_image_size(
                "Read image (PNG, 4000x3000, 4.6 MB, resized to 2000x1500 for the model)"
            ),
            Some((4000, 3000))
        );
    }

    #[test]
    fn resize_target_shrinks_only_and_keeps_the_aspect() {
        // 面积上限单独看，所以这里先把面积关掉，量的是**边长**这一半。
        let edges = |px| resize_target_within(px, 2000, 0);
        assert_eq!(edges((1024, 768)), None, "本来就够小");
        assert_eq!(edges((2000, 2000)), None, "正好装得下");
        assert_eq!(edges((4000, 3000)), Some((2000, 1500)));
        assert_eq!(edges((600, 8000)), Some((150, 2000)));
        assert_eq!(edges((10_000, 1)), Some((2000, 1)), "绝不为零");
    }

    #[test]
    fn the_area_bound_tightens_a_square_picture_the_edge_cap_would_let_through() {
        // 边长上限管不住面积：2000×2000 仍是 400 万像素、解码时 16 MB。方形图因此被面积上限
        // 再收一次，而瘦长图不受影响。
        let square = resize_target((2000, 2000), 2000).expect("被面积收");
        assert!(u64::from(square.0) * u64::from(square.1) <= AUTO_RESIZE_MAX_AREA_PIXELS);
        assert_eq!(resize_target((2000, 700), 2000), None, "在两边上限之内");
    }

    #[test]
    fn the_image_memory_budget_has_a_floor_and_an_escape_hatch() {
        assert_eq!(image_memory_budget(None), IMAGE_MEMORY_DEFAULT_BYTES);
        assert_eq!(image_memory_budget(Some("0")), 0, "0 表示不限");
        assert_eq!(image_memory_budget(Some(" 4096 ")), 4096);
        for junk in ["", "  ", "nonsense", "-1"] {
            assert_eq!(
                image_memory_budget(Some(junk)),
                IMAGE_MEMORY_DEFAULT_BYTES,
                "{junk:?} 退回默认"
            );
        }
    }
}

// ===== 终端检测里纯的那几个判定 =====

mod detection {
    use super::*;

    #[test]
    fn the_protocol_override_names_every_encoder_this_build_has() {
        for (name, wanted) in [
            ("kitty", ProtocolType::Kitty),
            ("KITTY", ProtocolType::Kitty),
            (" halfblocks ", ProtocolType::Halfblocks),
            ("half-blocks", ProtocolType::Halfblocks),
            ("blocks", ProtocolType::Halfblocks),
            ("sixel", ProtocolType::Sixel),
            ("iterm2", ProtocolType::Iterm2),
            ("iterm", ProtocolType::Iterm2),
        ] {
            assert_eq!(protocol_from_name(name), Some(wanted), "{name:?}");
        }
        for junk in ["", "nonsense", "sixel2"] {
            assert_eq!(protocol_from_name(junk), None, "{junk:?}");
        }
    }

    #[test]
    fn the_protocol_override_can_turn_pictures_off() {
        for off in ["none", "OFF", "disabled"] {
            assert!(protocol_off(off), "{off:?}");
        }
        for on in ["kitty", "sixel", ""] {
            assert!(!protocol_off(on), "{on:?}");
        }
        // 与闸门的写法呼应：两者都会关掉每一处绘制，含侧栏的固定图案。
        for off in ["0", "false", "no", "off"] {
            assert!(images_disabled(Some(off)), "{off:?}");
        }
        assert!(!images_disabled(None));
        assert!(!images_disabled(Some("1")));
    }

    #[test]
    fn the_cell_size_override_parses_wxh() {
        assert_eq!(parse_cell_size("9x18"), Some((9, 18)));
        assert_eq!(parse_cell_size(" 10 X 20 "), Some((10, 20)));
        for junk in ["", "9", "9x", "x18", "0x18", "9x0", "a x b"] {
            assert_eq!(parse_cell_size(junk), None, "{junk:?}");
        }
    }

    #[test]
    fn a_multiplexer_is_recognised_from_either_side() {
        // 会话变量有值就算（zellij 的 `ZELLIJ` 是 `0`）；`TERM` 写 tmux/screen 也算。
        assert!(under_multiplexer(
            None,
            &[Some("/tmp/tmux-501/default,1,0")]
        ));
        assert!(under_multiplexer(None, &[None, Some("pts-0.host")]));
        assert!(under_multiplexer(None, &[None, None, Some("0")]));
        assert!(under_multiplexer(
            Some("tmux-256color"),
            &[None, None, None]
        ));
        assert!(under_multiplexer(
            Some("screen.xterm-256color"),
            &[None, None, None]
        ));
        assert!(!under_multiplexer(
            Some("xterm-256color"),
            &[None, None, None]
        ));
        assert!(
            !under_multiplexer(None, &[Some(""), None, None]),
            "空值不算"
        );
    }

    #[test]
    fn the_terminal_is_asked_only_where_its_answer_could_change_the_protocol() {
        // 只在猜成 half-block、没被钉住、不在多路复用器里、且不是认不了转义序列的控制台时才问。
        let asks = |guessed, forced, mux, term| graphics_query_wanted(guessed, forced, mux, term);
        assert!(asks(
            ProtocolType::Halfblocks,
            false,
            false,
            Some("xterm-256color")
        ));
        assert!(asks(ProtocolType::Halfblocks, false, false, None));
        assert!(
            !asks(ProtocolType::Kitty, false, false, Some("xterm")),
            "已经知道"
        );
        assert!(
            !asks(ProtocolType::Halfblocks, true, false, Some("xterm")),
            "被钉住了"
        );
        assert!(
            !asks(ProtocolType::Halfblocks, false, true, Some("xterm")),
            "多路复用器"
        );
        for console in ["linux", "dumb"] {
            assert!(
                !asks(ProtocolType::Halfblocks, false, false, Some(console)),
                "{console}"
            );
        }
    }

    /// 一份启动读取的回答。
    fn reply(kitty: Option<bool>, version: Option<&str>) -> GraphicsReply {
        GraphicsReply {
            kitty,
            version: version.map(str::to_string),
        }
    }

    #[test]
    fn a_kitty_ok_upgrades_the_half_block_fallback_and_nothing_else() {
        let ok = reply(Some(true), None);
        assert_eq!(
            protocol_after_reply(ProtocolType::Halfblocks, &ok, false),
            ProtocolType::Kitty
        );
        // 环境已经给出的答案不会被一次回答改掉。
        for settled in [
            ProtocolType::Kitty,
            ProtocolType::Sixel,
            ProtocolType::Iterm2,
        ] {
            assert_eq!(protocol_after_reply(settled, &ok, false), settled);
        }
        // 没人回答、或者回答的是“不行”，都是原地不动。
        for answer in [reply(None, None), reply(Some(false), None)] {
            assert_eq!(
                protocol_after_reply(ProtocolType::Halfblocks, &answer, false),
                ProtocolType::Halfblocks
            );
        }
    }

    #[test]
    fn the_answering_terminals_own_name_decides_the_placeholder_blacklist() {
        // WezTerm 与 Konsole 对支持性查询答 `OK`，却不画 unicode 占位符——本 crate 唯一发的
        // 那种 kitty 放置。
        let ok = reply(Some(true), None);
        for name in ["WezTerm 20240203-110809", "Konsole 24.08"] {
            let answer = reply(Some(true), Some(name));
            assert_eq!(
                protocol_after_reply(ProtocolType::Halfblocks, &answer, false),
                ProtocolType::Halfblocks,
                "{name}"
            );
        }
        // 它报了名字，就信它报的，而不是环境里的变量——herdr 会把那两个变量留在窗格里，而回答
        // 的其实是它自己的模拟器。
        let ghostty = reply(Some(true), Some("libghostty"));
        assert_eq!(
            protocol_after_reply(ProtocolType::Halfblocks, &ghostty, true),
            ProtocolType::Kitty,
            "终端自报的名字压过环境"
        );
        // 没报名字时才看环境。
        assert_eq!(
            protocol_after_reply(ProtocolType::Halfblocks, &ok, true),
            ProtocolType::Halfblocks
        );
    }

    #[test]
    fn kitty_and_ghostty_announce_themselves_and_nothing_else_does() {
        assert!(kitty_from_env(None, None, true), "KITTY_WINDOW_ID 就够了");
        for name in ["xterm-kitty", "ghostty"] {
            assert!(kitty_from_env(Some(name), None, false), "{name} 在 TERM 里");
        }
        assert!(kitty_from_env(None, Some("ghostty"), false));
        for (term, program) in [
            (Some("xterm-256color"), None),
            (None, Some("Apple_Terminal")),
            (Some("screen"), Some("tmux")),
        ] {
            assert!(
                !kitty_from_env(term, program, false),
                "{term:?}/{program:?}"
            );
        }
    }

    #[test]
    fn the_retransmit_gate_is_off_unless_asked_for() {
        // 与其他闸门相反：这一项默认关，任何“真”写法都算开。
        for value in [
            None,
            Some(""),
            Some("0"),
            Some("false"),
            Some("no"),
            Some("off"),
        ] {
            assert!(!retransmit_forced(value), "{value:?}");
        }
        for value in [
            Some("1"),
            Some("true"),
            Some("yes"),
            Some("on"),
            Some("anything"),
        ] {
            assert!(retransmit_forced(value), "{value:?}");
        }
    }
}

// ===== 发给模型之前的缩小 =====

mod downscale {
    use super::*;

    /// 一张有明显层次的图：纯色图缩完几乎还是纯色，量不出尺寸之外的东西。
    fn gradient(w: u32, h: u32) -> image::DynamicImage {
        image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8])
        }))
    }

    /// `gradient` 的 PNG 字节。
    pub(super) fn png_of(w: u32, h: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        gradient(w, h)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn jpeg_of(w: u32, h: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        gradient(w, h)
            .to_rgb8()
            .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
                &mut out, 85,
            ))
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn an_oversized_picture_shrinks_and_keeps_its_format() {
        let bytes = png_of(3000, 2000);
        let small = downscale_to(&bytes, image::ImageFormat::Png, 2000).expect("被缩");
        assert_eq!(small.size, resize_target((3000, 2000), 2000).expect("收缩"));
        assert_eq!(small.format, image::ImageFormat::Png);
        assert!(
            small.bytes.len() < bytes.len(),
            "重编码之后还更小，否则不采用"
        );
    }

    #[test]
    fn a_jpeg_stays_a_jpeg_because_a_photo_as_png_grows() {
        // 照片存成 PNG 会长，而这次缩图是为省字节——方向不能做反。
        let bytes = jpeg_of(3000, 2000);
        let small = downscale_to(&bytes, image::ImageFormat::Jpeg, 2000).expect("被缩");
        assert_eq!(small.format, image::ImageFormat::Jpeg);
        assert_eq!(small.size, resize_target((3000, 2000), 2000).expect("收缩"));
        assert!(small.bytes.len() < bytes.len());
    }

    #[test]
    fn a_picture_already_inside_the_cap_is_sent_untouched() {
        let bytes = png_of(100, 80);
        assert!(downscale_to(&bytes, image::ImageFormat::Png, 2000).is_none());
    }

    #[test]
    fn the_setting_is_what_decides_whether_a_picture_is_downscaled_at_all() {
        let _g = guard();
        let bytes = png_of(3000, 2000);
        set_policy(ImagePolicy {
            auto_resize: false,
            ..ImagePolicy::default()
        });
        assert!(downscale_for_model(&bytes, image::ImageFormat::Png).is_none());
        set_policy(ImagePolicy {
            auto_resize: true,
            ..ImagePolicy::default()
        });
        assert!(downscale_for_model(&bytes, image::ImageFormat::Png).is_some());
        set_policy(ImagePolicy::default());
    }
}
// ===== 按目标尺寸解码 =====

mod fitted_decode {
    use super::*;

    /// 一张有层次的图：每个像素都不同，尺寸或颜色上的差错立刻看得出来。
    fn grid(w: u32, h: u32) -> image::RgbaImage {
        image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([
                (x * 37 % 256) as u8,
                (y * 53 % 256) as u8,
                ((x ^ y) * 11 % 256) as u8,
                if (x + y) % 3 == 0 { 128 } else { 255 },
            ])
        })
    }

    /// 逐目标像素求面积平均的朴素实现——流式解码器的参照物。
    ///
    /// 按**重叠面积**加权：每个目标像素是它覆盖的那块源区域的面积平均，与真实现同一个加权
    /// 方案，只有内存占用的差别（这里把整张源图拿在手里）。
    fn naive_average(src: &image::RgbaImage, tw: u32, th: u32) -> image::RgbaImage {
        let (sw, sh) = src.dimensions();
        let (x_scale, y_scale) = (f64::from(sw) / f64::from(tw), f64::from(sh) / f64::from(th));
        let mut out = image::RgbaImage::new(tw, th);
        for ty in 0..th {
            for tx in 0..tw {
                let (left, right) = (f64::from(tx) * x_scale, f64::from(tx + 1) * x_scale);
                let (top, bottom) = (f64::from(ty) * y_scale, f64::from(ty + 1) * y_scale);
                let (mut sum, mut total) = ([0f64; 4], 0f64);
                for sy in 0..sh {
                    let overlap_y =
                        (f64::from(sy + 1).min(bottom) - f64::from(sy).max(top)).max(0.0);
                    if overlap_y == 0.0 {
                        continue;
                    }
                    for sx in 0..sw {
                        let overlap_x =
                            (f64::from(sx + 1).min(right) - f64::from(sx).max(left)).max(0.0);
                        let area = overlap_x * overlap_y;
                        if area == 0.0 {
                            continue;
                        }
                        let px = src.get_pixel(sx, sy).0;
                        for c in 0..4 {
                            sum[c] += area * f64::from(px[c]);
                        }
                        total += area;
                    }
                }
                let px = out.get_pixel_mut(tx, ty);
                for c in 0..4 {
                    px.0[c] = (sum[c] / total.max(f64::EPSILON)).round() as u8;
                }
            }
        }
        out
    }

    /// 两图逐像素比较，允许取整差一两个单位。
    fn assert_close(actual: &image::RgbaImage, expected: &image::RgbaImage, what: &str) {
        assert_eq!(actual.dimensions(), expected.dimensions(), "{what}：尺寸");
        for (a, b) in actual.pixels().zip(expected.pixels()) {
            for c in 0..4 {
                let (a, b) = (i32::from(a.0[c]), i32::from(b.0[c]));
                assert!((a - b).abs() <= 2, "{what}：{a} 与 {b} 差太多");
            }
        }
    }

    fn png_of(image: &image::DynamicImage) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn fit_box_agrees_with_the_encoders_own_fit() {
        for px in [
            (1u32, 1u32),
            (32, 32),
            (700, 689),
            (1920, 1080),
            (600, 4000),
        ] {
            for box_px in [(100u32, 100u32), (1200, 700), (37, 91), (1, 1)] {
                let ours = fit_box(px, box_px);
                let theirs = Resize::Fit(None).size_for(
                    &solid(px.0, px.1),
                    PickerFontSize::new(1, 1),
                    Size::new(
                        u16::try_from(box_px.0).unwrap_or(u16::MAX),
                        u16::try_from(box_px.1).unwrap_or(u16::MAX),
                    ),
                );
                assert_eq!(
                    ours,
                    (u32::from(theirs.width), u32::from(theirs.height)),
                    "{px:?} → {box_px:?}"
                );
            }
        }
    }

    #[test]
    fn a_downsampler_at_the_source_size_is_an_exact_copy() {
        let src = grid(7, 5);
        let mut down = Downsampler::new((7, 5), (7, 5));
        for row in src.rows() {
            let bytes: Vec<u8> = row.flat_map(|px| px.0).collect();
            down.push_row(&bytes);
        }
        assert_eq!(down.finish(), src);
    }

    #[test]
    fn a_downsampler_halves_by_averaging_each_two_by_two_block() {
        let src = image::RgbaImage::from_raw(
            2,
            2,
            vec![
                0, 0, 0, 255, 100, 100, 100, 255, 50, 50, 50, 255, 150, 150, 150, 255,
            ],
        )
        .unwrap();
        let mut down = Downsampler::new((2, 2), (1, 1));
        for row in src.rows() {
            let bytes: Vec<u8> = row.flat_map(|px| px.0).collect();
            down.push_row(&bytes);
        }
        assert_eq!(down.finish().get_pixel(0, 0).0, [75, 75, 75, 255]);
    }

    #[test]
    fn a_downsampler_weights_a_fractional_overlap_by_its_area() {
        // 3 列缩到 2 列：中间那个源像素各占两个目标像素的一半。
        let src =
            image::RgbaImage::from_raw(3, 1, vec![0, 0, 0, 255, 60, 60, 60, 255, 30, 30, 30, 255])
                .unwrap();
        let mut down = Downsampler::new((3, 1), (2, 1));
        down.push_row(src.as_raw());
        let out = down.finish();
        assert_eq!(out.dimensions(), (2, 1));
        // 每个目标像素的权重之和为 1：左边是 0 的各 2/3 加 60 的 1/3；右边是 60 的 1/3 加 30
        // 的 2/3。中间那个像素按面积各分一半，所以两边的分母并不相同。
        assert_eq!(out.get_pixel(0, 0).0, [20, 20, 20, 255]);
        assert_eq!(out.get_pixel(1, 0).0, [40, 40, 40, 255]);
    }

    #[test]
    fn a_downsampler_matches_the_naive_area_average_at_an_awkward_ratio() {
        let src = grid(97, 61);
        for target in [(40u32, 25u32), (13, 8), (97, 61), (1, 1)] {
            let mut down = Downsampler::new((97, 61), target);
            for row in src.rows() {
                let bytes: Vec<u8> = row.flat_map(|px| px.0).collect();
                down.push_row(&bytes);
            }
            assert_close(
                &down.finish(),
                &naive_average(&src, target.0, target.1),
                "97×61",
            );
        }
    }

    #[test]
    fn decode_png_fitted_shrinks_to_the_target_the_caller_picks() {
        let png = png_of(&image::DynamicImage::ImageRgba8(grid(200, 120)));
        let fitted =
            decode_png_fitted(std::io::Cursor::new(&png[..]), |_| (40, 24)).expect("流式解码");
        assert_eq!((fitted.width(), fitted.height()), (40, 24));
        assert_close(
            &fitted.to_rgba8(),
            &naive_average(&grid(200, 120), 40, 24),
            "200×120 → 40×24",
        );
    }

    #[test]
    fn decode_png_fitted_at_the_source_size_is_the_whole_picture() {
        let src = grid(9, 4);
        let png = png_of(&image::DynamicImage::ImageRgba8(src.clone()));
        let fitted = decode_png_fitted(std::io::Cursor::new(&png[..]), |px| px).expect("流式解码");
        assert_eq!(fitted.to_rgba8(), src);
    }

    #[test]
    fn decode_png_fitted_reads_every_colour_type_the_format_has() {
        // 每种布局都应当被读成正确的 RGBA（灰度展开成三份，alpha 保住）。
        let cases: Vec<(&str, image::DynamicImage, [u8; 4])> = vec![
            (
                "gray",
                image::DynamicImage::ImageLuma8(image::GrayImage::from_pixel(
                    2,
                    2,
                    image::Luma([80]),
                )),
                [80, 80, 80, 255],
            ),
            (
                "gray+alpha",
                image::DynamicImage::ImageLumaA8(image::GrayAlphaImage::from_pixel(
                    2,
                    2,
                    image::LumaA([80, 40]),
                )),
                [80, 80, 80, 40],
            ),
            (
                "rgb",
                image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                    2,
                    2,
                    image::Rgb([1, 2, 3]),
                )),
                [1, 2, 3, 255],
            ),
            (
                "rgba",
                image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                    2,
                    2,
                    image::Rgba([1, 2, 3, 4]),
                )),
                [1, 2, 3, 4],
            ),
        ];
        for (name, image, wanted) in cases {
            let png = png_of(&image);
            let fitted = decode_png_fitted(std::io::Cursor::new(&png[..]), |px| px)
                .unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(fitted.to_rgba8().get_pixel(0, 0).0, wanted, "{name}");
        }
    }

    #[test]
    fn decode_png_fitted_refuses_what_is_not_a_png() {
        assert!(
            decode_png_fitted(std::io::Cursor::new(b"not a picture".as_slice()), |px| px).is_err()
        );
        let jpeg = {
            let mut out = std::io::Cursor::new(Vec::new());
            solid(8, 8)
                .to_rgb8()
                .write_with_encoder(image::codecs::jpeg::JpegEncoder::new(&mut out))
                .unwrap();
            out.into_inner()
        };
        assert!(decode_png_fitted(std::io::Cursor::new(jpeg.as_slice()), |px| px).is_err());
    }

    #[test]
    fn decode_png_fitted_declines_an_interlaced_picture() {
        // 隔行图的行是乱序到的，流式解码器不接受——调用方退回整张解码。
        // `png` 写不出隔行图，所以写一张普通的再把 IHDR 里那一个字节改成 1（Adam7）。
        let mut png = png_of(&image::DynamicImage::ImageRgba8(grid(4, 4)));
        png[28] = 1; // IHDR 的 interlace 方法
        resign_header(&mut png);
        let header = png::Decoder::new(std::io::Cursor::new(&png[..]))
            .read_info()
            .expect("头仍然解析得开");
        assert!(header.info().interlaced, "改动生效了");
        let err = decode_png_fitted(std::io::Cursor::new(&png[..]), |px| px).expect_err("拒绝");
        assert!(err.contains("interlaced"), "{err}");
    }

    #[test]
    fn decode_png_fitted_expands_a_palette_picture() {
        let png = {
            let mut out = std::io::Cursor::new(Vec::new());
            let mut encoder = png::Encoder::new(&mut out, 2, 2);
            encoder.set_color(png::ColorType::Indexed);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_palette(vec![255, 0, 0, 0, 255, 0]);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[0, 1, 1, 0]).unwrap();
            drop(writer);
            out.into_inner()
        };
        let fitted =
            decode_png_fitted(std::io::Cursor::new(&png[..]), |px| px).expect("展开调色板");
        assert_eq!(fitted.to_rgba8().get_pixel(0, 0).0, [255, 0, 0, 255]);
    }

    #[test]
    fn a_header_past_the_streaming_bound_is_refused_before_a_row_is_read() {
        // 流式从不持有整张图，所以这条界管的是**时间**：一个声称 20000×20000 的头在读到第一
        // 行之前就被拒绝。
        let mut png = {
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(grid(4, 4))
                .write_to(&mut out, image::ImageFormat::Png)
                .unwrap();
            out.into_inner()
        };
        png[16..20].copy_from_slice(&20_000u32.to_be_bytes());
        png[20..24].copy_from_slice(&20_000u32.to_be_bytes());
        resign_header(&mut png);
        let err = decode_png_fitted(std::io::Cursor::new(&png[..]), |px| px).expect_err("拒绝");
        assert!(err.contains("pixels"), "{err}");
        assert!(u64::from(20_000u32) * 20_000 > FIT_MAX_SOURCE_PIXELS);
    }

    /// 改完 `IHDR` 的尺寸之后重算它的 CRC，否则解码器在读尺寸之前就报错——于是测试测到的是
    /// 那条界，而不是 CRC。
    fn resign_header(png: &mut [u8]) {
        let crc = crc32(&png[12..29]);
        png[29..33].copy_from_slice(&crc.to_be_bytes());
    }

    /// PNG 的 CRC-32（反射多项式 `0xEDB88320`）。
    fn crc32(data: &[u8]) -> u32 {
        let mut table = [0u32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *slot = c;
        }
        let mut crc = 0xFFFF_FFFFu32;
        for byte in data {
            crc = table[((crc ^ u32::from(*byte)) & 0xFF) as usize] ^ (crc >> 8);
        }
        crc ^ 0xFFFF_FFFF
    }

    #[test]
    fn a_whole_decode_is_refused_past_fifty_megapixels() {
        // 整张解码是每像素四字节常驻，所以非 PNG 的路径先问：7000×7000（49 MP）解，
        // 7100×7100（50.4 MP）直接拒，而不是先把它装进内存去发现不该装。
        assert!(whole_decode_fits((7000, 7000)));
        assert!(!whole_decode_fits((7100, 7100)));
        assert_eq!(WHOLE_DECODE_MAX_PIXELS, 50_000_000);
    }
}

// ===== 载荷缓存 =====

mod payload_cache {
    use super::*;

    #[test]
    fn the_key_names_the_file_its_state_and_the_cap() {
        let path = std::path::Path::new("/tmp/a.png");
        let base = payload_cache_key(path, 100, 5, 2000);
        assert_eq!(base, payload_cache_key(path, 100, 5, 2000), "确定的");
        for (label, other) in [
            (
                "路径",
                payload_cache_key(std::path::Path::new("/tmp/b.png"), 100, 5, 2000),
            ),
            ("大小", payload_cache_key(path, 101, 5, 2000)),
            ("mtime", payload_cache_key(path, 100, 6, 2000)),
            ("上限", payload_cache_key(path, 100, 5, 1000)),
        ] {
            assert_ne!(base, other, "{label} 变了就是另一个键");
        }
        assert!(
            base.len() == 32 && base.chars().all(|c| c.is_ascii_hexdigit()),
            "一个光秃秃的文件名，绝不是路径：{base}"
        );
    }

    /// 一个开着 auto-resize、有载荷缓存目录的会话。
    struct Session {
        _guard: MutexGuard<'static, ()>,
        cache: tempfile::TempDir,
        /// 图所在的那个目录；只为了让临时目录活得比 `path` 久。
        _dir: tempfile::TempDir,
        path: std::path::PathBuf,
    }

    impl Session {
        fn new(auto_resize: bool) -> Self {
            let guard = super::guard();
            let cache = tempfile::tempdir().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("shot.png");
            std::fs::write(&path, png_of(3000, 2000)).unwrap();
            set_payload_cache_dir(Some(cache.path().to_path_buf()));
            set_policy(ImagePolicy {
                auto_resize,
                ..ImagePolicy::default()
            });
            Self {
                _guard: guard,
                cache,
                _dir: dir,
                path,
            }
        }

        fn bytes(&self) -> Vec<u8> {
            std::fs::read(&self.path).unwrap()
        }

        fn sidecars(&self) -> usize {
            std::fs::read_dir(self.cache.path()).unwrap().count()
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            set_payload_cache_dir(None);
            set_policy(ImagePolicy::default());
        }
    }

    fn png_of(w: u32, h: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 40])
        }))
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
        out.into_inner()
    }

    #[test]
    fn a_payload_is_written_once_and_read_back_without_decoding() {
        let session = Session::new(true);
        assert!(
            cached_downscale(&session.path, image::ImageFormat::Png).is_none(),
            "还没有缓存"
        );
        let bytes = session.bytes();
        let first =
            downscale_for_model_at(&session.path, &bytes, image::ImageFormat::Png).expect("被缩");
        assert_eq!(first.size, resize_target((3000, 2000), 2000).expect("收缩"));
        assert_eq!(session.sidecars(), 1, "每张图一个 sidecar");
        let written = std::fs::read_dir(session.cache.path())
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(
            std::fs::read(&written).unwrap(),
            first.bytes,
            "sidecar 就是载荷本身"
        );

        let hit = cached_downscale(&session.path, image::ImageFormat::Png).expect("从磁盘来");
        assert_eq!(
            (hit.bytes, hit.size, hit.format),
            (first.bytes.clone(), first.size, first.format)
        );

        downscale_for_model_at(&session.path, &bytes, image::ImageFormat::Png).expect("被缩");
        assert_eq!(session.sidecars(), 1, "再问一次也不算新的");

        // 文件变了就是另一个键——陈旧的 sidecar 绝不会被端出去。
        std::fs::write(&session.path, png_of(3000, 2001)).unwrap();
        assert!(cached_downscale(&session.path, image::ImageFormat::Png).is_none());
    }

    #[test]
    fn without_a_cache_dir_the_payload_is_computed_and_nothing_is_written() {
        let _g = super::guard();
        set_payload_cache_dir(None);
        set_policy(ImagePolicy {
            auto_resize: true,
            ..ImagePolicy::default()
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.png");
        std::fs::write(&path, png_of(3000, 2000)).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(downscale_for_model_at(&path, &bytes, image::ImageFormat::Png).is_some());
        assert!(cached_downscale(&path, image::ImageFormat::Png).is_none());
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            1,
            "图自己的目录里不生出一个 sidecar"
        );
        set_policy(ImagePolicy::default());
    }

    #[test]
    fn the_setting_off_serves_no_cached_payload_either() {
        let session = Session::new(true);
        let bytes = session.bytes();
        downscale_for_model_at(&session.path, &bytes, image::ImageFormat::Png).expect("缓存了");
        set_policy(ImagePolicy {
            auto_resize: false,
            ..ImagePolicy::default()
        });
        assert!(
            cached_downscale(&session.path, image::ImageFormat::Png).is_none(),
            "开关关了，发的是原件，不管缓存里有什么"
        );
        assert!(downscale_for_model_at(&session.path, &bytes, image::ImageFormat::Png).is_none());
    }

    /// `(名字, 字节, 几天前)` → 淘汰时看到的那种条目。
    fn sidecars(
        rows: &[(&str, u64, u64)],
    ) -> Vec<(std::path::PathBuf, u64, std::time::SystemTime)> {
        let day = std::time::Duration::from_secs(86_400);
        rows.iter()
            .map(|(name, bytes, age)| {
                (
                    std::path::PathBuf::from(format!("/s/images/{name}")),
                    *bytes,
                    std::time::UNIX_EPOCH + day * 400 - day * u32::try_from(*age).unwrap(),
                )
            })
            .collect()
    }

    fn named(paths: &[&str]) -> Vec<std::path::PathBuf> {
        paths
            .iter()
            .map(|name| std::path::PathBuf::from(format!("/s/images/{name}")))
            .collect()
    }

    #[test]
    fn a_cache_with_room_for_the_new_copy_evicts_nothing() {
        let entries = sidecars(&[("a", 10, 9), ("b", 20, 1)]);
        assert!(cache_eviction(&entries, 30, 100).is_empty());
    }

    #[test]
    fn a_full_cache_evicts_the_oldest_just_until_the_copy_fits() {
        // 进来的那份也算在上限里，于是腾出的是**给它**的位置，而不只是给已有的东西。
        let entries = sidecars(&[("old", 40, 30), ("mid", 40, 20), ("new", 40, 1)]);
        assert_eq!(
            cache_eviction(&entries, 20, 140),
            named(&[]),
            "120 已存 + 20 进来正好 140：上限是一个界，不是严格小于"
        );
        assert_eq!(
            cache_eviction(&entries, 20, 130),
            named(&["old"]),
            "多一字节，最旧的走"
        );
        assert_eq!(cache_eviction(&entries, 20, 60), named(&["old", "mid"]));
    }

    #[test]
    fn a_cap_of_zero_means_no_limit() {
        let entries = sidecars(&[("a", 900, 9)]);
        assert_eq!(cache_eviction(&entries, 900, 0), named(&[]));
    }

    #[test]
    fn a_copy_larger_than_the_whole_cap_empties_the_cache_and_no_more() {
        // 什么都腾不出来，那就清空，而副本照样写：上限管的是**留什么**，拒绝缓存等于之后每个
        // 回合都要重新解码一次。
        let entries = sidecars(&[("a", 10, 9), ("b", 10, 1)]);
        assert_eq!(cache_eviction(&entries, 500, 100), named(&["a", "b"]));
    }
}
// ===== 附件缓存 =====

mod attachment_cache {
    use super::*;

    /// 线上带着的那份 `data:` URL——缓存的输出拿它做参照。
    fn data_url(mime: &str, bytes: &[u8]) -> String {
        let mut url = format!("data:{mime};base64,");
        crate::clipboard::base64_encode_into(bytes, &mut url);
        url
    }

    /// 一张有层次的 RGBA 图。
    fn rgba(w: u32, h: u32) -> image::DynamicImage {
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 128) as u8, 7, 255])
        }))
    }

    fn png_of(w: u32, h: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        rgba(w, h)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn jpeg_of(w: u32, h: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        rgba(w, h)
            .to_rgb8()
            .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
                &mut out, 85,
            ))
            .unwrap();
        out.into_inner()
    }

    /// 一个开着默认策略、关掉载荷缓存的会话，带着一把策略锁。
    ///
    /// 关掉载荷缓存，是因为这里量的是**附件缓存**：如果缩图载荷也落在磁盘上，同一个路径的
    /// 两次取键就会在同一份 sidecar 之间打转，断言分不清是谁命中了谁。
    struct Session {
        _guard: MutexGuard<'static, ()>,
        dir: tempfile::TempDir,
    }

    impl Session {
        fn new() -> Self {
            let guard = super::guard();
            set_payload_cache_dir(None);
            set_policy(ImagePolicy::default());
            Self {
                _guard: guard,
                dir: tempfile::tempdir().unwrap(),
            }
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            clear_attachments();
            set_policy(ImagePolicy::default());
        }
    }

    #[test]
    fn an_attachment_is_encoded_once_and_shared_after() {
        let session = Session::new();
        let path = session.dir.path().join("shot.png");
        let png = png_of(100, 80);
        std::fs::write(&path, &png).unwrap();

        let first = attachment_data_url(&path).expect("读得出来的图能编码");
        assert_eq!(first.to_data_url(), data_url("image/png", &png));
        let again = attachment_data_url(&path).expect("还在");
        assert!(
            AttachmentUrl::ptr_eq(&first, &again),
            "之后某个回合共用那一份编码，而不是再造一份"
        );
    }

    #[test]
    fn a_rewritten_attachment_is_encoded_afresh() {
        let session = Session::new();
        let path = session.dir.path().join("shot.png");
        std::fs::write(&path, png_of(100, 80)).unwrap();
        let first = attachment_data_url(&path).expect("编码");

        let replacement = png_of(120, 80);
        std::fs::write(&path, &replacement).unwrap();
        // 同一个时钟刻度内的改写会留下同样的 mtime；把时间戳往前拨，让缓存拿来校验的那一格
        // 像真的编辑一样动起来。
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
            .unwrap();
        let second = attachment_data_url(&path).expect("编码");
        assert!(
            !AttachmentUrl::ptr_eq(&first, &second),
            "变了的文件是新的一条"
        );
        assert_eq!(second.to_data_url(), data_url("image/png", &replacement));
    }

    #[test]
    fn a_missing_attachment_encodes_to_nothing() {
        let session = Session::new();
        let path = session.dir.path().join("gone.png");
        assert!(attachment_data_url(&path).is_none());
        std::fs::write(&path, png_of(10, 10)).unwrap();
        assert!(attachment_data_url(&path).is_some());
        std::fs::remove_file(&path).unwrap();
        assert!(
            attachment_data_url(&path).is_none(),
            "被删掉的图不会从缓存里被端出来"
        );
    }

    #[test]
    fn the_read_tools_payload_is_remembered_for_the_turns_after() {
        // `read` 工具手里已经有一份字节；它发出去的就是之后每个回合要重发的那份，所以它把编码
        // 交给缓存，而不是让下一个请求再读一遍、再编码一遍。
        let session = Session::new();
        let path = session.dir.path().join("shot.jpg");
        let jpeg = jpeg_of(64, 48);
        std::fs::write(&path, &jpeg).unwrap();
        let remembered = remember_attachment(&path, &jpeg, "image/jpeg");
        assert_eq!(remembered.to_data_url(), data_url("image/jpeg", &jpeg));
        let later = attachment_data_url(&path).expect("走缓存");
        assert!(AttachmentUrl::ptr_eq(&remembered, &later));
    }

    #[test]
    fn retain_keeps_only_the_pictures_still_in_the_conversation() {
        let session = Session::new();
        let kept = session.dir.path().join("kept.png");
        let dropped = session.dir.path().join("dropped.png");
        std::fs::write(&kept, png_of(10, 10)).unwrap();
        std::fs::write(&dropped, png_of(12, 10)).unwrap();
        let kept_url = attachment_data_url(&kept).unwrap();
        let dropped_url = attachment_data_url(&dropped).unwrap();

        retain_attachments(&[kept.as_path()]);
        assert!(AttachmentUrl::ptr_eq(
            &kept_url,
            &attachment_data_url(&kept).unwrap()
        ));
        assert!(
            !AttachmentUrl::ptr_eq(&dropped_url, &attachment_data_url(&dropped).unwrap()),
            "上下文不再带着的图就放掉"
        );
        clear_attachments();
        assert!(!AttachmentUrl::ptr_eq(
            &kept_url,
            &attachment_data_url(&kept).unwrap()
        ));
    }

    #[test]
    fn the_cache_is_bounded_by_bytes_and_keeps_the_newest() {
        // 纯的：直接对缓存结构，给一个很小的上限。
        let mut cache = AttachmentCache::with_cap(100);
        let stamp = AttachmentStamp::new(1, 1, true);
        let url = |n: usize| AttachmentUrl::from("x".repeat(n));
        cache.insert("a".into(), stamp, url(60));
        cache.insert("b".into(), stamp, url(60));
        assert!(cache.get("a", stamp).is_none(), "老的那条让了位");
        assert!(cache.get("b", stamp).is_some());
        assert_eq!(cache.bytes(), 60);

        cache.insert("a".into(), stamp, url(30));
        assert!(cache.get("b", stamp).is_some(), "刚碰过：b 是最新的");
        cache.insert("c".into(), stamp, url(40));
        assert!(cache.get("a", stamp).is_none(), "a 是最久没用的");
        assert!(cache.get("b", stamp).is_some() && cache.get("c", stamp).is_some());
        assert_eq!(cache.bytes(), 100, "上限是一个界，不是严格小于");

        cache.insert("big".into(), stamp, url(500));
        assert!(
            cache.get("big", stamp).is_some(),
            "比整个上限还大的图照样留着——它就是下一个回合要发的东西"
        );
        assert!(cache.get("b", stamp).is_none() && cache.get("c", stamp).is_none());
        assert_eq!(cache.bytes(), 500);

        let other = AttachmentStamp::new(2, 1, true);
        assert!(
            cache.get("big", other).is_none(),
            "另一个文件状态（或另一个设置）就是不命中，绝不是端出一张旧图"
        );
    }

    #[test]
    fn streamed_base64_matches_the_slice_encoder() {
        // 流式编码器把小缓冲喂进文件；每个块边界都必须落在切片编码器那三个字节一组的同一位置
        // 上。
        let mut seed = 7u32;
        let bytes: Vec<u8> = (0..200_003)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        for n in (0..=70).chain([4095, 4096, 4097, 49_151, 49_152, 49_153, 200_003]) {
            let mut expected = String::new();
            crate::clipboard::base64_encode_into(&bytes[..n], &mut expected);
            let mut streamed = String::new();
            base64_encode_reader(&bytes[..n], n, &mut streamed).unwrap();
            assert_eq!(streamed, expected, "{n} 字节");
        }
    }

    #[test]
    fn an_oversized_attachment_is_downscaled_before_it_is_encoded() {
        let session = Session::new();
        set_policy(ImagePolicy {
            auto_resize: true,
            ..ImagePolicy::default()
        });
        let path = session.dir.path().join("big.png");
        let png = png_of(3000, 2000);
        std::fs::write(&path, &png).unwrap();
        let small = downscale_to(&png, image::ImageFormat::Png, 2000).expect("被缩");
        assert_eq!(
            &*attachment_data_url(&path).unwrap().to_data_url(),
            data_url("image/png", &small.bytes),
            "发上去的是 2000 像素的那份载荷"
        );

        set_policy(ImagePolicy {
            auto_resize: false,
            ..ImagePolicy::default()
        });
        assert_eq!(
            &*attachment_data_url(&path).unwrap().to_data_url(),
            data_url("image/png", &png),
            "开关关了原件原样上去——条目按设置重新取键"
        );
    }

    #[test]
    fn a_fitting_attachment_goes_up_verbatim_under_its_own_mime() {
        let session = Session::new();
        let path = session.dir.path().join("photo.jpeg");
        let jpeg = jpeg_of(80, 60);
        std::fs::write(&path, &jpeg).unwrap();
        assert_eq!(
            &*attachment_data_url(&path).unwrap().to_data_url(),
            data_url("image/jpeg", &jpeg)
        );
    }

    #[test]
    fn the_mime_follows_the_extension_with_png_as_the_default() {
        let p = std::path::Path::new;
        for (name, mime) in [
            ("a.png", "image/png"),
            ("a.JPG", "image/jpeg"),
            ("a.jpeg", "image/jpeg"),
            ("a.gif", "image/gif"),
            ("a.webp", "image/webp"),
            ("no-extension", "image/png"),
        ] {
            assert_eq!(attachment_mime(p(name)), mime, "{name}");
        }
    }
}

// ===== 编码好的图（store）与“原地改写的文件” =====

mod paint_boundary {
    use super::*;

    #[test]
    fn a_picture_rewritten_in_place_is_re_encoded_from_the_new_bytes() {
        // agent 下载一张图、展示它、原地把它转成别的（同路径、同像素尺寸），然后再读一次。
        // 新的格子预留的是同一个放置（那是去重表的契约），而 store 不能拿文件变化之前编码的
        // 那一张去回答它。
        let _g = guard();
        set_policy(halfblock());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cat.png");
        write_at(&path, &solid_png(100, 60, [255, 0, 0]), 1_000_000);

        let placement = place(path.to_str().unwrap(), (100, 60), 100).expect("预留了");
        assert_eq!((placement.cols, placement.rows), (20, 6));
        let mut store = ImageStore::with_protocol(ProtocolType::Halfblocks, FONT);
        let mut frame = reserved_frame(&placement);
        store.stamp(&mut frame);
        assert_eq!(
            shared_fg(&frame),
            Some(Color::Rgb(255, 0, 0)),
            "第一次画的是红图"
        );

        // 同路径、同尺寸，只有内容和 mtime 不同——一次 `convert -colorspace Gray` 留下的正是
        // 这个样子。
        write_at(&path, &solid_png(100, 60, [0, 128, 0]), 2_000_000);
        let same = place(path.to_str().unwrap(), (100, 60), 100).expect("还是那一块");
        assert_eq!(same.id, placement.id, "去重表仍认它是同一个放置");
        let mut frame = reserved_frame(&same);
        store.stamp(&mut frame);
        assert_eq!(
            shared_fg(&frame),
            Some(Color::Rgb(0, 128, 0)),
            "画的是改写之后的绿图"
        );
        set_policy(ImagePolicy::default());
    }

    #[test]
    fn a_picture_whose_file_is_gone_keeps_drawing_what_was_encoded() {
        // 文件被删掉不等于文件变了：已经编码的那张继续画，而且不每帧重试一次解码。
        let _g = guard();
        set_policy(halfblock());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gone.png");
        write_at(&path, &solid_png(100, 60, [0, 0, 255]), 1_000_000);

        let placement = place(path.to_str().unwrap(), (100, 60), 100).expect("预留了");
        let mut store = ImageStore::with_protocol(ProtocolType::Halfblocks, FONT);
        let mut frame = reserved_frame(&placement);
        store.stamp(&mut frame);
        assert_eq!(shared_fg(&frame), Some(Color::Rgb(0, 0, 255)), "先画出来");

        std::fs::remove_file(&path).unwrap();
        let mut frame = reserved_frame(&placement);
        store.stamp(&mut frame);
        assert_eq!(
            shared_fg(&frame),
            Some(Color::Rgb(0, 0, 255)),
            "文件没了，手里那张还在"
        );
        set_policy(ImagePolicy::default());
    }
}
