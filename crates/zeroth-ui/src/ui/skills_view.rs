//! 内联的 `/skills` 菜单，见 `docs/tools/skills.md`。
//!
//! 这是 `/settings` 菜单的列表，套在各页共用的标题区之下：`/hooks` 与 `/mcp`
//! 也从同一个标题区展开——页面标题用标题墨色，压一行暗色计数。再往下则**复用**
//! 而不是重画 `/settings` 的框架：同一行 `❯` 搜索、同一种对齐的
//! `{label}  {value}` 双列与双色着色、同一个悬停行描述上方的 `(n/total)` 计数、
//! 同一行提示。区别只在行本身：每个被发现的技能一行，取值前冠以 `/login` 行的
//! `✔`/`◯` 状态记，技能自己的 `description` 作为下一行；此外这个菜单多出两条
//! 说明——标题区里的"本会话已关闭"提示，以及列表为空时"技能该放哪儿"的答案。
//!
//! 终端太矮、放不下整页时改画**紧凑**页——`/theme` 选择器那一套，套在这份列表
//! 上：先让出描述与计数，再让出标题区，留下搜索行、codex 预留的 `↑`/`↓` 位之间
//! 的三行技能，以及提示；终端更矮则继续逐行退掉紧凑页自己的横档，直到只剩搜索
//! 行。此处若把整页底部对齐，搜索行和列表顶端会流进回滚缓冲，于是回车将要切换
//! 的那一行反而可能不在屏上。

use super::model_view::{
    Description, compact_page, compact_page_with_header, first_page_that_fits, list_counter_line,
    list_window, marked_row_head, model_description_rows, model_placeholder_row,
    model_wrapped_rows, picker_page, placeholder_window, row_head_cols, search_line,
};
use super::theme::*;
use super::wrap::{cols, ellipsize};
use super::*;

use zeroth_app::app::{SkillMenuRow, SkillsMenu};

/// 一行的取值如何装扮：前半是状态记及墨色，后半是状态词及墨色。
struct ValueDress {
    mark: &'static str,
    mark_ink: Color,
    word: &'static str,
    word_ink: Color,
}

/// `enabled` 对应的取值装扮——`✔ enabled` 或 `◯ disabled`。对勾单独用绿色
/// （[`model_active_color`]），一列名字扫下来一眼就能找到；圆圈保持暗色；
/// 状态词沿用 `/settings` 的双色规则，开启时浅、关闭时暗。
fn value_dress(enabled: bool) -> ValueDress {
    if enabled {
        ValueDress {
            mark: SKILLS_ON_MARK,
            mark_ink: model_active_color(),
            word: SKILLS_ON_VALUE,
            word_ink: settings_value_color(),
        }
    } else {
        ValueDress {
            mark: SKILLS_OFF_MARK,
            mark_ink: model_meta_color(),
            word: SKILLS_OFF_VALUE,
            word_ink: settings_value_off_color(),
        }
    }
}

/// 取值的总宽度：状态记、其后的空格，再加状态词。
fn value_cols(enabled: bool) -> usize {
    let dress = value_dress(enabled);
    cols(dress.mark) + 1 + cols(dress.word)
}

/// 一行技能：`{indent}{marker}{name}{pad}{mark} {enabled|disabled}`
/// （[`marked_row_head`]）——就是 `/settings` 的行，只是取值前多一个状态记，
/// 两个菜单因此读起来是同一家族。`name_width` 是（封顶后的）最宽名列宽，
/// 取值列随之下对齐；超宽的名字用 `…` 截断，而不是让缓冲边缘硬切、把取值
/// 挤出整行。
fn skills_row(row: &SkillMenuRow, selected: bool, name_width: usize, width: u16) -> Line<'static> {
    let name = ellipsize(&row.name, name_width.max(1));
    let pad = name_width.saturating_sub(cols(&name)) + SETTINGS_VALUE_GAP;
    let reserved = row_head_cols() + cols(&name) + pad;
    let value_room = (width as usize).saturating_sub(reserved).max(1);
    let dress = value_dress(row.enabled);
    let mut spans = marked_row_head(&name, selected);
    spans.push(Span::raw(" ".repeat(pad)));
    spans.push(Span::styled(dress.mark, Style::new().fg(dress.mark_ink)));
    // 状态记本身**就是**状态，再窄也要留住座位；状态词只是复述，因此被挤时由
    // 它来 `…` 截断——这正是 `/mcp` 行的规矩：压缩之下符号活着，词可以死。
    let word_room = value_room.saturating_sub(cols(dress.mark) + 1);
    if word_room > 0 {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(
            ellipsize(dress.word, word_room),
            Style::new().fg(dress.word_ink),
        ));
    }
    Line::from(spans)
}

/// `rows` 中最宽的名字宽度，并封顶：整行减去行首、间隔与最宽的取值，
/// 必须还给取值列留一座位。供 [`skills_row`] 对齐取值列。
fn name_column(rows: &[SkillMenuRow], width: u16) -> usize {
    let widest_value = value_cols(true).max(value_cols(false));
    let cap = (width as usize)
        .saturating_sub(row_head_cols() + SETTINGS_VALUE_GAP + widest_value)
        .max(1);
    rows.iter()
        .map(|r| cols(&r.name))
        .max()
        .unwrap_or(0)
        .min(cap)
}

/// 顶替列表的占位行：要么说搜索无匹配，要么——当压根没发现任何技能时——
/// 列出技能的搜索根目录，因为空列表只引出这一个问题。它是
/// [`skills_placeholder_body`] 的中间段。
fn skills_empty_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let catalog = app
        .menus
        .skills_menu
        .as_ref()
        .map(|menu| (menu.skills.is_empty(), menu.roots.clone()));
    match catalog {
        Some((true, roots)) if !roots.is_empty() => {
            // 一个都没发现：告诉用户该把技能放哪儿——这些路径行**本身就是**
            // 说明，所以宁可折行也不丢掉尾巴。
            let mut lines = vec![model_placeholder_row(
                SKILLS_NONE_FOUND,
                model_meta_color(),
                width,
            )];
            for root in &roots {
                let path = format!("{root}/<name>/SKILL.md");
                lines.extend(model_wrapped_rows(&path, model_id_color(), width));
            }
            lines
        }
        // 技能是有的，只是搜索没命中其中任何一个。
        _ => vec![model_placeholder_row(
            SKILLS_NO_MATCH,
            model_meta_color(),
            width,
        )],
    }
}

/// 让选中项留在视野里的那一窗——最多 `max` 行，由 [`list_window`] 把选中项
/// 骑在中间——返回上方藏了几行、窗口内的行（选中项带标记）、下方藏了几行。
/// 取值列按**全部**行定宽，而不只看窗内的几行，因此 ↑/↓ 滚动时它纹丝不动；
/// 否则紧凑页那三行几乎每走一步就会让它挪位。这里 `rows` 不会为空。
fn skills_window(
    rows: &[SkillMenuRow],
    selected: usize,
    max: usize,
    width: u16,
) -> (usize, Vec<Line<'static>>, usize) {
    let (above, range, below) = list_window(rows.len(), selected, max);
    let name_width = name_column(rows, width);
    let lines = rows[range.clone()]
        .iter()
        .zip(range)
        .map(|(row, i)| skills_row(row, i == selected, name_width, width))
        .collect();
    (above, lines, below)
}

/// 计数行的名词：`{n} skill(s)`，n 为 1 用单数。
fn skill_noun(n: usize) -> String {
    skills_count(n)
}

/// 标题区里那行暗色计数——`6 skills · 5 enabled`，对应 `/hooks` 的
/// `3 hooks configured` 与 `/mcp` 的 `2 servers`。它数的是**已安装**的技能，
/// 从不随搜索变化：查询的跟随交给列表下方的 `(n/total)` 计数。目录为空时只读
/// `0 skills`，因为在一个已经回答"列表为空"的占位行上再补 `· 0 enabled`，
/// 等于把同一句话说两遍。整行只用 `…` 截断，标题区的高度因此不随宽度起伏。
fn skills_count_line(menu: &SkillsMenu, width: u16) -> Line<'static> {
    let total = menu.skills.len();
    let text = if total == 0 {
        skill_noun(total)
    } else {
        let enabled = menu.enabled_count();
        format!(
            "{}{FOOTER_SEPARATOR}{enabled} {SKILLS_ON_VALUE}",
            skill_noun(total)
        )
    };
    model_placeholder_row(&text, model_meta_color(), width)
}

/// 页面标题区：标题、计数行，以及——本会话关闭了技能时——说明这一点的提示。
/// 提示之所以并入标题区，是因为它说的是整个目录的状态，应压在计数之下，而不是
/// 挤在搜索行与被它过滤的行之间。有内容要显示时才占行，且会折行——它末尾的
/// "/settings" 才是解法，窄终端以前会把这截切掉。这也是搜索行没有固定行的原因：
/// 光标座位在页面里现找（`model_view::view_prompt_row`），从不靠计数。
///
/// 目录为空时绝不显示：技能都没装，`/settings` 那行无从操作，会话在那里永远
/// 读作关闭，提示给出的解法正是那一行拒绝的事。它解释的是**已列出**的行为何
/// 无效；一行都没有时，改由占位行作答。
fn skills_header_lines(menu: &SkillsMenu, width: u16) -> Vec<Line<'static>> {
    let mut lines = vec![
        super::header::page_title_line(SKILLS_TITLE, width),
        skills_count_line(menu, width),
    ];
    let note_applies = !menu.session_enabled && !menu.skills.is_empty();
    if note_applies {
        lines.extend(model_wrapped_rows(
            SKILLS_SESSION_OFF,
            toast_error_color(),
            width,
        ));
    }
    lines
}

/// 整页正文——搜索行与提示之间的内容：一个空行、若干技能行
/// （[`skills_window`] 按 [`SETTINGS_MENU_MAX_ROWS`] 开窗）、`(n/total)` 计数，
/// 以及空行夹着的选中技能描述，排法由 `description` 决定；计数与描述都缩在
/// 名字下方。终端够高时整段折行，因为这个选择器同时兼任"这个技能干什么用？"
/// 的浏览器，而一份 SKILL.md 的描述经常比终端还宽。
fn skills_whole_body(
    rows: &[SkillMenuRow],
    selected: usize,
    description: Description,
    width: u16,
) -> Vec<Line<'static>> {
    let (_, window, _) = skills_window(rows, selected, usize::from(SETTINGS_MENU_MAX_ROWS), width);
    let mut lines = vec![Line::default()];
    lines.extend(window);
    lines.push(list_counter_line(selected, rows.len()));
    lines.push(Line::default());
    lines.extend(model_description_rows(
        &rows[selected].description,
        description,
        width,
    ));
    lines.push(Line::default());
    lines
}

/// 列表为空时的正文：占位块夹在两个空行之间——其中一个空行把它接到提示上
/// （与 `/settings` 菜单的塌缩方式一致，两个菜单因此始终是双胞胎）。这里没有
/// 可压缩的窗口，所以任何高度下都长这样。
fn skills_placeholder_body(app: &App, width: u16) -> Vec<Line<'static>> {
    let mut lines = vec![Line::default()];
    lines.extend(skills_empty_lines(app, width));
    lines.push(Line::default());
    lines
}

/// 一页的固定框架：标题区、搜索行、按键提示，以及绘制区域的宽度。
struct PageChrome {
    header: Vec<Line<'static>>,
    search: Line<'static>,
    hint: Line<'static>,
    width: u16,
}

impl PageChrome {
    fn build(menu: &SkillsMenu, width: u16) -> Self {
        Self {
            header: skills_header_lines(menu, width),
            search: search_line(&menu.query),
            hint: model_placeholder_row(SKILLS_HINT, model_meta_color(), width),
            width,
        }
    }

    /// 给正文接上提示，套进带框页面。
    fn frame(&self, mut body: Vec<Line<'static>>) -> Vec<Line<'static>> {
        body.push(self.hint.clone());
        picker_page(&self.header, &self.search, body, self.width)
    }
}

/// 空列表的两级页面：占位正文撑起的整页，以及无标题紧凑页——占位块以
/// 窗口的名义交给 [`placeholder_window`]。
fn empty_page(app: &App, chrome: &PageChrome, height: u16) -> Vec<Line<'static>> {
    let block = skills_empty_lines(app, chrome.width);
    let whole = || chrome.frame(skills_placeholder_body(app, chrome.width));
    let compact = || {
        compact_page(
            height,
            &chrome.search,
            &|max| placeholder_window(&block, max),
            std::slice::from_ref(&chrome.hint),
            chrome.width,
        )
    };
    first_page_that_fits(height, &[&whole, &compact])
}

/// 有技能时的四级页面：整页描述、整页描述砍成一行、保留标题的紧凑页、
/// 无标题紧凑页。
fn list_page(
    rows: &[SkillMenuRow],
    selected: usize,
    chrome: &PageChrome,
    height: u16,
) -> Vec<Line<'static>> {
    let whole = |description| skills_whole_body(rows, selected, description, chrome.width);
    let window = |max| skills_window(rows, selected, max, chrome.width);
    let tail = std::slice::from_ref(&chrome.hint);
    let wrapped = || chrome.frame(whole(Description::Wrapped));
    let one_row = || chrome.frame(whole(Description::OneRow));
    let with_header =
        || compact_page_with_header(&chrome.header, &chrome.search, &window, tail, chrome.width);
    let bare = || compact_page(height, &chrome.search, &window, tail, chrome.width);
    first_page_that_fits(height, &[&wrapped, &one_row, &with_header, &bare])
}

/// 把页面排成行：块与块之间恰隔一个空行，从不相邻两个，两条横线两侧也不贴空行
/// （`docs/ui/view-flow.md` 的 *The frame hugs its content*）——也就是四种页面
/// 中第一个塞得进 `height` 行的（[`first_page_that_fits`]）：
///
/// 1. **完整**页：标题区（[`skills_header_lines`]）、`❯` 搜索行、窗口化的技能
///    行、`(n/total)` 计数、选中技能的描述整段折行，以及按键提示；
/// 2. 完整页，但描述**砍成一行**——它在任何选中项下都同高，因此边缘高度的终端
///    在 ↑/↓ 经过长描述时，不会在整页与紧凑页之间来回跳；
/// 3. 保留标题区的**紧凑**页：描述与计数让位
///    （[`compact_page_with_header`]，预留的 `↑`/`↓` 位之间留三行），即 codex
///    的短面板规则；
/// 4. 去掉标题区的紧凑页，接着让位——就是 `/theme` 选择器的紧凑页，逐行一致；
///    再往下则是所有带搜索行的选择器共用的横档（[`compact_page`]）：溢出位、
///    横线、行，一格一格地退，唯独不放弃搜索行。
///
/// 于是在放不下整页的终端上，搜索行、选中行与提示始终留在屏上；而底部对齐会把
/// 搜索行和列表顶端流进回滚缓冲（`docs/ui/view-flow.md`）。
/// [`render_skills_menu`] 画的就是它，[`skills_menu_rows`] 数的也是它，两者
/// 因此不可能对不上。菜单关闭时为空。
///
/// `height` 是页面可占的行数：终端高度——视图保留自己的行，上方的条带让路
/// （`view_split`）——或已经预留给它的区域高度；两者得到同一页，因为那个区域
/// 至少是选中页面的高度、至多是终端高度。
///
/// 空列表——搜索无匹配，或压根没安装——没有可压缩的窗口，于是先让出标题区，
/// 再按同样方式逐行退让，占位块顶在列表的位置上。
pub(super) fn skills_view_lines(app: &App, width: u16, height: u16) -> Vec<Line<'static>> {
    let Some(menu) = app.menus.skills_menu.as_ref() else {
        return Vec::new();
    };
    let rows = app.skill_menu_rows();
    let selected = menu.selected.min(rows.len().saturating_sub(1));
    let chrome = PageChrome::build(menu, width);
    if rows.is_empty() {
        return empty_page(app, &chrome, height);
    }
    list_page(&rows, selected, &chrome, height)
}

/// 菜单自身框架在 `height` 行终端上占的行数——即构造出的页面行数
/// （[`skills_view_lines`]）。既是 [`skills_menu_height`] 在条带下预留的，
/// 也是 [`render_live`] 交给 [`render_skills_menu`] 的。
pub(super) fn skills_menu_rows(app: &App, width: u16, height: u16) -> u16 {
    let painted = skills_view_lines(app, width, height);
    u16::try_from(painted.len()).unwrap_or(u16::MAX)
}

/// `/skills` 菜单打开时内联实时区的高度，关闭时为 `None`（调用方于是退回
/// [`live_height`]）。与其它同级选择器一样，本菜单**替换**输入区——且只替换
/// 输入区：流式条带仍在它上方保留自己的行，因此回合中途打开 `/skills` 永远
/// 遮不住正在跑的回合。整页高过终端时改用紧凑页（`skills_view_lines`）；
/// 最终收束在终端高度内。
#[must_use]
pub fn skills_menu_height(app: &App, width: u16, term_height: u16) -> Option<u16> {
    app.menus.skills_menu.as_ref()?;
    let rows = skills_menu_rows(app, width, term_height);
    Some(super::layout::view_height(app, width, rows, term_height))
}

/// 把**内联**的 `/skills` 菜单画进实时区、顶替输入区：顶部横线、`Skills`
/// 标题及其计数行（适用时还有"本会话关闭"提示）、`❯` 搜索行、技能行
/// （`→ {name}  ✔ enabled`）、`(n/total)` 计数、选中技能的描述、按键提示、
/// 底部横线；区域太矮时改画三行的紧凑页，标题区能容下就带着，更矮则逐行退掉
/// 自己的横档，直到只剩搜索行。页面按区域高度构造，因此必定放得下，不会溢出
/// （`docs/ui/view-flow.md`）。纯函数——由 `render_live` 负责落笔。
/// 见 `docs/tools/skills.md`。
pub fn render_skills_menu(area: Rect, buf: &mut Buffer, app: &App) {
    let lines = skills_view_lines(app, area.width, area.height);
    super::view_flow::render_framed_tail(area, buf, lines);
}
