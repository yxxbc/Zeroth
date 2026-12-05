//! `/secrets` 页面：按占位符列出用户的 secret，值本身全程遮罩，并提供一个
//! 新增/编辑表单。参见 `docs/state/secrets.md`。
//!
//! 它和 `/donate` 一样是替换输入框的页面，但会接收文本：表单的三个字段是它
//! 自己的，绝不用 [`App::editor`]（模态层可能把它暂存起来，一次大粘贴还会把
//! 它折叠）；值保存在 [`SecretValue`] 里，其 `Debug` 输出为 `<redacted>`。
//! 页面列出的是边界层注入的 [`SecretMeta`]，因此纯逻辑核心从不持有任何已存
//! 的值 —— 编辑一个 secret 时，值字段从空白开始。
//!
//! 另一半是用户在别处输入的文本：消息、`!` 命令或回答里的已存值，经
//! [`SecretRedactor`] 替换为占位符后进入对话（[`App::redact_typed`]）。
//! 那个接口只做“从文本里取出值”这一件事，不碰文件、不打日志
//! （`docs/state/secrets.md` 的 *What the user types*）。

use std::borrow::Cow;

use super::*;
use zeroth_model::secrets::{
    MAX_SECRET_CONTEXT_CHARS, MAX_SECRET_NAME_LEN, RedactedMessage, SecretDraft, SecretMeta,
    SecretRedactor, SecretValue, normalize_name, normalize_name_char, validate_draft,
};
use zeroth_text::textarea::TextArea;

/// 表单当前聚焦的字段。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SecretField {
    /// 占位符携带的名字。
    #[default]
    Name,
    /// 值 —— 显示时遮罩。
    Value,
    /// 告知智能体的那一行上下文。
    Context,
}

impl SecretField {
    /// 字段的固定顺序，`next`/`prev` 在它上面环绕。
    const ORDER: [Self; 3] = [Self::Name, Self::Value, Self::Context];

    /// 这个字段在顺序表里的位置。
    const fn index(self) -> usize {
        match self {
            Self::Name => 0,
            Self::Value => 1,
            Self::Context => 2,
        }
    }

    /// 下一个字段 —— Tab、↓ 与 Enter 的方向，首尾相接。
    #[must_use]
    pub fn next(self) -> Self {
        Self::ORDER[(self.index() + 1) % Self::ORDER.len()]
    }

    /// 上一个字段 —— Shift+Tab 与 ↑ 的方向，首尾相接。
    #[must_use]
    pub fn prev(self) -> Self {
        Self::ORDER[(self.index() + Self::ORDER.len() - 1) % Self::ORDER.len()]
    }
}

/// 新增/编辑表单。
#[derive(Debug, Clone, Default)]
pub struct SecretForm {
    /// 正在编辑的 secret 名；`None` 表示新增。
    pub original: Option<String>,
    /// 按键进入的字段。
    pub focus: SecretField,
    /// 名字，边输入边规范化。
    pub name: TextArea,
    /// 目前输入的值 —— 显示处一律遮罩，且从不从已存 secret 载入：编辑时留空
    /// 即保留原值。
    pub value: SecretValue,
    /// 上下文一行。
    pub context: TextArea,
    /// 上一次 Enter 被拒的原因，以红色显示在字段下方。
    pub error: Option<String>,
}

impl SecretForm {
    /// 基于已有 secret 的表单：填入名字与上下文，值**不填** —— 页面从不
    /// 持有已存值。
    fn edit(meta: &SecretMeta) -> Self {
        Self {
            original: Some(meta.name.clone()),
            name: TextArea::from_text(&meta.name),
            context: TextArea::from_text(&meta.context),
            ..Self::default()
        }
    }

    /// 表单将要提交的草稿：编辑时值留空表示沿用已存值（`value: None`）。
    #[must_use]
    pub fn draft(&self) -> SecretDraft {
        let keep_stored = self.original.is_some() && self.value.is_empty();
        SecretDraft {
            original: self.original.clone(),
            name: self.name.text().to_string(),
            value: (!keep_stored).then(|| self.value.clone()),
            context: self.context.text().trim().to_string(),
        }
    }

    /// 往聚焦字段输入 `c`：名字先规范化（[`normalize_name_char`]）再截断，
    /// 上下文只截断。
    fn type_char(&mut self, c: char) {
        match self.focus {
            SecretField::Name => {
                let room = self.name.text().chars().count() < MAX_SECRET_NAME_LEN;
                if let Some(c) = normalize_name_char(c)
                    && room
                {
                    self.name.insert_char(c);
                }
            }
            SecretField::Value => self.value.push(c),
            SecretField::Context => {
                if self.context.text().chars().count() < MAX_SECRET_CONTEXT_CHARS {
                    self.context.insert_char(c);
                }
            }
        }
    }

    /// 往聚焦字段粘贴 `text`：名字规范化，值原样进入（保存时才 trim），
    /// 上下文压成一行。
    fn paste(&mut self, text: &str) {
        match self.focus {
            SecretField::Name => {
                let room = MAX_SECRET_NAME_LEN.saturating_sub(self.name.text().chars().count());
                let name: String = normalize_name(text).chars().take(room).collect();
                self.name.insert_str(&name);
            }
            SecretField::Value => self.value.push_str(text),
            SecretField::Context => {
                let room =
                    MAX_SECRET_CONTEXT_CHARS.saturating_sub(self.context.text().chars().count());
                let line: String = text
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(room)
                    .collect();
                self.context.insert_str(&line);
            }
        }
    }

    /// 聚焦字段上的 Backspace。
    fn backspace(&mut self) {
        match self.focus {
            SecretField::Name => self.name.delete_backward(),
            SecretField::Value => {
                self.value.pop();
            }
            SecretField::Context => self.context.delete_backward(),
        }
    }

    /// Ctrl+U：清空聚焦字段。
    fn clear_focused(&mut self) {
        match self.focus {
            SecretField::Name => self.name.clear(),
            SecretField::Value => self.value.clear(),
            SecretField::Context => self.context.clear(),
        }
    }

    /// 聚焦的文本字段 —— 值为 `None`：遮罩没有可移动的地方，所以值字段
    /// 不接收光标移动。
    fn focused_text(&mut self) -> Option<&mut TextArea> {
        match self.focus {
            SecretField::Name => Some(&mut self.name),
            SecretField::Value => None,
            SecretField::Context => Some(&mut self.context),
        }
    }
}

/// 已打开的页面（关闭时 [`App`] 上为 `None`）。
#[derive(Debug, Clone, Default)]
pub struct SecretsPage {
    /// 高亮行：某个 secret 的下标，或最后一个 secret 之后的那一行
    /// `+ Add a secret`。
    pub selected: usize,
    /// 第一次 `d` 请求删除的 secret；第二次 `d` 才确认。
    pub confirm_delete: Option<String>,
    /// 新增/编辑时打开的表单。
    pub form: Option<SecretForm>,
}

impl App {
    /// 页面列出的 secret —— 只有名字和上下文，绝无值。
    #[must_use]
    pub fn secret_metas(&self) -> &[SecretMeta] {
        &self.secret_metas
    }

    /// 注入存储里的 secret（启动时及每次变更后由边界层调用）：把打开的页面
    /// 选中的行夹回范围，并撤回针对已消失 secret 的待确认删除。
    pub fn set_secret_metas(&mut self, metas: Vec<SecretMeta>) {
        self.secret_metas = metas;
        let rows = self.secret_metas.len() + 1;
        if let Some(page) = &mut self.secrets_page {
            page.selected = page.selected.min(rows - 1);
            let gone = page
                .confirm_delete
                .as_ref()
                .is_some_and(|name| !self.secret_metas.iter().any(|meta| meta.name == *name));
            if gone {
                page.confirm_delete = None;
            }
        }
    }

    /// 交出会话 secrets 的“替换”那一半（边界层在启动时调用一次）：此后用户
    /// 输入的已存值会以占位符进入对话。它与存储共享状态，因此之后的保存或
    /// 删除无需再次调用。参见 `docs/state/secrets.md` 的 *What the user
    /// types*。
    pub fn set_secret_redactor(&mut self, redactor: SecretRedactor) {
        self.secret_redactor = redactor;
    }

    /// 把用户**将要发送**的 `text` 变成对话可以保留的样子：每个已存值换成
    /// 它的占位符，用户自己写的占位符原样保留
    /// （[`SecretStore::redact_message`]），被遮罩的 secret 记下来供边界层的
    /// toast 使用（[`take_masked_secrets`]）。草稿的收口点
    /// （`take_input`）会调用它；用户从输入框之外发送的文本也一样：被拒调用
    /// 的反馈、命令行的 `[PROMPT]`。
    ///
    /// [`SecretStore::redact_message`]: zeroth_model::secrets::SecretStore::redact_message
    /// [`take_masked_secrets`]: App::take_masked_secrets
    #[must_use]
    pub fn redact_typed(&mut self, text: String) -> String {
        let (redacted, masked) = self.mask_typed(text);
        self.note_masked(&masked);
        redacted
    }

    /// 只遮罩不记账：返回替换后的文本及被遮罩的名字，供可能永远不会发送的
    /// 输入使用（被清空的草稿、尚未提交的回答）—— 那些场合
    /// [`redact_typed`](App::redact_typed) 会过早地宣告。
    pub(super) fn mask_typed(&self, text: String) -> (String, Vec<String>) {
        let RedactedMessage {
            text: redacted,
            masked,
        } = self.secret_redactor.redact_message(&text);
        let replaced = match redacted {
            Cow::Owned(value) => Some(value),
            Cow::Borrowed(_) => None,
        };
        (replaced.unwrap_or(text), masked)
    }

    /// 记下 `names` 在刚发送的文本里被遮罩，每个只记一次。
    pub(super) fn note_masked(&mut self, names: &[String]) {
        for name in names {
            if !self.masked_secrets.contains(name) {
                self.masked_secrets.push(name.clone());
            }
        }
    }

    /// 取走自上次调用以来在发送中遮罩过的 secret —— 边界层的 toast 用它们
    /// 报名字（[`masked_notice`]），因此每次发送只提示一次。只有发送才会
    /// 记账：被清空的草稿、按 Esc 留下的回答、超时的问题都只遮罩，不出声。
    ///
    /// [`masked_notice`]: zeroth_model::secrets::masked_notice
    pub fn take_masked_secrets(&mut self) -> Vec<String> {
        std::mem::take(&mut self.masked_secrets)
    }

    /// 在首行打开 `/secrets` 页面 —— 第一个 secret，没有 secret 时则是新增行。
    /// 会先收起 `?` 面板、命令面板和文件选择器（它们与被页面接管的输入框共用
    /// 位置）—— 所有选择器的打开规则。
    pub fn open_secrets_page(&mut self) {
        self.shortcuts_open = false;
        self.command_menu = None;
        self.overlays.file_search = None;
        self.overlays.skill_picker = None;
        self.composer.backtrack = Backtrack::default();
        self.secrets_page = Some(SecretsPage::default());
    }

    /// 关闭页面 —— 连同未提交的表单一起丢弃。
    pub fn close_secrets_page(&mut self) {
        self.secrets_page = None;
    }

    /// 边界层保存了 `name`：表单收起回到列表，高亮保存的那一行。
    pub fn secret_saved(&mut self, name: &str) {
        let index = self.secret_metas.iter().position(|meta| meta.name == name);
        if let Some(page) = &mut self.secrets_page {
            page.form = None;
            page.confirm_delete = None;
            if let Some(index) = index {
                page.selected = index;
            }
        }
    }

    /// 边界层保存失败：草稿留在原地，并附上原因。
    pub fn secret_save_failed(&mut self, reason: &str) {
        if let Some(form) = self
            .secrets_page
            .as_mut()
            .and_then(|page| page.form.as_mut())
        {
            form.error = Some(reason.to_string());
        }
    }

    /// 页面打开时的按键 —— 它独占**全部**按键（在 [`App::on_key`] 顶部路由），
    /// Ctrl+O 也不例外，因此没有任何东西能漏到下面的输入框。Ctrl+C 在任何
    /// 位置都关闭（绝不退出，选择器家族的规则）；其余按键归列表或表单。
    pub(super) fn on_key_secrets_page(&mut self, key: KeyEvent) -> Action {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.close_secrets_page();
            return Action::CloseSecretsPage;
        }
        let editing = self
            .secrets_page
            .as_ref()
            .is_some_and(|page| page.form.is_some());
        match editing {
            true => self.on_key_secret_form(key),
            false => self.on_key_secret_list(key),
        }
    }

    /// 列表：↑/↓ 环绕，Home/End 跳转，Enter 编辑（在最后一行则新增），
    /// `n` 新增，`c` 复制占位符，`d`（或 Delete）先询问、第二次确认删除 ——
    /// 期间任何其它键都撤回询问 —— Esc 关闭。
    fn on_key_secret_list(&mut self, key: KeyEvent) -> Action {
        if key.code == KeyCode::Esc {
            self.close_secrets_page();
            return Action::CloseSecretsPage;
        }
        let rows = self.secret_metas.len() + 1;
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let Some(page) = self.secrets_page.as_mut() else {
            return Action::None;
        };
        let highlighted = self.secret_metas.get(page.selected);
        let asked = page.confirm_delete.take();
        match key.code {
            KeyCode::Up => page.selected = wrap_step(page.selected, rows, -1),
            KeyCode::Down => page.selected = wrap_step(page.selected, rows, 1),
            KeyCode::Home => page.selected = 0,
            KeyCode::End => page.selected = rows - 1,
            KeyCode::Enter => {
                page.form = Some(match highlighted {
                    Some(meta) => SecretForm::edit(meta),
                    None => SecretForm::default(),
                });
            }
            KeyCode::Char('n' | 'N' | 'a' | 'A') if plain => {
                page.form = Some(SecretForm::default());
            }
            KeyCode::Char('d' | 'D') | KeyCode::Delete if plain => {
                if let Some(meta) = highlighted {
                    if asked.as_deref() == Some(meta.name.as_str()) {
                        return Action::DeleteSecret(meta.name.clone());
                    }
                    page.confirm_delete = Some(meta.name.clone());
                }
            }
            KeyCode::Char('c' | 'C') if plain => {
                if let Some(meta) = highlighted {
                    return Action::CopySecretPlaceholder(meta.name.clone());
                }
            }
            _ => {}
        }
        Action::None
    }

    /// 表单：输入进入聚焦字段（名字边输入边规范化，值遮罩），Tab/↓ 与
    /// Shift+Tab/↑ 移动，Enter 前进并在最后一个字段保存，Ctrl+U 清空字段，
    /// Esc 回到列表。存储会拒绝的草稿绝不离开页面：原因显示在字段下方，
    /// 焦点跳到出错的那个字段。
    fn on_key_secret_form(&mut self, key: KeyEvent) -> Action {
        let names: Vec<String> = self
            .secret_metas
            .iter()
            .map(|meta| meta.name.clone())
            .collect();
        let Some(page) = self.secrets_page.as_mut() else {
            return Action::None;
        };
        if key.code == KeyCode::Esc {
            page.form = None;
            return Action::None;
        }
        let Some(form) = page.form.as_mut() else {
            return Action::None;
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let plain = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        match key.code {
            KeyCode::Tab | KeyCode::Down => form.focus = form.focus.next(),
            KeyCode::BackTab | KeyCode::Up => form.focus = form.focus.prev(),
            KeyCode::Enter if form.focus != SecretField::Context => {
                form.focus = form.focus.next();
            }
            KeyCode::Enter => {
                let draft = form.draft();
                let refused = match validate_draft(&draft, &names) {
                    Ok(()) => return Action::SaveSecret(draft),
                    Err(error) => error,
                };
                form.focus = match refused.is_about_name() {
                    true => SecretField::Name,
                    false => SecretField::Value,
                };
                form.error = Some(refused.to_string());
                return Action::None;
            }
            KeyCode::Char('u') if ctrl => {
                form.clear_focused();
                form.error = None;
            }
            KeyCode::Char(c) if plain => {
                form.type_char(c);
                form.error = None;
            }
            KeyCode::Backspace => {
                form.backspace();
                form.error = None;
            }
            KeyCode::Left => form
                .focused_text()
                .into_iter()
                .for_each(TextArea::move_left),
            KeyCode::Right => form
                .focused_text()
                .into_iter()
                .for_each(TextArea::move_right),
            KeyCode::Home => form
                .focused_text()
                .into_iter()
                .for_each(TextArea::move_home),
            KeyCode::End => form.focused_text().into_iter().for_each(TextArea::move_end),
            KeyCode::Delete => {
                if let Some(text) = form.focused_text() {
                    text.delete_forward();
                    form.error = None;
                }
            }
            _ => {}
        }
        Action::None
    }

    /// 页面打开时的括号粘贴：进入聚焦字段，绝不落到下面的输入框 —— 粘贴来的
    /// 值不能变成一条消息。列表上没有可粘贴的字段，直接忽略。
    pub(super) fn paste_into_secrets_page(&mut self, pasted: &str) {
        if let Some(form) = self
            .secrets_page
            .as_mut()
            .and_then(|page| page.form.as_mut())
        {
            form.paste(pasted);
            form.error = None;
        }
    }
}
