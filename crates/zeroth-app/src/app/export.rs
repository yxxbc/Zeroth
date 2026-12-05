//! `/export` 页面：把对话导出为纯文本，放进剪贴板或存成文件。参见
//! `docs/ui/export.md`。
//!
//! 它是 `/copy` 的姊妹页 —— `/copy` 只取最后一条回复，这里取**整段**记录 ——
//! 形态则与 `/donate` 页面一致：一个只读的、替换输入框的选择器，**不接受
//! 文本输入**，两行即两个答案；打开期间独占全部按键，隐藏硬件光标，让它的
//! 落点跟随高亮的 `❯`。纯逻辑侧只决定“导出什么”（屏幕上的记录，由
//! `ui::export_text` 渲染）和“导到哪里”（[`ExportTarget`]）；剪贴板写入、
//! 文件写入以及 toast 都由边界层完成（`tui::export`）。

use super::*;

/// `/export` 发现没有可导出的对话时显示的临时提示 —— 与 `/compact` 的
/// `Nothing to compact` 同一规则：温和地拒绝，不留下空文件，用户无需处理。
pub const EXPORT_EMPTY_NOTICE: &str = "Nothing to export";

/// 导出目标 —— 页面的两行，顺序即列出顺序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExportTarget {
    /// 系统剪贴板，复用 `/copy` 的路径。
    Clipboard,
    /// 工作目录下的 `conversation-YYYY-MM-DD-HHMMSS.txt` 文件
    /// （[`export_file_name`]）。
    File,
}

impl ExportTarget {
    /// 页面的行，按顺序：先是剪贴板（不留下任何东西的选择），再是文件。
    pub const ALL: [Self; 2] = [Self::Clipboard, Self::File];

    /// 行标签，即“导到哪里”的答案。
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Clipboard => "Copy to clipboard",
            Self::File => "Save to file",
        }
    }
}

/// 已打开的 `/export` 页面状态（关闭时 [`App`] 上为 `None`）：只记录 `❯`
/// 停在哪一行。仅此而已 —— 行是常量，页面也不接收文本。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportPicker {
    /// 高亮行在 [`ExportTarget::ALL`] 中的下标。
    pub selected: usize,
}

/// 导出文件的名字：`conversation-YYYY-MM-DD-HHMMSS.txt`。日期按 ISO 写，
/// 时间连成一串数字，各字段补零，于是文件名按写入顺序排序。`date`/`time`
/// 来自边界层的时钟（本地时间，与 rollout 自己的命名一致：
/// `session::rollout_rel_path`）。
///
/// `dup` 是边界层发现已被占用的同名数量：`0` 即普通名字，`1` 表示同名文件
/// 已存在、这次以 `-2` 收尾，依此类推。因此同一秒内的两次导出不会互相覆盖，
/// 第二个文件在名字里就说明自己是第二个。
#[must_use]
pub fn export_file_name(date: (i32, u32, u32), time: (u32, u32, u32), dup: u32) -> String {
    let (year, month, day) = date;
    let (hour, minute, second) = time;
    let suffix = match dup {
        0 => String::new(),
        n => format!("-{}", n + 1),
    };
    format!(
        "conversation-{year:04}-{month:02}-{day:02}-{hour:02}{minute:02}{second:02}{suffix}.txt"
    )
}

/// 页面上的一个结果：关闭页面，或者选中某一行。
enum ExportKeyOutcome {
    /// 页面关闭、不改目标 —— Esc 与 Ctrl+C。
    Closed,
    /// 选中这一行（越界的下标由调用方按“什么都没选中”处理，页面保持打开）。
    Pick(usize),
}

impl App {
    /// 有可导出的对话吗？看的是**屏幕上**的记录 —— 子代理会话视图里就是
    /// 该子代理自己的记录，否则是主记录（`/copy` 的规则）—— 至少有一条。
    /// 只看实时尾部不算：回合在流式输出之前就会记下用户消息，因此空记录
    /// 就是空对话。
    #[must_use]
    pub fn export_available(&self) -> bool {
        match self.viewed_agent() {
            Some(run) => !run.history.is_empty(),
            None => !self.conversation.history.is_empty(),
        }
    }

    /// 打开 `/export` 页面，高亮停在剪贴板行。先收起 `?` 面板、命令面板和
    /// 文件选择器（它们与被页面接管的输入框共用位置）—— 所有选择器的打开
    /// 规则。
    pub fn open_export_picker(&mut self) {
        self.shortcuts_open = false;
        self.command_menu = None;
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.composer.backtrack = Backtrack::default();
        self.menus.export_picker = Some(ExportPicker::default());
    }

    /// 收起页面（Esc、Ctrl+C 或选中一行）：输入框回来。不切换视图 —— 它
    /// 从来就不是覆盖层。
    pub fn close_export_picker(&mut self) {
        self.menus.export_picker = None;
    }

    /// 页面打开时高亮的目标。
    #[must_use]
    pub fn highlighted_export_target(&self) -> Option<ExportTarget> {
        let picker = self.menus.export_picker.as_ref()?;
        ExportTarget::ALL.get(picker.selected).copied()
    }

    /// 选中第 `index` 行：有效则关闭页面并返回导出动作，越界则什么都不做
    /// （页面保持打开）。
    fn take_export_row(&mut self, index: usize) -> Option<Action> {
        let target = ExportTarget::ALL.get(index).copied()?;
        self.close_export_picker();
        Some(Action::Export(target))
    }

    /// `/export` 页面打开时的按键处理 —— `/donate` 语法，**独占**所有按键
    /// （在 [`on_key`] 顶部路由）：↑/↓ 在两端环绕，Home/End 跳到首尾，
    /// 数字键跳到对应行**并选中它**，Enter 选中高亮行，Esc 与 Ctrl+C 关闭。
    /// 选中即**关闭页面**：选择本来就是页面存在的全部意义，而且与 `/donate`
    /// 不同，这里没有第二件要从同一页面取走的东西。
    ///
    /// [`on_key`]: App::on_key
    pub(super) fn on_key_export_picker(&mut self, key: KeyEvent) -> Action {
        // Ctrl+C 关闭页面（绝不退出 —— 选择器家族的规则）。
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.close_export_picker();
            return Action::CloseExportPicker;
        }
        let len = ExportTarget::ALL.len();
        let Some(picker) = self.menus.export_picker.as_mut() else {
            return Action::None;
        };
        let mut selected = picker.selected;
        let mut outcome = None;
        match key.code {
            KeyCode::Up => selected = wrap_step(selected, len, -1),
            KeyCode::Down => selected = wrap_step(selected, len, 1),
            KeyCode::Home => selected = 0,
            KeyCode::End => selected = len.saturating_sub(1),
            KeyCode::Enter => outcome = Some(ExportKeyOutcome::Pick(selected)),
            // 数字键跳到它的绝对行并选中（`/donate` 页面的 jump-activate
            // 规则）。超出行的数字不代表任何目标，直接忽略。
            KeyCode::Char(c @ '1'..='9')
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                outcome = Some(ExportKeyOutcome::Pick((c as usize) - ('1' as usize)));
            }
            KeyCode::Esc => outcome = Some(ExportKeyOutcome::Closed),
            _ => {}
        }
        picker.selected = selected;
        match outcome {
            Some(ExportKeyOutcome::Closed) => {
                self.close_export_picker();
                Action::CloseExportPicker
            }
            Some(ExportKeyOutcome::Pick(index)) => {
                self.take_export_row(index).unwrap_or(Action::None)
            }
            None => Action::None,
        }
    }
}
