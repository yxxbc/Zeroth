//! 实时状态行——会话的转圈动画、流光动词、token 计数（样式见
//! `docs/ui/spinner.md`，默认 `gravity`）——以及它落盘后那条压暗的
//! `Done for Ns` 摘要。另见 `docs/ui/status-indicator.md`。

use super::theme::*;
use super::wrap::{blend_color, breath, clamp_spans, cols, hop, lerp_color, ping_pong};
use super::*;

use zeroth_app::app::Spinner;

/// 把 `text` 的每个字符变成一个粗体 span，做 codex 式流光：一条升余弦
/// 亮带（半宽 [`SHIMMER_BAND_HALF_WIDTH`]，两侧再加 [`SHIMMER_PADDING`]
/// 个字符的入/出场余量）每个 [`SHIMMER_SWEEP`] 扫过文本一次，每个字符按
/// 自己到波峰的距离，从波形的**静息**颜色 `base` 混向高亮
/// [`shimmer_highlight`]。这是 openai/codex
/// `tui/src/shimmer.rs::shimmer_spans` 的忠实移植，只是改为纯函数：相位
/// 由边界传入的 `elapsed`（亚秒精度）决定，而非进程级时钟，因此测试中
/// 完全确定。
///
/// `base` 是两次波峰之间（也就是扫动的大部分时间）文字呈现的颜色：亮带
/// 本身只有 [`SHIMMER_BAND_HALF_WIDTH`] 宽，而周期是文本长度加
/// `2 × `[`SHIMMER_PADDING`]。状态动词的静息色是页面标题的渐变
/// （[`status_verb_shimmer_spans`]）；断网时改用警告色
/// [`status_offline_color`]，即*琥珀色配一道白色闪光*
///（`docs/providers/offline.md`）。思考流的 `Thinking…`
///（`docs/ui/thinking-stream.md`）传入近白的
/// [`reasoning_shimmer_base`]，读起来是*粗体白字配更亮的波*——那是标题，
/// 不是指标。同样的运动，不同的底色。
///
/// **只用于实时区域**：每个 span 的颜色都取自波形的某一帧，把这些行提交
/// 进 scrollback 会把扫动永久冻结在半途。
pub(super) fn shimmer_spans_from(text: &str, elapsed: Duration, base: Color) -> Vec<Span<'static>> {
    shimmer_spans_over(text, elapsed, |_| base)
}

/// 状态动词的流光：`text` 静息在页面标题的装扮里——即
/// [`status_verb_color`]，按动词自身宽度铺开的横幅渐变，和标题一样以
/// 显示列定位——再叠加同样的扫向 [`shimmer_highlight`] 的波
///（`docs/ui/status-indicator.md`）。
fn status_verb_shimmer_spans(text: &str, elapsed: Duration) -> Vec<Span<'static>> {
    let total = cols(text);
    shimmer_spans_over(text, elapsed, |col| status_verb_color(col, total))
}

/// [`shimmer_spans_from`] 的推广：静息色可以沿文本变化，从显示列 `col`
/// 开始的字符用 `base(col)`。波的运动按字符推进，与 codex 一致；变化的
/// 只是每个字符被抬起的底色。
fn shimmer_spans_over(
    text: &str,
    elapsed: Duration,
    base: impl Fn(usize) -> Color,
) -> Vec<Span<'static>> {
    let glyphs: Vec<char> = text.chars().collect();
    if glyphs.is_empty() {
        return Vec::new();
    }
    let period = glyphs.len() + SHIMMER_PADDING * 2;
    let seconds = SHIMMER_SWEEP.as_secs_f32();
    let phase = ((elapsed.as_secs_f32() % seconds) / seconds * period as f32) as usize;

    let mut column = 0usize;
    let mut out = Vec::with_capacity(glyphs.len());
    for (i, ch) in glyphs.iter().enumerate() {
        let distance = (i as isize + SHIMMER_PADDING as isize - phase as isize).abs() as f32;
        let level = if distance > SHIMMER_BAND_HALF_WIDTH {
            0.0
        } else {
            let x = std::f32::consts::PI * (distance / SHIMMER_BAND_HALF_WIDTH);
            0.5 * (1.0 + x.cos())
        };
        let glyph = ch.to_string();
        let color = blend_color(shimmer_highlight(), base(column), level * SHIMMER_MAX_BLEND);
        column += cols(&glyph);
        out.push(Span::styled(
            glyph,
            Style::new().fg(color).add_modifier(Modifier::BOLD),
        ));
    }
    out
}

/// 一种样式的帧表及其每帧时长——目录里的*外观*，与其他所有样式决策一起
/// 放在 `theme` 中（`docs/ui/spinner.md`）。两种 **track** 样式返回
/// `None`：它们自己绘制（[`track_spans`]），运动叠在两个独立周期上，帧表
/// 会有数百项。单帧的 `pulse` 从不换帧，只靠颜色移动（[`glyph_color`]）。
fn spinner_frames(spinner: Spinner) -> Option<(&'static [&'static str], Duration)> {
    Some(match spinner {
        Spinner::Comet => (SPINNER_FRAMES, SPINNER_INTERVAL),
        Spinner::Sparkle => (SPINNER_SPARKLE_FRAMES, SPINNER_SPARKLE_INTERVAL),
        Spinner::Dots => (SPINNER_DOTS_FRAMES, SPINNER_DOTS_INTERVAL),
        Spinner::Blocks => (SPINNER_BLOCKS_FRAMES, SPINNER_BLOCKS_INTERVAL),
        Spinner::Pulse => (SPINNER_PULSE_FRAMES, SPINNER_PULSE_PERIOD),
        Spinner::Bars => (SPINNER_BARS_FRAMES, SPINNER_BARS_INTERVAL),
        Spinner::Line => (SPINNER_LINE_FRAMES, SPINNER_LINE_INTERVAL),
        Spinner::Gravity | Spinner::Wave => return None,
    })
}

/// 盲文点阵单元（`U+2800 + bits`）的位模式，按点列（0 左、1 右）和点行
/// （0 顶 … 3 底）索引。Unicode 把点 1–3 编号在左列、4–6 在右列，再把 7、
/// 8 编在底行——所以底行的位（`0x40`、`0x80`）打断了翻倍规律。
const BRAILLE_DOTS: [[u8; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];

/// 一条盲文 **track**：[`SPINNER_TRACK_CELLS`] 个 2 × 4 点阵单元——`gravity`
/// 的小球和 `wave` 的画布（`docs/ui/spinner.md`），移植自这两种样式来源的
/// 弹跳指示器实验。每个单元只带一种颜色（一个单元就是一个字形）：在有
/// 颜色落上去之前，一直是压暗的 [`status_detail_color`]。
struct Track {
    cells: [u8; SPINNER_TRACK_CELLS],
    colors: [Color; SPINNER_TRACK_CELLS],
}

impl Track {
    /// 横向看整条 track 的点列数——每个单元两列。
    const COLS: usize = SPINNER_TRACK_CELLS * 2;
    /// 一个单元纵向的点行数。
    const ROWS: usize = 4;

    fn new() -> Self {
        Self {
            cells: [0; SPINNER_TRACK_CELLS],
            colors: [status_detail_color(); SPINNER_TRACK_CELLS],
        }
    }

    /// 点亮 (`col`, `row`) 处的点，并把所在单元染成 `color`；`None` 表示
    /// 保留单元原色（地板）。track 之外的点直接丢弃，这样形状越过边界时
    /// 不必在每个调用点检查。
    fn set(&mut self, col: usize, row: usize, color: Option<Color>) {
        let off_track = col >= Self::COLS || row >= Self::ROWS;
        if off_track {
            return;
        }
        let cell = col / 2;
        self.cells[cell] |= BRAILLE_DOTS[col % 2][row];
        if let Some(color) = color {
            self.colors[cell] = color;
        }
    }

    /// 把 track 画成每单元一个 span，最后一个带上动词前的分隔空格——即
    /// 彗星的形状，这样 track 样式在状态行里的占位与彗星完全一致。不加
    /// 粗体：盲文点本身就很密，合成粗体会糊成一片。
    fn spans(self) -> Vec<Span<'static>> {
        let mut out = Vec::with_capacity(SPINNER_TRACK_CELLS);
        for (i, (&bits, color)) in self.cells.iter().zip(self.colors).enumerate() {
            // 0x2800..=0x28FF 都是已分配的盲文图案，兜底值不会触发。
            let glyph = char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ');
            let text = if i == SPINNER_TRACK_CELLS - 1 {
                format!("{glyph} ")
            } else {
                glyph.to_string()
            };
            out.push(Span::styled(text, Style::new().fg(color)));
        }
        out
    }
}

/// 两种 track 样式在 `elapsed` 时的帧，画在一块新的 [`Track`] 上
/// （[`spinner_frames`] 恰好对这两种返回 `None`）。
fn track_spans(spinner: Spinner, elapsed: Duration) -> Vec<Span<'static>> {
    let mut track = Track::new();
    match spinner {
        Spinner::Gravity => draw_gravity(&mut track, elapsed),
        Spinner::Wave => draw_wave(&mut track, elapsed),
        other => unreachable!("{other:?} has a frame table"),
    }
    track.spans()
}

/// `gravity` 的小球：底行铺一道地板，一颗 2 × 2 点的球沿地板匀速往返
///（每 [`SPINNER_GRAVITY_SWEEP`] 一个来回，撞墙即硬性反向），同时沿抛物线
/// 弹跳（每 [`SPINNER_GRAVITY_HOP`] 一次——一个来回四次，于是它恰好在撞墙
/// 时落地）。静止时球底行与地板重合，看起来是“落”而不是“悬”。球的颜色
/// 取自横幅渐变在其轨道位置的值——左墙青色、右墙蓝色——所在单元随之为
/// 球染色；裸露的地板保持压暗。
fn draw_gravity(track: &mut Track, elapsed: Duration) {
    for col in 0..Track::COLS {
        track.set(col, Track::ROWS - 1, None);
    }
    // 球的左点列：保证它的右点列也留在 track 上。
    let reach = (Track::COLS - 2) as f32;
    let col = (ping_pong(elapsed, SPINNER_GRAVITY_SWEEP) * reach) as usize;
    // 球底部的点行：弹跳两端贴地，顶点时升高两行——整个上升过程球都完整。
    let lift = (hop(elapsed, SPINNER_GRAVITY_HOP) * 2.0).round() as usize;
    let bottom = Track::ROWS - 1 - lift.min(Track::ROWS - 2);
    let color = lerp_color(
        header_gradient_start(),
        header_gradient_end(),
        col as f32 / reach,
    );
    for dx in 0..2 {
        for dy in 0..2 {
            track.set(col + dx, bottom - dy, Some(color));
        }
    }
}

/// `wave`：每个点列一个点，落在波长等于整条 track 的正弦波上
///（[`SPINNER_WAVE_LENGTH`] 个点列——波峰波谷始终可见），再量化到四个点
/// 行。相位往返运动，每 [`SPINNER_WAVE_SWEEP`] 出去
/// [`SPINNER_WAVE_TRAVEL`] 个波长再原路返回，于是波沿 track 滚落、撞墙
/// 反射、再滚回来——整数个波长让反向帧恰好等于起始帧，没有接缝。每个
/// 单元按其在 track 上的位置穿横幅渐变：吉祥物自己的色晕，滚动起来。
fn draw_wave(track: &mut Track, elapsed: Duration) {
    // 归一化到一圈，使反向恰好落在相位为零处。
    let turns = ping_pong(elapsed, SPINNER_WAVE_SWEEP) * SPINNER_WAVE_TRAVEL;
    let phase = turns.fract() * std::f32::consts::TAU;
    let last_cell = (SPINNER_TRACK_CELLS - 1) as f32;
    for col in 0..Track::COLS {
        let angle = std::f32::consts::TAU * col as f32 / SPINNER_WAVE_LENGTH - phase;
        let y = angle.sin();
        // y = 1 是波峰（点行 0），y = −1 是波谷（点行 3）。
        let elevation = (1.0 - y) / 2.0 * (Track::ROWS - 1) as f32;
        let row = elevation.round().clamp(0.0, (Track::ROWS - 1) as f32) as usize;
        let color = lerp_color(
            header_gradient_start(),
            header_gradient_end(),
            (col / 2) as f32 / last_cell,
        );
        track.set(col, row, Some(color));
    }
}

/// 单字样式字形该染什么色——这些样式不只是字形集合，主题的强调色也由此
/// 进入状态行：
///
/// - `sparkle` 与 `blocks` 沿横幅的青→蓝渐变走（`docs/ui/header.md`）
///   ——星光看绽放层级（`·` 青、`✽` 蓝，再沿淡出回落），方块看轮转；
/// - `pulse` 按运行中工具圆点的节奏呼吸升余弦（[`breath`]，
///   `docs/ui/spinner.md`），从 [`spinner_pulse_dim`] 到白；
/// - `bars` 随高度变亮，`▁` 用 [`spinner_bars_low`]、`█` 到白；
/// - 其余样式都披彗星头的白。
///
/// `index` 是当前显示帧在 `len` 帧中的位置；先升后降序列的层级取它到
/// 收尾端的距离，于是淡出与绽放镜像对称。
fn glyph_color(spinner: Spinner, index: usize, len: usize, elapsed: Duration) -> Color {
    let ramp = |index: usize| -> f32 {
        let peak = len / 2;
        let level = if index <= peak { index } else { len - index };
        level as f32 / peak.max(1) as f32
    };
    match spinner {
        Spinner::Blocks => lerp_color(
            header_gradient_start(),
            header_gradient_end(),
            index as f32 / len.saturating_sub(1).max(1) as f32,
        ),
        Spinner::Sparkle => lerp_color(header_gradient_start(), header_gradient_end(), ramp(index)),
        Spinner::Bars => blend_color(spinner_bars_high(), spinner_bars_low(), ramp(index)),
        Spinner::Pulse => blend_color(
            spinner_pulse_bright(),
            spinner_pulse_dim(),
            breath(elapsed, SPINNER_PULSE_PERIOD),
        ),
        Spinner::Comet | Spinner::Dots | Spinner::Line => status_color(),
        // 从不会被问到：track 样式按单元染色（`draw_gravity`、`draw_wave`）。
        Spinner::Gravity | Spinner::Wave => status_color(),
    }
}

/// 状态行开头的转圈动画，使用会话选定的 `spinner` 样式
///（`docs/ui/spinner.md`）：取 `elapsed` 对应的帧（每帧按自身间隔循环），
/// 画成以动词前的分隔空格收尾的 span。彗星有自己的形状（[`comet_spans`]，
/// 每格一个 span）；两种 track 样式自己绘制（[`track_spans`]，同样每格一个
/// span）；其余样式都是单个字形、单个 span、加粗，颜色由 [`glyph_color`]
/// 决定。与 [`shimmer_spans`] 一样是纯函数：帧下标由边界传入的 `elapsed`
/// 推出，循环的动画重挂让帧继续推进——`/spinner` 选择器也正是靠它给每行
/// 画出实时预览。
pub(super) fn spinner_spans(spinner: Spinner, elapsed: Duration) -> Vec<Span<'static>> {
    let Some((frames, interval)) = spinner_frames(spinner) else {
        return track_spans(spinner, elapsed);
    };
    let step_millis = interval.as_millis().max(1);
    let index = (elapsed.as_millis() / step_millis) as usize % frames.len().max(1);
    let frame = frames[index];
    if spinner != Spinner::Comet {
        return vec![Span::styled(
            format!("{frame} "),
            Style::new()
                .fg(glyph_color(spinner, index, frames.len(), elapsed))
                .add_modifier(Modifier::BOLD),
        )];
    }
    comet_spans(frame)
}

/// 把彗星 `frame` 拆成恰好 [`SPINNER_SPAN_COUNT`] 个 span——每格一个，各自
/// 携带自己的淡出层级：白色的粗体 [`SPINNER_HEAD`]、它身后中灰的
/// [`SPINNER_TAIL_MID`]，其余（很淡的 `·` 尾端、两侧墙、空轨道）全部压暗；
/// 右侧墙带上收尾的分隔空格。
fn comet_spans(frame: &str) -> Vec<Span<'static>> {
    let dim = Style::new().fg(status_detail_color());
    let mut out = Vec::with_capacity(SPINNER_SPAN_COUNT);
    for (i, c) in frame.chars().enumerate() {
        let style = match c {
            SPINNER_HEAD => Style::new().fg(status_color()).add_modifier(Modifier::BOLD),
            SPINNER_TAIL_MID => Style::new().fg(spinner_tail_color()),
            _ => dim,
        };
        let text = if i == SPINNER_SPAN_COUNT - 1 {
            format!("{c} ")
        } else {
            c.to_string()
        };
        out.push(Span::styled(text, style));
    }
    debug_assert_eq!(out.len(), SPINNER_SPAN_COUNT);
    out
}

// 从纯核心重新导出，让历史的 `ui::format_elapsed` 路径（以及模块内所有
// 非限定调用）继续可用：app 自己的展示字符串（例如代理通知的
// `finished · 6m 2s`）也用同一个助手做人性化，因此它放在使用它的状态旁边。
pub use zeroth_app::app::format_timeout;
pub use zeroth_model::types::format_elapsed;

/// 把 token 数量人性化，供状态行与回合摘要使用：一千以下原样（`842`），
/// 百万以下保留一位小数的千（`8.1k`，末尾 `.0` 去掉——`15k`），再往上
/// 保留一位小数的百万（`1.2M`）。真实 provider 的用量按轮重发整个上下文，
/// 因此一个 agent 回合的计数能到六位数——在单行状态里裸读没法看
///（`docs/providers/prompt-caching.md`）。
#[must_use]
pub fn format_token_count(tokens: usize) -> String {
    /// 保留一位小数的 `value/scale`，末尾 `.0` 去掉（`8.1`、`15`）。
    fn scaled(tokens: usize, unit: f64, suffix: &str) -> String {
        #[allow(clippy::cast_precision_loss)] // 仅用于展示——本来就只有 1 位
        let value = (tokens as f64 / unit * 10.0).round() / 10.0;
        if value.fract() == 0.0 {
            format!("{value:.0}{suffix}")
        } else {
            format!("{value:.1}{suffix}")
        }
    }
    if tokens < 1_000 {
        tokens.to_string()
    } else if tokens < 1_000_000 {
        scaled(tokens, 1_000.0, "k")
    } else {
        scaled(tokens, 1_000_000.0, "M")
    }
}

/// 回合进行中显示在输入框上方条带里的实时状态行：
/// `⣤⣀⣀⣀⣀⣀⣀⣀ {verb}… ({elapsed}[ · {arrow} {n} tokens][ · retrying {a}/{max} |
/// · offline for {d}][ · Thinking for {m}] · esc to interrupt)`——无法联网时
/// 动词换成 `Waiting for internet`（`docs/providers/offline.md`）。
///
/// 开头是转圈动画（`spinner_spans`），动词文字**流光**——一条亮带扫过
/// 字符，静息在页面标题的渐变里（`status_verb_shimmer_spans`）——两个动画
/// 的相位都由边界传入的 `elapsed` 决定；括号里的指标压暗，只有琥珀色的
/// 重试/断网短句和思考色里的思考短句例外。计数为 0（“刚提交”状态）时
/// 省略 token 短句；思考短句仅在 `thinking` 为 `Some` 时出现。按 `width`
/// 用压暗的 `…` 裁齐（`clamp_spans`）：这一行按设计就是一条动画条带
///（`STATUS_ROWS` 固定，逐帧的流光色绝不能进入 scrollback），所以窄终端
/// 会如实降级，而不是把重试警告、思考短句和 esc 提示无提示地裁掉。
/// 纯函数——它格式化（已由边界打戳的）[`TurnStatus`]，因此可用显式值做
/// 单元测试。
///
/// 这是目录默认样式（[`Spinner::Gravity`]，小球在盲文轨道上）下的
/// [`styled_status_line`]；条带本身会传入会话自己选定的样式
///（`docs/ui/spinner.md`）。
#[must_use]
pub fn status_line(status: &TurnStatus, width: u16) -> Line<'static> {
    status_line_with_verb(status, None, width)
}

/// [`status_line`] 的动词**覆盖**版——任务清单的转圈规则
///（`docs/tools/task-tools.md`）：有任务进行中时，状态行改用它的
/// `activeForm`（`Setting up project structure…`），而不是回合的随性动词，
/// 即 Claude Code 的 `currentTodo.activeForm ?? randomVerb`。`None` 保留
/// 回合自己的动词；调用方逐帧推导覆盖值
///（[`zeroth_app::app::App::task_verb`]），这样任务一完成就能在回合中途
/// 弹回。与 [`status_line`] 一样使用默认样式。
#[must_use]
pub fn status_line_with_verb(status: &TurnStatus, verb: Option<&str>, width: u16) -> Line<'static> {
    styled_status_line(status, verb, Spinner::default(), width)
}

/// [`status_line_with_verb`] 的开头改用会话在 `/spinner` 里选定的
/// `spinner` **样式**（`docs/ui/spinner.md`）——条带状态行（主回合与代理
/// 会话视图都用，传入 [`zeroth_app::app::App::spinner`]）和选择器的实时
/// 预览共用这一个渲染器，二者因此不可能不一致。每种样式都以分隔空格
/// 收尾，所以无论样式多宽，动词流光的起点都在同一距离。`None` 保留回合
/// 自己的动词。
#[must_use]
pub fn styled_status_line(
    status: &TurnStatus,
    verb: Option<&str>,
    spinner: Spinner,
    width: u16,
) -> Line<'static> {
    let dim = Style::new().fg(status_detail_color());
    let mut spans = spinner_spans(spinner, status.elapsed);
    // 无法联网时，状态行在动词槽直接说明——盖过回合自己的动词，也盖过
    // 任务的 activeForm，因为此时回合能做的只有等待——文字静息在警告
    // 琥珀色上，罩着同一道流光，于是状态既能靠颜色也能靠词句辨认
    //（docs/providers/offline.md）。其余情况下动词静息在页面标题的装扮里
    //——按自身宽度铺开的横幅渐变——再叠加同样的扫动。
    spans.extend(match status.offline {
        Some(_) => shimmer_spans_from(
            &format!("{}{STATUS_ELLIPSIS}", offline_verb()),
            status.elapsed,
            status_offline_color(),
        ),
        None => {
            let text = format!("{}{STATUS_ELLIPSIS}", verb.unwrap_or(status.verb));
            status_verb_shimmer_spans(&text, status.elapsed)
        }
    });
    // 括号里的指标是压暗的；重试短句例外，用自己的警告色——因此它作为
    // 独立 span 夹在（压暗的）token 短句与提示短句之间。
    spans.push(Span::styled(
        format!(" ({}", format_elapsed(status.elapsed.as_secs())),
        dim,
    ));
    if status.tokens > 0 {
        let arrow = match status.arrow {
            TokenArrow::Up => STATUS_ARROW_UP,
            TokenArrow::Down => STATUS_ARROW_DOWN,
        };
        let count = status_tokens(&format_token_count(status.tokens));
        spans.push(Span::styled(format!(" · {arrow} {count}"), dim));
    }
    if let Some(retry) = status.retry {
        let text = status_retrying(retry.attempt, retry.max);
        spans.push(Span::styled(
            format!(" · {text}"),
            Style::new().fg(status_retry_color()),
        ));
    }
    // 重试短句的孪生兄弟，占同一个槽（两者从不同时出现）：主机失联多久，
    // 从回合自己的时钟读出。
    if let Some(outage) = &status.offline {
        let waited = format_elapsed(outage.duration(status.elapsed).as_secs());
        spans.push(Span::styled(
            format!(" · {}{waited}", offline_clause()),
            Style::new().fg(status_offline_color()),
        ));
    }
    // 思考短句穿思考色——页脚的思考模式也是这个色——发生的事因此与计数
    // 一眼可分。
    if let Some(thinking) = status.thinking {
        let text = status_thinking_for(&format_elapsed(thinking.as_secs()));
        spans.push(Span::styled(
            format!(" · {text}"),
            Style::new().fg(status_thinking_color()),
        ));
    }
    let hint = zeroth_state::i18n::tr(zeroth_state::i18n::Key::EscToInterrupt);
    spans.push(Span::styled(format!(" · {hint})"), dim));
    clamp_spans(spans, width as usize)
}

/// 落盘的回合摘要：压暗、无圆点的 `"{verb} for {elapsed}"`（秒数经
/// [`format_elapsed`] 人性化——`Done for 20s`、`Done for 1m 30s`）——适用时
/// 再带 `· {n} tokens ({c} cached)` 回执和 `· {n} shells still running`
/// 后缀（`docs/tools/background.md`、`docs/providers/prompt-caching.md`）；
/// 被中断回合的总数还会计入估算份额，并标记 `≈`
///（`docs/input/interrupt.md`）。它既内联显示（流入 scrollback），也像
/// 其他 [`HistoryItem`] 一样出现在 transcript 里。按 `width`
/// **自动换行**：完整链超过 60 列，而这些行会永久留在 scrollback，所以窄
/// 终端宁可保留完整回执，也不无提示地裁掉尾巴（旧的 `_width` 基于“这行
/// 永不换行”的前提被忽略，而 token 短句早已打破了这个前提）。
#[must_use]
pub fn summary_lines(summary: &TurnSummary, width: u16) -> Vec<Line<'static>> {
    let elapsed = format_elapsed(summary.secs);
    let mut text = status_turn_summary(summary.verb, &elapsed);
    let total = summary.tokens.saturating_add(summary.estimated);
    if total > 0 {
        // 本回合真实计费的 token，旁边是缓存承担的那一份——这是提示缓存
        // 生效的可见证据——以及本回合*写入*缓存的那一份，好让预热缓存的
        // 回合也有据可查（显式缓存 provider 会为这次写入收高价）。为零的
        // 一半省略；没有用量（占位对象、`!` shell）则保持裸形状。详见
        // docs/providers/prompt-caching.md。被中断的回合补上被截断轮次
        // 从未上报的份额，标记表示总数有一部分是猜测
        //（docs/input/interrupt.md）。
        let mark = if summary.estimated > 0 {
            SUMMARY_ESTIMATE_MARK
        } else {
            ""
        };
        let counted = status_tokens(&format_token_count(total));
        text.push_str(&format!(" · {mark}{counted}"));
        let mut cache: Vec<String> = Vec::new();
        if summary.cached > 0 {
            cache.push(format!("{} cached", format_token_count(summary.cached)));
        }
        if summary.cache_write > 0 {
            cache.push(format!(
                "{} written",
                format_token_count(summary.cache_write)
            ));
        }
        if !cache.is_empty() {
            text.push_str(&format!(" ({})", cache.join(" · ")));
        }
    }
    if summary.shells > 0 {
        text.push_str(&format!(" · {}", status_shells_running(summary.shells)));
    }
    let style = Style::new().fg(status_done_color());
    wrap_text(&text, width)
        .into_iter()
        .map(|row| Line::from(Span::styled(row, style)))
        .collect()
}

/// 已记录回合的回执；若该回合成功改动过项目文件，再附一条复查提示。提示
/// 描述的是当前工作树，绝不是归属于本回合的 Git diff。它从历史推导，因此
/// scrollback、恢复和展开的 transcript 三者一致。
#[must_use]
pub fn review_turn_summary_lines(
    history: &[HistoryItem],
    summary_index: usize,
    width: u16,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    let entry = history.get(summary_index);
    let Some(HistoryItem::Summary(summary)) = entry else {
        return Vec::new();
    };
    let mut lines = summary_lines(summary, width);
    if !turn_has_project_edit(&history[..summary_index], paths) {
        return lines;
    }
    let style = Style::new().fg(status_done_color());
    let hint_rows = super::wrap::wrap_output(turn_review_hint(), width);
    lines.extend(
        hint_rows
            .into_iter()
            .map(|text| Line::from(Span::styled(text, style))),
    );
    lines
}

/// 只有「去看改动」这一步，没有回合回执——C11 已经承担了回执
/// （`docs/ui/redesign.md` §1.3.4：有工具的回合不再画 `Worked for Ns`），
/// 但 `Review the current worktree with /diff` 是下一步动作，必须留下。
#[must_use]
pub fn review_hint_lines(
    history: &[HistoryItem],
    summary_index: usize,
    width: u16,
    paths: &PathDisplay,
) -> Vec<Line<'static>> {
    if !turn_has_project_edit(&history[..summary_index], paths) {
        return Vec::new();
    }
    let style = Style::new().fg(status_done_color());
    let hint_rows = super::wrap::wrap_output(turn_review_hint(), width);
    hint_rows
        .into_iter()
        .map(|text| Line::from(Span::styled(text, style)))
        .collect()
}

fn turn_has_project_edit(history: &[HistoryItem], paths: &PathDisplay) -> bool {
    // file_url 用与文件链接相同的 cwd 策略做词法解析与规范化。没有 cwd
    // 就无法确认项目归属。
    let Some(root) = paths.file_url(".") else {
        return false;
    };
    let prefix = format!("{}/", root.trim_end_matches('/'));
    let mut edited = false;
    let mut saw_user = false;
    for item in history.iter().rev() {
        match item {
            HistoryItem::Summary(_) | HistoryItem::Compaction(_) => break,
            HistoryItem::Message(message) => match message.role {
                Role::Shell => break,
                // 失败的请求可能没有回执。之后的用户消息才开始新回合；
                // 单是插话不能藏起更早的编辑。
                Role::Error if saw_user => break,
                Role::Error => return false,
                Role::User => saw_user = true,
                _ => {}
            },
            HistoryItem::Tool(tool) => {
                let candidate = !tool.shell
                    && matches!(tool.name.as_str(), "Write" | "Edit")
                    && tool.status == ToolStatus::Ok;
                if !candidate {
                    continue;
                }
                let changes = zeroth_app::app::edit_lines(tool);
                let head = tool.output.lines().next().unwrap_or_default();
                let empty_creation = tool.name == "Write"
                    && (head.starts_with("Wrote 0 lines to ")
                        || (head.starts_with("Created ") && head.ends_with(" (0 lines)")));
                let touched = changes.added > 0 || changes.removed > 0 || empty_creation;
                let in_project = paths.file_url(&tool.args).is_some_and(|url| {
                    url.starts_with(&prefix)
                        && url::Url::parse(&url)
                            .ok()
                            .and_then(|url| url.to_file_path().ok())
                            .and_then(|path| path.to_str().map(|path| !paths.in_scratchpad(path)))
                            .unwrap_or(false)
                });
                if touched && in_project {
                    edited = true;
                }
            }
            _ => {}
        }
    }
    edited
}

/// 后台 shell 的完成通知，画成落盘行：彩色的 `●` 圆点——正常退出为绿，
/// 失败或被用户中止为红——下面是换行后的一行标题
///（`Background command "{description}" completed (exit code 0)`）。通知
/// 携带的输出尾巴仅供上下文，从不渲染。见 `docs/tools/background.md`。
#[must_use]
pub fn background_notice_lines(
    notice: &zeroth_model::types::BackgroundNotice,
    width: u16,
) -> Vec<Line<'static>> {
    let color = if notice.waiting {
        bg_notice_waiting_color()
    } else if notice.ok() {
        bg_notice_ok_color()
    } else {
        bg_notice_fail_color()
    };
    let bullet_style = Style::new().fg(color).add_modifier(Modifier::BOLD);
    let content_width = width.saturating_sub(BULLET_WIDTH).max(1);
    let mut lines = Vec::new();
    for (i, text) in wrap_text(&notice.headline(), content_width)
        .into_iter()
        .enumerate()
    {
        if i == 0 {
            lines.push(Line::from(vec![
                Span::styled(AI_BULLET.to_string(), bullet_style),
                Span::raw(text),
            ]));
        } else {
            lines.push(Line::from(vec![
                Span::raw(INDENT.to_string()),
                Span::raw(text),
            ]));
        }
    }
    lines
}
