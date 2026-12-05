//! Locale catalogs for the chrome a user reads.
//!
//! One [`Lang`], one [`Key`] enum, one table per language. A key is an enum
//! rather than a string so a missing translation is a compile error, not a
//! runtime fallback. The active language is thread-local (the palette's
//! pattern): `main` detects it once, tests scope it with [`with_lang`], and
//! every renderer stays a pure function of its inputs.
//!
//! Scope: user-facing chrome (`esc to interrupt`, the headless refusal, a few
//! pickers/toasts). Model-facing prompts and long demo scripts are not
//! translated here (`docs/research/i18n.md`).

use std::cell::Cell;

/// A language the UI can paint.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Lang {
    /// English — the default when the environment says nothing.
    #[default]
    En,
    /// Simplified Chinese.
    Zh,
}

impl Lang {
    /// Parse a locale-ish string: `zh`, `zh_CN`, `zh-Hans`, `zh_TW` are all
    /// Chinese; everything else, including an empty value, is English.
    #[must_use]
    pub fn parse(value: &str) -> Self {
        let value = value.trim().to_ascii_lowercase();
        if value.starts_with("zh") {
            Self::Zh
        } else {
            Self::En
        }
    }
}

thread_local! {
    /// The active language, set at the boundary or by a test. `None` falls
    /// back to [`detect`].
    static ACTIVE: Cell<Option<Lang>> = const { Cell::new(None) };
}

/// The language the environment asks for: `ZEROTH_LANG` first, then
/// `LC_ALL`/`LC_MESSAGES`/`LANG`. Pure over the four values so the precedence
/// is unit-tested without touching the process environment.
#[must_use]
pub fn detect_from(
    explicit: Option<&str>,
    lc_all: Option<&str>,
    lc_messages: Option<&str>,
    lang: Option<&str>,
) -> Lang {
    explicit
        .filter(|value| !value.trim().is_empty())
        .or_else(|| lc_all.filter(|value| !value.trim().is_empty()))
        .or_else(|| lc_messages.filter(|value| !value.trim().is_empty()))
        .or(lang)
        .map_or(Lang::En, Lang::parse)
}

/// [`detect_from`] over this process's environment.
#[must_use]
pub fn detect() -> Lang {
    let var = |name: &str| std::env::var(name).ok();
    detect_from(
        var("ZEROTH_LANG").as_deref(),
        var("LC_ALL").as_deref(),
        var("LC_MESSAGES").as_deref(),
        var("LANG").as_deref(),
    )
}

/// Make `lang` the active language for this thread.
pub fn set_lang(lang: Lang) {
    ACTIVE.with(|active| active.set(Some(lang)));
}

/// The active language. The boundary (`main`) sets it from [`detect`] once;
/// a library default is English, so unit tests are deterministic whatever the
/// developer's `LANG` is.
#[must_use]
pub fn lang() -> Lang {
    ACTIVE.with(Cell::get).unwrap_or_default()
}

/// Run `f` under `lang`, restoring the previous setting after. The tests' and
/// the `/settings` preview's scoping primitive.
pub fn with_lang<T>(lang: Lang, f: impl FnOnce() -> T) -> T {
    let previous = ACTIVE.with(Cell::get);
    set_lang(lang);
    let out = f();
    ACTIVE.with(|active| active.set(previous));
    out
}

/// The **bin crate**'s chrome (`src/tui/**`): toast texts, action failures,
/// resume/export/loop messages. Split out of this file so the three layers
/// (bin, `zeroth-app`, `zeroth-ui`) can be translated side by side without
/// editing one catalog.
pub mod tui;

/// The **`zeroth-ui` crate**'s rendered chrome: menu labels, panel headings,
/// empty states, hints and the status strip's prose.
pub mod ui;

/// The **`zeroth-app` / provider layer**'s user-facing text: pickers,
/// permission prompts, provider and login failures.
pub mod app;

/// One user-facing string. Adding a variant forces every language table to
/// answer it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// The status line's escape hint.
    EscToInterrupt,
    /// Headless mode's refusal when no model is configured.
    NoModel,
    /// The `/model` picker's loading placeholder.
    LoadingModels,
    /// Its trailing `loading more…` counter while fetches are outstanding.
    LoadingMore,
    /// The full-screen "jump to latest message" chip.
    JumpToLatest,
    /// Permission modes, as the footer and sidebar name them.
    ModeManual,
    ModeEdit,
    ModeAuto,
    ModeMaster,
}

/// The string for `key` in the active language.
#[must_use]
pub fn tr(key: Key) -> &'static str {
    match lang() {
        Lang::En => en(key),
        Lang::Zh => zh(key),
    }
}

const fn en(key: Key) -> &'static str {
    match key {
        Key::EscToInterrupt => "esc to interrupt",
        Key::NoModel => {
            "no model is configured: sign in and pick one with /login and /model in an \
             interactive session, or set ZEROTH_PROVIDER, ZEROTH_MODEL and the provider's key \
             (ZEROTH_DUMMY=1 runs the offline demo)"
        }
        Key::LoadingModels => "Loading models…",
        Key::LoadingMore => "loading more…",
        Key::JumpToLatest => "Jump to latest message",
        Key::ModeManual => "manual",
        Key::ModeEdit => "edit",
        Key::ModeAuto => "auto",
        Key::ModeMaster => "master",
    }
}

const fn zh(key: Key) -> &'static str {
    match key {
        Key::EscToInterrupt => "esc 中断",
        Key::NoModel => {
            "还没有配置模型：在 TUI 里用 /login 登录、用 /model 选择模型，\
             或者设置 ZEROTH_PROVIDER / ZEROTH_MODEL 和对应的 API key"
        }
        Key::LoadingModels => "正在加载模型…",
        Key::LoadingMore => "还在加载…",
        Key::JumpToLatest => "跳到最新消息",
        Key::ModeManual => "手动",
        Key::ModeEdit => "编辑",
        Key::ModeAuto => "自动",
        Key::ModeMaster => "完全放行",
    }
}

/// The `/model` switch toast.
#[must_use]
pub fn switched_model(id: &str) -> String {
    match lang() {
        Lang::En => format!("Switched model to {id}"),
        Lang::Zh => format!("已切换到模型 {id}"),
    }
}

/// The Ctrl+T thinking-mode toast.
#[must_use]
pub fn thinking_set(label: &str) -> String {
    match lang() {
        Lang::En => format!("Thinking: {label}"),
        Lang::Zh => format!("思考档位：{label}"),
    }
}

/// The `/mascot` switch toast.
#[must_use]
pub fn mascot_set(name: &str) -> String {
    match lang() {
        Lang::En => format!("Mascot: {name}"),
        Lang::Zh => format!("吉祥物：{name}"),
    }
}

/// The `/theme` switch toast.
#[must_use]
pub fn theme_set(name: &str) -> String {
    match lang() {
        Lang::En => format!("Theme: {name}"),
        Lang::Zh => format!("主题：{name}"),
    }
}

/// The open-failure toast's prefix, in front of a reason.
#[must_use]
pub fn open_failed(reason: &str) -> String {
    match lang() {
        Lang::En => format!("Opening failed: {reason}"),
        Lang::Zh => format!("打开失败：{reason}"),
    }
}

/// The reason a click found no file: the path, verbatim, is the useful part.
#[must_use]
pub fn open_not_found(path: &str) -> String {
    match lang() {
        Lang::En => format!("file not found: {path}"),
        Lang::Zh => format!("找不到文件：{path}"),
    }
}

/// The reason no opener could be run at all.
#[must_use]
pub fn open_no_opener() -> &'static str {
    match lang() {
        Lang::En => "no opener installed",
        Lang::Zh => "没有可用的打开程序",
    }
}

/// A slash command's one-line pitch in the active language, or `None` when
/// the table is the one to use (English, or a command this table has not
/// translated yet). The command **names** never translate.
#[must_use]
pub fn command_description(name: &str) -> Option<&'static str> {
    if lang() != Lang::Zh {
        return None;
    }
    Some(match name {
        "clear" => "清空对话",
        "copy" => "把最后一条回复复制到剪贴板",
        "export" => "把整段对话复制或保存为纯文本",
        "init" => "生成一份 AGENTS.md 贡献指南",
        "bug" => "报告 bug —— 在 yxxbc/zeroth 开一个脱敏 issue",
        "compact" => "总结对话，释放上下文空间",
        "context" => "查看上下文窗口里有什么",
        "usage" => "查看订阅的用量上限",
        "resume" => "接续一段已保存的对话",
        "cd" => "把会话移到另一个工作目录",
        "model" => "切换当前模型",
        "diff" => "审阅 Git 改动",
        "login" => "登录、添加 API key，或连接本地模型",
        "logout" => "退出账户或移除 API key",
        "settings" => "打开设置菜单",
        "theme" => "选择配色主题",
        "mascot" => "选择横幅吉祥物",
        "spinner" => "选择状态 spinner 样式",
        "hooks" => "浏览 hooks，逐个信任或停止信任",
        "skills" => "浏览 skills，逐个启用或停用",
        "donate" => "支持项目：链接与 X Layer 地址",
        "secrets" => "保存 agent 使用但看不到的凭据",
        "new" => "开始一段新对话",
        "loop" => "运行一个循环或自定节奏的任务",
        "goal" => "朝一个目标迭代工作",
        "quit" => "退出应用",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_locale_precedence_is_explicit_then_lcall_then_messages_then_lang() {
        assert_eq!(
            detect_from(Some("zh_CN"), Some("en_US"), Some("en_US"), Some("en_US")),
            Lang::Zh
        );
        assert_eq!(
            detect_from(None, Some("zh_TW"), Some("en_US"), Some("en_US")),
            Lang::Zh
        );
        assert_eq!(detect_from(None, Some(""), Some("zh_CN"), None), Lang::Zh);
        assert_eq!(detect_from(None, None, None, Some("en_GB")), Lang::En);
        assert_eq!(detect_from(None, None, None, None), Lang::En);
        assert_eq!(Lang::parse("ZH-hans"), Lang::Zh);
    }

    #[test]
    fn every_key_has_both_languages_and_they_differ() {
        for key in [
            Key::EscToInterrupt,
            Key::NoModel,
            Key::LoadingModels,
            Key::LoadingMore,
            Key::JumpToLatest,
            Key::ModeManual,
            Key::ModeEdit,
            Key::ModeAuto,
            Key::ModeMaster,
        ] {
            assert!(!en(key).is_empty(), "{key:?}");
            assert!(!zh(key).is_empty(), "{key:?}");
            assert_ne!(en(key), zh(key), "{key:?} is untranslated");
        }
    }

    #[test]
    fn dynamic_toasts_speak_the_active_language() {
        assert_eq!(
            with_lang(Lang::Zh, || switched_model("deepseek-v4-pro")),
            "已切换到模型 deepseek-v4-pro"
        );
        assert_eq!(with_lang(Lang::En, || theme_set("Mocha")), "Theme: Mocha");
        assert_eq!(with_lang(Lang::Zh, || mascot_set("Crest")), "吉祥物：Crest");
        assert_eq!(
            with_lang(Lang::Zh, || thinking_set("high")),
            "思考档位：high"
        );
    }

    #[test]
    fn slash_command_pitches_translate_while_the_names_stay_put() {
        assert_eq!(
            with_lang(Lang::Zh, || command_description("clear")),
            Some("清空对话")
        );
        assert_eq!(with_lang(Lang::En, || command_description("clear")), None);
        assert_eq!(with_lang(Lang::Zh, || command_description("nope")), None);
    }

    #[test]
    fn open_failures_read_as_a_sentence_in_each_language() {
        assert_eq!(
            with_lang(Lang::Zh, || open_failed(&open_not_found("/tmp/x.rs"))),
            "打开失败：找不到文件：/tmp/x.rs"
        );
        assert_eq!(
            with_lang(Lang::En, || open_failed(open_no_opener())),
            "Opening failed: no opener installed"
        );
    }

    #[test]
    fn with_lang_scopes_and_restores_the_active_language() {
        set_lang(Lang::En);
        assert_eq!(tr(Key::EscToInterrupt), "esc to interrupt");
        let zh = with_lang(Lang::Zh, || tr(Key::EscToInterrupt));
        assert_eq!(zh, "esc 中断");
        assert_eq!(lang(), Lang::En, "the scope restored the previous language");
    }
}
