//! 斜杠命令面板及其效果（`/clear`、`/copy`、`/init`——
//! `docs/state/init.md`）。

use super::*;

/// /diff 可用于复核。
#[test]
fn diff_command_is_available_for_review() {
    let app = App::new();
    let commands = app.commands();
    let matches = matching_commands(&commands, "diff");
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].name, "diff");
}

/// 打出斜杠会关闭条带并打开命令面板。
#[test]
fn a_slash_closes_the_band_and_opens_the_palette() {
    // 条带与面板绝不同时出现。
    let mut app = App::new();
    app.on_key(key(KeyCode::Char('?')));
    app.on_key(key(KeyCode::Char('/')));
    assert!(!app.shortcuts_open);
    assert!(app.command_menu.is_some());
    assert_eq!(app.editor.input.text(), "/");
}

/// command_query 能识别裸斜杠 token。
#[test]
fn command_query_detects_a_bare_slash_token() {
    assert_eq!(command_query("/"), Some(""));
    assert_eq!(command_query("/cl"), Some("cl"));
    assert_eq!(command_query("/clear"), Some("clear"));
}

/// 非命令输入时 command_query 返回 None。
#[test]
fn command_query_is_none_for_non_command_input() {
    assert_eq!(command_query(""), None);
    assert_eq!(command_query("hello"), None);
    assert_eq!(command_query("ask /clear"), None); // not at the start
    assert_eq!(command_query("/clear me"), None); // past a space → args, not a token
    assert_eq!(command_query("/a\nb"), None); // a newline ends the token too
}

/// 命令注册表非空，名字唯一且全小写。
#[test]
fn the_command_registry_is_non_empty_with_unique_lowercase_names() {
    assert!(!COMMANDS.is_empty());
    let mut seen = std::collections::HashSet::new();
    for c in COMMANDS {
        assert!(!c.name.is_empty());
        assert!(
            !c.name.starts_with('/'),
            "names are stored without the slash"
        );
        assert_eq!(c.name, c.name.to_lowercase(), "names are lowercase");
        assert!(
            seen.insert(c.name.as_ref()),
            "duplicate command /{}",
            c.name
        );
    }
}

/// 面板描述简洁，且不含产品名。
#[test]
fn palette_descriptions_are_concise_and_product_name_free() {
    // 面板描述绝不出现产品名——“Exit
    // zeroth”并不比“Exit the app”多说什么——并且要留在标准
    // 80 列终端在描述列之后留下的 53 列内（先扣掉 `→`
    // 标记的两列和名字列的 25 列），这样
    // 默认视图每条命令占一行（更窄的终端会
    // 换行而非裁切——`ui::command_menu_lines`）。
    for cmd in COMMANDS {
        assert!(
            !cmd.description.to_lowercase().contains("zeroth"),
            "/{} mentions the product name: {:?}",
            cmd.name,
            cmd.description
        );
        assert!(
            cmd.description.len() <= 53,
            "/{}'s description outgrows the 80-column room: {:?}",
            cmd.name,
            cmd.description
        );
    }
    let desc = |name: &str| {
        COMMANDS
            .iter()
            .find(|c| c.name == name)
            .unwrap_or_else(|| panic!("/{name} is registered"))
            .description
            .as_ref()
    };
    assert_eq!(desc("quit"), "Exit the app");
    // hooks 浏览器也是改变 hook 信任的地方
    // （docs/state/config-review.md），所以面板里就这么写。
    assert_eq!(
        desc("hooks"),
        "Browse hooks and trust or stop trusting each one"
    );
    // `/trust` 已移除：hooks 与项目 MCP 服务器改为启动时
    // 询问，并在 `/hooks` 与 `/mcp` 里管理
    // （docs/state/config-review.md）。
    assert!(
        COMMANDS.iter().all(|c| c.name != "trust"),
        "/trust is no longer a command"
    );
    // `/login` 有三种进入方式，只提一个键的描述会让
    // 跑本地服务器的人白找那个键（docs/providers/local-models.md）。
    assert_eq!(
        desc("login"),
        "Sign in, add an API key, or connect a local model"
    );
}

/// 匹配按名字前缀过滤，不区分大小写。
#[test]
fn matching_commands_filters_by_name_prefix_case_insensitively() {
    assert_eq!(
        matching_commands(COMMANDS, "").len(),
        COMMANDS.len(),
        "an empty query lists everything"
    );
    let hits = matching_commands(COMMANDS, "CO");
    assert!(hits.iter().any(|c| c.name == "copy"));
    assert!(
        hits.iter().all(|c| {
            c.name.starts_with("co") || c.aliases.iter().any(|alias| alias.starts_with("co"))
        }),
        "every match shares the prefix by name or alias"
    );
}

/// exit 是 quit 的别名，不自占一行。
#[test]
fn exit_is_an_alias_of_quit_and_gets_no_row_of_its_own() {
    // codex 同样响应 `/quit` 与 `/exit`；面板仍只列一
    // 行——别名只加宽查找。
    let mut app = App::new();
    type_str(&mut app, "/exit");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::Quit);
    assert!(app.editor.input.is_empty(), "the command was consumed");
    let matches = matching_commands(COMMANDS, "exit");
    assert_eq!(matches.len(), 1, "one row answers /exit: {matches:?}");
    assert_eq!(matches[0].name, "quit");
    assert_eq!(matches[0].effect, CommandEffect::Quit);
    // 别名的前缀选中同一行——绝不选第二行。
    let mut app = App::new();
    type_str(&mut app, "/exi");
    assert_eq!(
        app.highlighted_command().map(|c| c.name.into_owned()),
        Some("quit".to_string())
    );
    // `/quit` 本身仍按名字匹配，两种写法都不会让多余的行
    // 漏进注册表。
    assert!(COMMANDS.iter().all(|c| c.name != "exit"));
    assert_eq!(matching_commands(COMMANDS, "qui").len(), 1);
}

/// 别名小写、不带斜杠，且绝不遮蔽命令名。
#[test]
fn aliases_are_lowercase_slashless_and_never_shadow_a_command_name() {
    let names: std::collections::HashSet<&str> = COMMANDS.iter().map(|c| c.name.as_ref()).collect();
    for command in COMMANDS {
        for alias in command.aliases.iter() {
            assert!(!alias.is_empty(), "/{} has an empty alias", command.name);
            assert!(
                !alias.starts_with('/'),
                "/{}'s alias carries the slash",
                command.name
            );
            assert_eq!(*alias, alias.to_lowercase(), "aliases are lowercase");
            assert!(
                !names.contains(alias),
                "/{}'s alias {alias:?} shadows a listed command",
                command.name
            );
            assert!(
                COMMANDS
                    .iter()
                    .filter(|c| c.aliases.contains(alias))
                    .count()
                    == 1,
                "alias {alias:?} is claimed twice"
            );
        }
    }
}

/// 输入斜杠在顶部打开命令面板。
#[test]
fn typing_a_slash_opens_the_command_palette_at_the_top() {
    let mut app = App::new();
    app.on_key(key(KeyCode::Char('/')));
    let menu = app.command_menu.as_ref().expect("the palette is open");
    assert_eq!(menu.selected(), 0);
    assert_eq!(
        app.highlighted_command().map(|c| c.name.into_owned()),
        Some("clear".to_string()),
        "the list opens on /clear"
    );
}

/// mcp 不再是命令。
#[test]
fn mcp_is_no_longer_a_command() {
    assert!(COMMANDS.iter().all(|command| command.name != "mcp"));
    let mut app = App::new();
    assert!(app.commands().iter().all(|command| command.name != "mcp"));
    type_chars(&mut app, "/mcp");
    assert!(app.command_menu.is_some());
    assert!(app.highlighted_command().is_none());
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert_eq!(app.editor.input.text(), "/mcp");
}

/// help 不再是命令。
#[test]
fn help_is_no_longer_a_command() {
    // 面板就是命令清单：每条命令、它的作用，以及一个
    // `(n/total)` 计数说明共有多少。`/help` 只是把同一份
    // 清单打印进滚动区，所以被移除——注册表里没有它的
    // 行，输入它匹配不到任何东西，回车就像其它未命中一样
    // 被吞掉，而不是作为消息发给模型。
    assert!(
        COMMANDS.iter().all(|c| c.name != "help"),
        "/help is no longer a command"
    );
    let mut app = App::new();
    type_chars(&mut app, "/help");
    assert!(app.command_menu.is_some(), "the palette is open");
    assert!(app.highlighted_command().is_none(), "and matches nothing");
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert_eq!(app.editor.input.text(), "/help", "the draft stays");
}

/// 退格删掉斜杠会关闭面板。
#[test]
fn backspacing_the_slash_closes_the_palette() {
    let mut app = App::new();
    app.on_key(key(KeyCode::Char('/')));
    assert!(app.command_menu.is_some());
    app.on_key(key(KeyCode::Backspace));
    assert!(app.command_menu.is_none(), "removing the slash closes it");
}

/// Esc 关闭面板，而不是退出。
#[test]
fn esc_closes_the_palette_instead_of_quitting() {
    let mut app = App::new();
    app.on_key(key(KeyCode::Char('/')));
    assert_eq!(
        app.on_key(key(KeyCode::Esc)),
        Action::None,
        "esc dismisses the palette, it does not quit"
    );
    assert!(app.command_menu.is_none());
}

/// 离开再进入命令模式会重开面板。
#[test]
fn leaving_and_re_entering_command_mode_reopens_the_palette() {
    let mut app = App::new();
    app.on_key(key(KeyCode::Char('/')));
    app.on_key(key(KeyCode::Esc)); // dismissed
    app.on_key(key(KeyCode::Backspace)); // delete '/', input now empty
    assert!(app.command_menu.is_none());
    app.on_key(key(KeyCode::Char('/'))); // re-enter command mode
    assert!(
        app.command_menu.is_some(),
        "re-entering reopens the palette"
    );
}

// --- /init（docs/state/init.md） ---

/// 面板以简洁描述列出 /init。
#[test]
fn the_palette_lists_init_with_a_concise_description() {
    // codex 的描述带着产品名（“……instructions for
    // zeroth”）；面板要求描述简洁且
    // 不含产品名。
    let init = COMMANDS
        .iter()
        .position(|c| c.name == "init")
        .expect("/init is registered");
    let cmd = &COMMANDS[init];
    assert_eq!(cmd.description, "Create an AGENTS.md contributor guide");
    assert_eq!(cmd.effect, CommandEffect::Init);
    // codex 的面板相邻关系：Init 紧挨在 Compact 之前列出
    // （它的枚举顺序）——与文档一致，像 MENU_MAX_ROWS 一样被钉住。
    let compact = COMMANDS
        .iter()
        .position(|c| c.name == "compact")
        .expect("/compact is registered");
    assert_eq!(init + 1, compact, "/init lists right before /compact");
}

/// 空闲时 /init 提交预置提示词。
#[test]
fn slash_init_submits_the_canned_prompt_when_idle() {
    // codex 的 /init 就是 submit_user_message(INIT_PROMPT)：整段预置
    // 提示词作为普通用户回合发出——回显成 ❯ 消息、
    // 记录、打检查点——具体工作由模型的工具循环完成。
    // 尾部空白会被裁掉：文件末尾的换行会折成
    // 一个空行，message_lines 会把它填充成 ❯ 单元格下方一条
    // 多余的全宽暗色行（codex 在渲染时也做同样的
    // 裁剪，即 display_lines 的 trim_end_matches）。
    let mut app = App::new();
    type_str(&mut app, "/init");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Submit(INIT_PROMPT.trim_end().to_string())
    );
    assert!(app.editor.input.is_empty());
    assert!(app.command_menu.is_none());
}

/// 打开搜索会关掉面板，取消后也保持关闭。
#[test]
fn opening_the_search_closes_the_palette_and_canceling_keeps_it_closed() {
    let mut app = searchable_app(&["git status"]);
    app.editor.input = TextArea::new();
    type_query(&mut app, "/he"); // typing a bare /token opens the palette
    assert!(app.command_menu.is_some());
    app.on_key(ctrl('r'));
    assert!(app.command_menu.is_none(), "search owns the keys");
    app.on_key(key(KeyCode::Esc));
    assert_eq!(app.editor.input.text(), "/he");
    assert!(app.command_menu.is_none(), "cancel restores the draft only");
}

/// 预览中的斜杠 token 不开面板，接受后才开。
#[test]
fn a_previewed_slash_token_does_not_open_the_palette_but_accepting_does() {
    let mut app = App::new();
    // 裸 /token 可能经 Ctrl+C 清空输入区进入历史。
    app.editor.input = TextArea::from_text("/clear");
    app.on_key(ctrl('c'));
    app.on_key(ctrl('r'));
    type_query(&mut app, "clear");
    assert_eq!(app.editor.input.text(), "/clear");
    assert!(app.command_menu.is_none(), "previews never pop the palette");
    app.on_key(key(KeyCode::Enter));
    assert!(
        app.command_menu.is_some(),
        "accepting re-derives the palette, like ↑-recall"
    );
}

/// shell 模式下命令面板永不打开。
#[test]
fn the_palette_never_opens_in_shell_mode() {
    let mut app = App::new();
    type_query(&mut app, "!/he");
    assert!(app.shell_mode);
    assert_eq!(app.editor.input.text(), "/he");
    assert!(
        app.command_menu.is_none(),
        "a /token inside a shell command is literal"
    );
}

/// 回合中 /resume 被提示拒绝。
#[test]
fn slash_resume_mid_turn_is_rejected_with_a_toast() {
    // codex 在任务运行时阻止 /resume（它会整体替换
    // 对话）——选择器绝不在活动回合之上打开，而
    // 拒绝是短暂提示，不是滚动区里的一条记录。
    let mut app = App::new();
    app.begin_stream();
    type_chars(&mut app, "/resume");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Toast(RESUME_BUSY_NOTICE.to_string()),
    );
    assert_eq!(app.nav.view, View::Conversation);
    assert!(app.overlays.resume_picker.is_none());
}

/// 打开选择器会放弃面板与快捷键条。
#[test]
fn opening_the_picker_abandons_the_palette_and_shortcuts() {
    let mut app = App::new();
    app.shortcuts_open = true;
    app.open_model_picker("m1");
    assert!(!app.shortcuts_open);
    assert!(app.command_menu.is_none());
}

// ===== 逐 tier 的速度命令（docs/providers/fast-mode.md） =====

fn fast_tier() -> ServiceTier {
    ServiceTier::new("priority", "Fast", "1.5x speed, increased usage")
}

fn ultrafast_tier() -> ServiceTier {
    ServiceTier::new("ultrafast", "Ultrafast", "The fastest available responses.")
}

fn two_tiers() -> Option<SpeedState> {
    SpeedState::new(vec![fast_tier(), ultrafast_tier()], None)
}

/// 按名字取出面板里属于速度 tier 的行。
fn tier_rows(app: &App) -> Vec<String> {
    app.commands()
        .iter()
        .filter(|c| matches!(c.effect, CommandEffect::ServiceTier(_)))
        .map(|c| c.name.to_string())
        .collect()
}

/// 注册表没有静态的 fast 命令。
#[test]
fn the_registry_has_no_static_fast_command() {
    // 快速模式是由模型清单派生的逐 tier 命令
    // （codex 的 `SlashCommandItem::ServiceTier`）：不列任何 tier 的模型
    // 不会有对应行，面板绝不提供切不过去的速度。
    assert!(
        COMMANDS.iter().all(|c| c.name != "fast"),
        "the static registry carries no /fast"
    );
    assert!(
        !COMMANDS
            .iter()
            .any(|c| matches!(c.effect, CommandEffect::ServiceTier(_))),
        "no tier is hardcoded"
    );
    let app = App::new();
    assert_eq!(
        app.commands().len(),
        COMMANDS.len(),
        "no tier listed, no tier row"
    );
    assert!(tier_rows(&app).is_empty());
    assert!(matching_commands(&app.commands(), "fast").is_empty());
}

/// 每个列出的 tier 都在 model 之后成为命令。
#[test]
fn every_listed_tier_becomes_a_command_right_after_model() {
    // codex 把 tier 命令直接插在 /model 之后，每个列出的 tier
    // 一条，按记录里的顺序；行的描述就是
    // 后端为该 tier 给出的费用说明。
    let mut app = App::new();
    app.set_speed(two_tiers());
    let commands = app.commands();
    let names: Vec<&str> = commands.iter().map(|c| c.name.as_ref()).collect();
    let model = names.iter().position(|n| *n == "model").expect("/model");
    assert_eq!(&names[model + 1..model + 3], ["fast", "ultrafast"]);
    assert_eq!(names.len(), COMMANDS.len() + 2);
    let fast = &commands[model + 1];
    assert_eq!(fast.description, "1.5x speed, increased usage");
    assert_eq!(fast.effect, CommandEffect::ServiceTier(fast_tier()));
    let ultrafast = &commands[model + 2];
    assert_eq!(ultrafast.description, "The fastest available responses.");
    assert_eq!(
        ultrafast.effect,
        CommandEffect::ServiceTier(ultrafast_tier())
    );
    // 过滤把它们当作普通行处理。
    let ultra: Vec<&SlashCommand> = matching_commands(&commands, "ULTRA");
    assert_eq!(ultra.len(), 1);
    assert_eq!(ultra[0].name, "ultrafast");
    // 切到不列 tier 的模型后，这些行又消失。
    app.set_speed(None);
    assert!(tier_rows(&app).is_empty());
    assert!(matching_commands(&app.commands(), "ultra").is_empty());
}

/// tier 行在信息较少的记录上优雅降级。
#[test]
fn a_tier_row_degrades_gracefully_on_a_record_that_says_less() {
    // 记录没描述的 tier 得到通用描述，而不是
    // 空列；名字不能作为面板 token 的 tier
    // 不出现；与内建命令同名的 tier 绝不遮蔽内建命令
    // （内建命令是通往其它一切的门）。
    let bare = ServiceTier::new("priority", "Fast", "");
    let unusable = ServiceTier::new("x", "!!!", "");
    let clash = ServiceTier::new("y", "Model", "a tier that would shadow /model");
    let mut app = App::new();
    app.set_speed(SpeedState::new(vec![bare.clone(), unusable, clash], None));
    assert_eq!(tier_rows(&app), ["fast"]);
    let commands = app.commands();
    let fast = commands.iter().find(|c| c.name == "fast").unwrap();
    assert_eq!(fast.description, "Toggle fast mode");
    assert_eq!(fast.effect, CommandEffect::ServiceTier(bare));
    assert_eq!(
        commands.iter().filter(|c| c.name == "model").count(),
        1,
        "/model is listed once, and it is the built-in"
    );
    assert_eq!(
        commands.iter().find(|c| c.name == "model").unwrap().effect,
        CommandEffect::Model
    );
}

/// set_speed 播种并清除状态。
#[test]
fn set_speed_seeds_and_clears_the_state() {
    let mut app = App::new();
    assert!(app.speed.is_none(), "unknown/unsupported by default");
    app.set_speed(two_tiers());
    let state = app.speed.as_ref().expect("seeded");
    assert_eq!(state.tiers, vec![fast_tier(), ultrafast_tier()]);
    assert_eq!(
        state.tier, None,
        "standard until a tier command says otherwise"
    );
    app.set_speed(None);
    assert!(
        app.speed.is_none(),
        "a switch to a model listing no tier clears it"
    );
}

/// tier 命令切换对应 tier，并把选择交给循环。
#[test]
fn a_tier_command_toggles_its_tier_and_hands_the_loop_the_selection() {
    // codex 的 `toggle_service_tier_from_ui`：命令的 tier 未被选中时就选它，
    // 已选中则回到 standard——另一个 tier 的命令
    // 直接切到那个 tier，中间不必经过 standard。
    let mut app = App::new();
    app.set_speed(two_tiers());
    type_chars(&mut app, "/ultrafast");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::SetSpeed(Some(ultrafast_tier())),
        "standard steps straight to ultrafast"
    );
    assert_eq!(
        app.speed.as_ref().unwrap().tier.as_deref(),
        Some("ultrafast")
    );
    assert_eq!(app.editor.input.text(), "", "the command is consumed");
    assert!(app.command_menu.is_none(), "and the palette closed");
    type_chars(&mut app, "/fast");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::SetSpeed(Some(fast_tier())),
        "ultrafast → fast directly"
    );
    type_chars(&mut app, "/fast");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::SetSpeed(None),
        "the selected tier's own command is the way back to standard"
    );
    assert_eq!(app.speed.as_ref().unwrap().tier, None);
}

/// 模型列表为空时，tier 命令匹配不到任何东西。
#[test]
fn a_tier_command_typed_on_a_model_listing_none_matches_nothing() {
    // 没有行就不运行：查询匹配不到命令，回车像其它未命中一样
    // 被吞掉，`/fast` 绝不会作为消息发给模型。
    let mut app = App::new();
    app.set_session_info("dummy_model_name", "~/repo");
    type_chars(&mut app, "/fast");
    assert!(app.command_menu.is_some(), "the palette is open");
    assert!(app.highlighted_command().is_none());
    assert_eq!(app.on_key(key(KeyCode::Enter)), Action::None);
    assert_eq!(app.editor.input.text(), "/fast", "the draft stays");
    assert!(app.speed.is_none());
}

/// tier 命令在回合中为下一回合生效。
#[test]
fn a_tier_command_works_mid_turn_for_the_next_turn() {
    // 和 /model、Ctrl+T 一样，切换从不碰运行中的回合——
    // tier 只是搭上下一请求。
    let mut app = App::new();
    app.set_speed(two_tiers());
    app.begin_stream();
    type_chars(&mut app, "/fast");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::SetSpeed(Some(fast_tier()))
    );
    assert!(app.turn_active(), "the turn keeps running underneath");
}

// ===== /cd（docs/state/change-directory.md） =====

/// cd 是列出并要求路径的命令。
#[test]
fn cd_is_a_listed_command_that_asks_for_a_path() {
    let cmd = COMMANDS
        .iter()
        .find(|c| c.name == "cd")
        .expect("/cd is registered");
    assert_eq!(cmd.effect, CommandEffect::ChangeDirectory);
    assert!(
        cmd.description.len() <= 53,
        "the palette row fits: {:?}",
        cmd.description
    );
    // 面板行本身就是门，不是目录浏览器：在裸 `/cd` 上按
    // 回车只解释用法，不会移动任何地方。
    let mut app = App::new();
    type_str(&mut app, "/cd");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Toast(CD_USAGE_NOTICE.to_string())
    );
    assert!(app.command_menu.is_none());
}

/// 带路径的 cd 把参数交给循环。
#[test]
fn cd_with_a_path_hands_the_loop_the_argument() {
    let mut app = App::new();
    type_str(&mut app, "/cd ../other-repo");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::ChangeDirectory("../other-repo".to_string())
    );
    assert!(app.editor.input.is_empty(), "the command was consumed");
    assert!(app.command_menu.is_none());
    // 含空格的路径原样保留——由循环规范化。
    let mut app = App::new();
    type_str(&mut app, "/cd /tmp/My Projects");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::ChangeDirectory("/tmp/My Projects".to_string())
    );
}

/// 回合中像 resume 一样拒绝 cd。
#[test]
fn cd_is_refused_mid_turn_like_resume() {
    // 回合运行中移动目录会把一个回合劈到两个目录——
    // 它的后端线程按自己的节奏解决工具。拒绝沿用
    // /resume 的提示，而不是让循环必须防的动作。
    let mut app = App::new();
    app.begin_stream();
    app.push_chunk("streaming…");
    type_str(&mut app, "/cd /tmp");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Toast(CD_BUSY_NOTICE.to_string())
    );
    // 面板路径像每条命令一样吃掉 token——与 `/resume`
    // 回合中提示同形，也是重试要重新输 `/cd` 的原因。
    assert!(app.editor.input.is_empty());
    assert!(app.command_menu.is_none());
}

/// /bug 把报告作为提示词回合提交，问题被插入其中。
#[test]
fn slash_bug_files_a_report_as_a_prompt_turn_with_the_problem_interpolated() {
    // /bug <problem> 提交 BUG_PROMPT，把 {REPORT} 换成问题，
    // 像 /init 一样裁掉尾部空白——复现、脱敏和建 issue
    // 都由模型完成。见 docs/state/bug.md。
    let mut app = App::new();
    type_str(&mut app, "/bug the parser drops trailing commas");
    let expected = Action::Submit(bug_prompt("the parser drops trailing commas"));
    assert_eq!(app.on_key(key(KeyCode::Enter)), expected);
    assert!(app.editor.input.is_empty());
    assert!(app.command_menu.is_none());
    assert_eq!(
        app.last_bug_report.as_deref(),
        Some("the parser drops trailing commas"),
        "the report is remembered for the recall"
    );
    let submitted = match expected {
        Action::Submit(text) => text,
        _ => unreachable!(),
    };
    assert!(submitted.contains("the parser drops trailing commas"));
    assert!(
        !submitted.contains(BUG_REPORT_PLACEHOLDER),
        "the placeholder is replaced"
    );
}

/// 裸 /bug 以用法行作答。
#[test]
fn a_bare_bug_answers_with_the_usage_line() {
    let mut app = App::new();
    type_str(&mut app, "/bug");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Toast(BUG_USAGE_NOTICE.to_string())
    );
}

/// 回合中像 init 一样拒绝 bug。
#[test]
fn bug_is_refused_mid_turn_like_init() {
    let mut app = App::new();
    app.begin_stream();
    app.push_chunk("streaming…");
    type_str(&mut app, "/bug something broke");
    assert_eq!(
        app.on_key(key(KeyCode::Enter)),
        Action::Toast(BUG_BUSY_NOTICE.to_string())
    );
}

/// 预置的 bug 提示词召回为 /bug 命令。
#[test]
fn a_canned_bug_prompt_recalls_as_the_bug_command() {
    let mut app = App::new();
    let report = "the tab completion leaves a stray space";
    app.last_bug_report = Some(report.to_string());
    assert_eq!(
        app.recall_label(&bug_prompt(report)),
        format!("/bug {report}")
    );
    // 其它内容原样召回。
    assert_eq!(app.recall_label("hello"), "hello");
}
