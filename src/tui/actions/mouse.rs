//! 全屏模式下的鼠标处理：滚轮、悬停、拖选与点击。

use super::*;

impl Session<'_> {
    /// 独占屏幕模式的鼠标：滚轮滚动对话，移动悬停链接（应用绘制下划线），
    /// 左键拖动选择并复制（鼠标捕获会接管终端自有的选择；在保留该选择的
    /// 终端上，Shift+拖动是逃生通道），无拖动的左键单击则打开指针下的链接。
    pub(super) fn on_mouse(&mut self, mouse: MouseEvent) -> std::io::Result<()> {
        if !self.screen.accepts_pointer() {
            return Ok(());
        }
        // 权限提示在任何操作之前先接管指针：它是唯一一个点击就能给出答案的
        // 模态框，并且点击绝不能穿过它到达对话（`docs/state/permissions.md`）。
        if self.conversation.app.permission().is_some() {
            self.view.full_bar_drag = None;
            return self.on_permission_mouse(mouse);
        }
        // `/resume` 选择器是一页行，因此一次点击会选中其中一行
        // （`docs/state/resume.md`）。
        if self.conversation.app.nav.view == View::ResumePicker {
            self.view.full_bar_drag = None;
            return self.on_resume_mouse(mouse);
        }
        if self.conversation.app.nav.view != View::Conversation
            || self.conversation.app.modal_open()
        {
            self.view.full_bar_drag = None;
            return Ok(());
        }
        // 滚动条占据对话的最后一列，它在每个链接、单元和选择之前接管指针：
        // 点击其轨道会把窗口跳转到那里，按住滑块并拖动会滑动它
        // （`docs/ui/full-screen.md`）。滚轮和按键在下面处理，并照旧工作。
        // 滚到末尾的小标签：点击它的条（对话的最后一行，右对齐）会回到尾部，
        // 即 pi 的指示器（`docs/ui/full-screen.md`）。
        if mouse.kind == MouseEventKind::Down(MouseButton::Left)
            && self.view.full_top.is_some()
            && self.on_jump_hint(&mouse)
        {
            self.scroll_full(Scroll::Bottom);
            return Ok(());
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(row) = self.full_bar_row(&mouse) {
                    let top = self.full_bar_press(row);
                    self.view.full_top =
                        ui::scroll_anchor(top, self.view.full_len, self.view.full_conv_h);
                    self.view.full_auto_anchor = false;
                    // 该锚点是**屏幕**行：拖动以屏幕行来度量，因此拖动中途
                    // 出现的固定提示（它会把轨道下移一行）不会让滑块瞬移。
                    self.view.full_bar_drag = Some((mouse.row, top));
                    self.view.full_press = None;
                    self.view.full_select = None;
                    self.view.full_pin_press = false;
                    self.view.full_hover = None;
                    self.frame.schedule_frame();
                    return Ok(());
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some((press_row, press_top)) = self.view.full_bar_drag {
                    let height = u16::try_from(self.view.full_conv_h).unwrap_or(u16::MAX);
                    let delta = i32::from(mouse.row) - i32::from(press_row);
                    let delta = isize::try_from(delta).unwrap_or(0);
                    let top = ui::scrollbar_top_after_drag(
                        self.view.full_len,
                        self.view.full_conv_h,
                        height,
                        press_top,
                        delta,
                    )
                    .unwrap_or(press_top);
                    self.view.full_top =
                        ui::scroll_anchor(top, self.view.full_len, self.view.full_conv_h);
                    self.view.full_auto_anchor = false;
                    self.view.full_press = None;
                    self.view.full_select = None;
                    self.frame.schedule_frame();
                    return Ok(());
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                // 滚动条的释放结束拖动；它绝不是一次链接点击或复制的结束，
                // 选择锚点也从未打开。
                if self.view.full_bar_drag.take().is_some() {
                    self.frame.schedule_frame();
                    return Ok(());
                }
            }
            _ => {}
        }
        // 使用最后绘制的标签页，而不是在名册事件之后重新计算的布局。
        let tab = self
            .view
            .full_tab_hits
            .tab_at(mouse.column, mouse.row)
            .filter(|_| self.conversation.app.session_tabs_available());
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.view.full_tab_press = tab.map(|id| id.map(str::to_string));
                if self.view.full_tab_press.is_some() {
                    self.view.full_press = None;
                    self.view.full_select = None;
                    self.frame.schedule_frame();
                    return Ok(());
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => self.view.full_tab_press = None,
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some(pressed) = self.view.full_tab_press.take() {
                    if tab == Some(pressed.as_deref()) {
                        let action = self.conversation.app.select_session_tab(pressed.as_deref());
                        self.on_action(action)?;
                    }
                    self.frame.schedule_frame();
                    return Ok(());
                }
            }
            _ => {}
        }
        // 在输入框中的左键单击会把光标放在那里——这是该模式目前支持的
        // 唯一活区域点击（`docs/ui/full-screen.md`）。
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            let screen = self.screen.screen();
            let height = self.live_region_height();
            // 输入框横跨整个屏幕宽度；侧栏已经删除，活区域从第 0 列开始。
            let live = ratatui::layout::Rect::new(
                0,
                screen.height.saturating_sub(height),
                screen.width,
                height.min(screen.height),
            );
            if let Some(path) =
                ui::composer_image_at(live, &self.conversation.app, mouse.column, mouse.row)
            {
                // 粘贴图片的占位符是输入框中唯一一个点击会*打开*而不是
                // 放置光标的单元（`docs/input/image-paste.md`）。
                let url = path
                    .to_str()
                    .and_then(|path| self.conversation.app.path_display().file_url(path));
                match url {
                    Some(url) => self.open_full_link(&url),
                    None => {
                        self.toast(
                            zeroth::i18n::tui::cannot_open(&path.display().to_string()),
                            ToastKind::Error,
                        );
                    }
                }
                self.view.full_press = None;
                self.view.full_select = None;
                self.frame.schedule_frame();
                return Ok(());
            }
            if let Some(cursor) =
                ui::composer_cursor_at(live, &self.conversation.app, mouse.column, mouse.row)
            {
                self.conversation.app.focus_workspace_composer();
                self.conversation.app.editor.input.set_cursor(cursor);
                // 按下就是选区的起点；拖动会把另一端拉过去，单击则什么也
                // 不选（`set_cursor` 已经放掉了旧选区）。
                self.conversation.app.editor.input.begin_selection();
                self.view.composer_press = true;
                self.view.full_press = None;
                self.view.full_select = None;
                self.frame.schedule_frame();
                return Ok(());
            }
        }
        match mouse.kind {
            // 滚轮一格 = 一行。kitty 的高精度触控板把「手指移动一行」直接翻成一个
            // 滚轮事件（`touch_scroll_multiplier`，默认 1.0），低精度滚轮鼠标则由
            // 终端自己按 `wheel_scroll_multiplier` 拆成多个事件送达；再去乘 3，就是
            // 一次轻扫跳掉三倍的距离。和 vim 的 `mousescroll=ver:1` 是同一个理由。
            MouseEventKind::ScrollUp => {
                self.view.full_press = None;
                self.view.full_select = None;
                self.scroll_full(Scroll::Lines(-1));
            }
            MouseEventKind::ScrollDown => {
                self.view.full_press = None;
                self.view.full_select = None;
                self.scroll_full(Scroll::Lines(1));
            }
            MouseEventKind::Moved => {
                let hover = self.content_row(&mouse).map(|row| (mouse.column, row));
                let on_pin = self.on_pin_row(&mouse);
                let moved = self.view.full_hover != hover || self.view.full_pin_hover != on_pin;
                if self.view.full_pin_hover != on_pin {
                    self.view.full_pin_hover = on_pin;
                }
                self.view.full_hover = hover;
                if moved {
                    self.frame.schedule_frame();
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                self.view.full_pin_press = self.on_pin_row(&mouse);
                self.view.full_press = self.full_cell(&mouse);
                self.view.full_select = None;
                self.view.full_hover = None;
                self.frame.schedule_frame();
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                // 从输入框里开始的拖动拉的是草稿自己的选区：高亮到光标
                // 经过的位置，松开后保留，输入或删除会替换它。
                if self.view.composer_press {
                    let screen = self.screen.screen();
                    let height = self.live_region_height();
                    let live = ratatui::layout::Rect::new(
                        0,
                        screen.height.saturating_sub(height),
                        screen.width,
                        height.min(screen.height),
                    );
                    if let Some(focus) = ui::composer_cursor_at(
                        live,
                        &self.conversation.app,
                        mouse.column,
                        mouse.row,
                    ) {
                        self.conversation
                            .app
                            .editor
                            .input
                            .extend_selection_to(focus);
                    }
                    self.frame.schedule_frame();
                    return Ok(());
                }
                // 从提示条上开始的拖动不算对它的点击。
                self.view.full_pin_press = false;
                if let (Some(press), Some(current)) = (self.view.full_press, self.full_cell(&mouse))
                {
                    self.view.full_select = (press != current).then_some((press, current));
                    self.view.full_hover = None;
                    self.frame.schedule_frame();
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                // 输入框里的拖动到此结束：选区留着，等输入或删除去替换它
                // （不复制——它不是对话正文的选择）。
                if std::mem::take(&mut self.view.composer_press) {
                    self.frame.schedule_frame();
                    return Ok(());
                }
                // 拖动会复制；单击（无拖动）会打开其下的链接。
                let text = self.full_selected_text();
                let clicked = self.view.full_press.take().is_some();
                let pin_click = std::mem::take(&mut self.view.full_pin_press);
                self.view.full_select = None;
                if let Some(text) = text {
                    // 选择不是 "/copy"：要说明复制了什么。
                    match clipboard::copy_to_clipboard(&text) {
                        Ok(lease) => {
                            self.clipboard_lease = lease;
                            self.toast(zeroth::i18n::tui::copied_selection(), ToastKind::Info);
                        }
                        Err(reason) => {
                            self.toast(zeroth::i18n::tui::copy_failed(&reason), ToastKind::Error);
                        }
                    }
                } else if pin_click && self.on_pin_row(&mouse) {
                    // 提示条代表窗口上方的一条提示：点击会把它带回视野
                    // （`docs/ui/conversation-tool-details-and-pin.md`）。
                    self.scroll_to_pinned_prompt();
                } else if clicked
                    && let Some(row) = self.content_row(&mouse)
                    && let Some(url) = self.full_link_at(mouse.column, row)
                {
                    self.open_full_link(&url);
                } else if clicked && let Some(row) = self.content_row(&mouse) {
                    self.toggle_full_item(row);
                }
                self.frame.schedule_frame();
            }
            _ => {}
        }
        Ok(())
    }

    /// 切换对话行下可展开的历史条目：其单元会在折叠的内联形式与 Ctrl+O
    /// 形式之间切换，下一次重建会把条目的首行固定在原处，使点击不会移动
    /// 指针下的文本（`docs/ui/full-screen.md`）。
    pub(super) fn toggle_full_item(&mut self, content_row: u16) {
        let line = self.view.full_start + usize::from(content_row);
        if let Some((start, count)) = self.view.full_live_reasoning_range
            && line >= start
            && line < start + count
        {
            self.view.full_live_reasoning_expanded = !self.view.full_live_reasoning_expanded;
            self.view.full_hover = None;
            self.frame.schedule_frame();
            return;
        }
        let Some(&(item_start, _, index)) = self
            .view
            .full_items
            .iter()
            .find(|(start, count, _)| line >= *start && line < start + count)
        else {
            return;
        };
        if !self.view.full_expanded.remove(&index) {
            self.view.full_expanded.insert(index);
        }
        let item_screen_row =
            usize::from(content_row).saturating_sub(line.saturating_sub(item_start));
        self.view.full_anchor = Some((item_start, item_screen_row));
        self.view.full_tail_dirty = true;
        self.view.full_hover = None;
        self.frame.schedule_frame();
    }

    /// 鼠标事件所在的单元，作为**尾部**位置——当它落在固定提示行之下的
    /// 已绘制对话窗口内时。
    pub(super) fn full_cell(&self, mouse: &MouseEvent) -> Option<(usize, u16)> {
        self.content_row(mouse)
            .map(|row| (self.view.full_start + usize::from(row), mouse.column))
    }

    /// 指针是否在固定提示条上？它占据帧的第一条对话行，而
    /// [`content_row`](Self::content_row) 刻意跳过这一行——提示条是控件，
    /// 不是对话。
    pub(super) fn on_pin_row(&self, mouse: &MouseEvent) -> bool {
        self.view.full_sticky_rows == 1 && mouse.row == 0
    }

    /// 对话窗口当前开始的位置：锚点，或视图未滚动时的尾部。
    pub(super) fn full_top_now(&self) -> usize {
        let max_top = self.view.full_len.saturating_sub(self.view.full_conv_h);
        self.view.full_top.unwrap_or(max_top).min(max_top)
    }

    /// 指针下方的滚动条轨道行——当指针位于滚动条列上且对话高于其窗口时。
    ///
    /// 滚动条是对话的最后一列，位于侧边栏（占据屏幕右边缘）的左侧；它从
    /// 固定提示行之下的位置开始，因为它跟踪的是窗口而不是整个对话区域
    /// （`InlineViewport::draw_full_with_tail`）。
    /// `mouse` 是否坐落在对话最后一行右对齐的“跳转到最新消息”小标签上。
    pub(super) fn on_jump_hint(&self, mouse: &MouseEvent) -> bool {
        let screen = self.screen.screen();
        let bottom = screen
            .height
            .saturating_sub(self.live_region_height())
            .saturating_sub(1);
        if mouse.row != bottom {
            return false;
        }
        let right = screen.width;
        let width = u16::try_from(ui::jump_hint_line(0).width()).unwrap_or(u16::MAX);
        mouse.column >= right.saturating_sub(width) && mouse.column < right
    }

    pub(super) fn full_bar_row(&self, mouse: &MouseEvent) -> Option<u16> {
        let screen = self.screen.screen();
        let rest = screen.width;
        if rest <= ui::SCROLLBAR_COLUMNS {
            return None;
        }
        if mouse.column != rest.saturating_sub(ui::SCROLLBAR_COLUMNS) {
            return None;
        }
        let row = self.content_row(mouse)?;
        let height = u16::try_from(self.view.full_conv_h).ok()?;
        if row >= height {
            return None;
        }
        // 放得下的对话不会绘制滚动条，因此其保留列也不接受指针。
        ui::scrollbar_thumb(
            self.view.full_len,
            self.view.full_conv_h,
            self.full_top_now(),
            height,
        )?;
        Some(row)
    }

    /// 在轨道 `row` 处按下所请求的对话顶部：单击轨道会把指针所在行放到
    /// 滑块处，而按在滑块上会恰好在其当前位置抓住它（绘制器的取整不可逆，
    /// 因此通过它映射抓取会在拖动前跳转窗口）。
    pub(super) fn full_bar_press(&self, row: u16) -> usize {
        let current = self.full_top_now();
        let height = u16::try_from(self.view.full_conv_h).unwrap_or(u16::MAX);
        let index = usize::from(row);
        let on_thumb =
            ui::scrollbar_thumb(self.view.full_len, self.view.full_conv_h, current, height)
                .is_some_and(|(start, size)| index >= start && index < start.saturating_add(size));
        if on_thumb {
            return current;
        }
        ui::scrollbar_top_for_row(self.view.full_len, self.view.full_conv_h, height, row)
            .unwrap_or(current)
    }

    /// 把固定提示条所代表的提示滚回视野：它的首行成为窗口顶部，下一帧
    /// 便会撤下提示条（消息重新可见，因此无需再作摘要）。目标像其他所有
    /// 滚动锚点一样被夹紧。
    pub(super) fn scroll_to_pinned_prompt(&mut self) {
        let Some(start) = self.view.full_pin_row else {
            return;
        };
        self.view.full_top = ui::scroll_anchor(start, self.view.full_len, self.view.full_conv_h);
        self.view.full_auto_anchor = false;
        self.view.full_hover = None;
        self.view.full_pin_hover = false;
        self.frame.schedule_frame();
    }

    /// 在 `/resume` 选择器内的一次点击：指针下的行会被高亮；若它已被高亮，
    /// 则会被恢复——即选择器的 Enter，与点击共享
    /// （[`App::click_resume_row`]）。
    pub(super) fn on_resume_mouse(&mut self, mouse: MouseEvent) -> std::io::Result<()> {
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return Ok(());
        }
        let screen = self.screen.screen();
        let area = ratatui::layout::Rect::new(0, 0, screen.width, screen.height);
        let Some(index) = ui::resume_row_at(&self.conversation.app, area, mouse.row, mouse.column)
        else {
            return Ok(());
        };
        let action = self.conversation.app.click_resume_row(index);
        self.on_action(action).map(|_| ())
    }

    /// 点击打开的**权限提示**：其行所落到的选项会被高亮；若它已被高亮，
    /// 则会被作答（[`App::click_permission_option`]）。
    ///
    /// 提示在活区域中作为其页面的**尾部**绘制（`render_permission`），
    /// 因此指针所在行从页面底部映射——与
    /// [`ui::permission_option_at`] 所做的算术相同，使用该区域自身的几何。
    pub(super) fn on_permission_mouse(&mut self, mouse: MouseEvent) -> std::io::Result<()> {
        if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
            return Ok(());
        }
        // 这些行来自**已绘制**的帧，而绝非全新的布局：提示在绘制时按活区域
        // 的高度布局，而该高度可能在点击到达前发生变化——届时重新计算会
        // 完全错过这些选项。
        let Some(index) = self.view.full_tab_hits.permission_option_at(mouse.row) else {
            return Ok(());
        };
        let action = self.conversation.app.click_permission_option(index);
        // 已作答的提示会在另一个线程上回应；该流程只说明应用是否应退出，
        // 而作答永远不会导致退出。
        self.on_action(action).map(|_| ())
    }

    /// 指针下的对话内容行（从 0 开始，位于固定提示行的下方）——当指针位于
    /// 其中时。
    pub(super) fn content_row(&self, mouse: &MouseEvent) -> Option<u16> {
        let row = usize::from(mouse.row).checked_sub(self.view.full_sticky_rows)?;
        (row < self.view.full_conv_h).then(|| u16::try_from(row).unwrap_or(u16::MAX))
    }

    /// 打开独占屏幕模式的鼠标找到的链接——`http(s)://` 或 `file://` 目标，
    /// 由 [`zeroth::open`] 分类并启动（`docs/ui/links.md` *Opening a link*）。
    ///
    /// 分类在本地、在事件循环上进行，因为本 crate 从不打开的 scheme 应当
    /// 立刻说明；而**启动**交给工作线程，因为打开器链路要等待桌面环境，
    /// 耗时可能与启动文件管理器一样长。失败会经工作线程通道返回，并以红色
    /// toast 呈现——旧代码分离了 stderr 且什么都不显示，这就是 Debian +
    /// XFCE 上损坏的打开器被理解为“点击毫无反应”的原因。
    pub(super) fn open_full_link(&mut self, url: &str) {
        let local_host = crate::tui::host::hostname();
        let Some(target) = zeroth::open::classify(url, local_host.as_deref()) else {
            self.toast(zeroth::i18n::tui::cannot_open(url), ToastKind::Error);
            return;
        };
        let opener = std::env::var_os(zeroth::open::OPENER_ENV)
            .filter(|value| !value.is_empty())
            .map(std::path::PathBuf::from);
        crate::tui::workers::spawn_open(target, opener, self.conversation.worker_tx.clone());
    }
}
