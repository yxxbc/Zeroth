//! `zeroth-app` 与 provider 层的用户可见文案：选择器、权限提示、供应商与登录失败。
//!
//! 每个字符串一个函数：整个函数体就是对 [`super::lang`] 的 match，所以漏翻是编译
//! 错误而不是运行时回退，渲染层也仍然是纯函数。
//! **英文分支必须与改动前的字面量逐字节一致**——smoke 套件用 `ZEROTH_LANG=en`
//! 跑，单元测试断言的也是这些原文。

use super::{Lang, lang};

// ---------------------------------------------------------------- 登录流程

/// `/login` 已连接列表里移除凭据那一行的动作。
pub fn login_remove_api_key() -> &'static str {
    match lang() {
        Lang::En => "Remove API key",
        Lang::Zh => "移除 API key",
    }
}

/// 登录方式：粘贴 provider 的 API key。
pub fn login_method_api_key() -> &'static str {
    match lang() {
        Lang::En => "Sign in with an API key",
        Lang::Zh => "使用 API key 登录",
    }
}

/// 登录方式：连接本地模型服务器。
pub fn login_method_local() -> &'static str {
    match lang() {
        Lang::En => "Sign in with a local model",
        Lang::Zh => "连接本地模型",
    }
}

/// 登录方式：管理连接或退出登录。
pub fn login_method_connections() -> &'static str {
    match lang() {
        Lang::En => "Manage connections / sign out",
        Lang::Zh => "管理连接 / 退出登录",
    }
}

/// 本地服务器连接成功，但它还没有任何可对话的模型。
pub fn login_connected_no_models(name: &str) -> String {
    match lang() {
        Lang::En => format!("Connected to {name}, but it has no models to chat with yet"),
        Lang::Zh => format!("{name} 已连接，但还没有可对话的模型"),
    }
}

/// 本地服务器连接成功，只有一个模型。
pub fn login_connected_one_model(name: &str) -> String {
    match lang() {
        Lang::En => format!("Connected to {name} — 1 model · run /model to use it"),
        Lang::Zh => format!("{name} 已连接 — 1 个模型 · 运行 /model 使用"),
    }
}

/// 本地服务器连接成功，有 `n` 个模型。
pub fn login_connected_many_models(name: &str, n: usize) -> String {
    match lang() {
        Lang::En => format!("Connected to {name} — {n} models · run /model to pick one"),
        Lang::Zh => format!("{name} 已连接 — {n} 个模型 · 运行 /model 选择"),
    }
}

/// 保存成功，但环境变量会覆盖刚写入的值。
pub fn login_saved_override_one(var: &str) -> String {
    match lang() {
        Lang::En => format!("Saved — unset {var} in your environment, which overrides it"),
        Lang::Zh => format!("已保存 — 环境变量 {var} 会覆盖它，请取消该变量"),
    }
}

/// 保存成功，但有多个环境变量会覆盖刚写入的值。
pub fn login_saved_override_many(vars: &str, last: &str) -> String {
    match lang() {
        Lang::En => {
            format!("Saved — unset {vars} and {last} in your environment, which override them")
        }
        Lang::Zh => format!("已保存 — 环境变量 {vars} 和 {last} 会覆盖它们，请取消这些变量"),
    }
}

// ---------------------------------------------------------------- 权限提示

/// 权限提示标题：创建文件。
pub fn permission_title_write() -> &'static str {
    match lang() {
        Lang::En => "Create file",
        Lang::Zh => "创建文件",
    }
}

/// 权限提示标题：编辑文件。
pub fn permission_title_edit() -> &'static str {
    match lang() {
        Lang::En => "Edit file",
        Lang::Zh => "编辑文件",
    }
}

/// 权限提示标题：执行命令。
pub fn permission_title_bash() -> &'static str {
    match lang() {
        Lang::En => "Bash command",
        Lang::Zh => "Bash 命令",
    }
}

/// 权限提示标题：发送会话输入。
pub fn permission_title_session() -> &'static str {
    match lang() {
        Lang::En => "Session input",
        Lang::Zh => "会话输入",
    }
}

/// 权限提示问题：是否创建文件。
pub fn permission_question_create(name: &str) -> String {
    match lang() {
        Lang::En => format!("Do you want to create {name}?"),
        Lang::Zh => format!("要创建 {name} 吗？"),
    }
}

/// 权限提示问题：是否应用这次编辑。
pub fn permission_question_edit(name: &str) -> String {
    match lang() {
        Lang::En => format!("Do you want to make this edit to {name}?"),
        Lang::Zh => format!("要修改 {name} 吗？"),
    }
}

/// 权限提示问题：是否执行命令。
pub fn permission_question_proceed() -> &'static str {
    match lang() {
        Lang::En => "Do you want to proceed?",
        Lang::Zh => "要继续吗？",
    }
}

/// 权限提示问题：是否发送这段输入。
pub fn permission_question_send_input() -> &'static str {
    match lang() {
        Lang::En => "Do you want to send this input?",
        Lang::Zh => "要发送这段输入吗？",
    }
}

/// 权限提示选项：允许。
pub fn permission_option_yes() -> &'static str {
    match lang() {
        Lang::En => "Yes",
        Lang::Zh => "是",
    }
}

/// 权限提示选项：拒绝。
pub fn permission_option_no() -> &'static str {
    match lang() {
        Lang::En => "No",
        Lang::Zh => "否",
    }
}

/// 权限提示选项：允许，并按作用域记住不再询问。
pub fn permission_option_remember_bash(scope: &str) -> String {
    match lang() {
        Lang::En => format!("Yes, and don't ask again for: {scope}"),
        Lang::Zh => format!("是，且不再询问：{scope}"),
    }
}

/// 权限提示选项：允许，且本会话不再询问。
pub fn permission_option_remember_session() -> &'static str {
    match lang() {
        Lang::En => "Yes, and don't ask again for this session",
        Lang::Zh => "是，且本会话不再询问",
    }
}

/// 权限提示选项：允许，且本会话允许所有编辑。
pub fn permission_option_allow_edits() -> &'static str {
    match lang() {
        Lang::En => "Yes, allow all edits during this session (shift+tab)",
        Lang::Zh => "是，本会话允许所有编辑（shift+tab）",
    }
}

/// 权限提示底部的按键提示：取消。
pub fn permission_hint_cancel() -> &'static str {
    match lang() {
        Lang::En => " to cancel",
        Lang::Zh => " 取消",
    }
}

/// 权限提示底部的按键提示：改写指令。
pub fn permission_hint_amend() -> &'static str {
    match lang() {
        Lang::En => " to amend",
        Lang::Zh => " 修改",
    }
}

/// 权限提示底部的按键提示：解释命令。
pub fn permission_hint_explain() -> &'static str {
    match lang() {
        Lang::En => " to explain",
        Lang::Zh => " 解释",
    }
}

/// 拒绝单元格第二行引入用户改写说明的标签。
pub fn permission_amend_label() -> &'static str {
    match lang() {
        Lang::En => "Instructions: ",
        Lang::Zh => "说明：",
    }
}

/// 用户拒绝了写入时的单元格文字。
pub fn permission_denied_write(name: &str) -> String {
    match lang() {
        Lang::En => format!("User rejected write to {name}"),
        Lang::Zh => format!("用户拒绝了写入 {name}"),
    }
}

/// 用户拒绝了编辑时的单元格文字。
pub fn permission_denied_edit(name: &str) -> String {
    match lang() {
        Lang::En => format!("User rejected edit to {name}"),
        Lang::Zh => format!("用户拒绝了修改 {name}"),
    }
}

/// 用户拒绝了命令时的单元格文字。
pub fn permission_denied_command() -> &'static str {
    match lang() {
        Lang::En => "User rejected command",
        Lang::Zh => "用户拒绝了该命令",
    }
}

/// 用户拒绝了输入时的单元格文字。
pub fn permission_denied_input() -> &'static str {
    match lang() {
        Lang::En => "User rejected input",
        Lang::Zh => "用户拒绝了该输入",
    }
}

/// 用户先要求解释时的单元格文字。
pub fn permission_explain_display() -> &'static str {
    match lang() {
        Lang::En => "User asked for an explanation first",
        Lang::Zh => "用户先要求解释",
    }
}

/// 自动模式分类器拒绝时的单元格文字（无原因）。
pub fn permission_classifier_denied() -> &'static str {
    match lang() {
        Lang::En => "Denied by auto mode classifier",
        Lang::Zh => "已被自动模式分类器拒绝",
    }
}

/// 自动模式分类器拒绝时，在其后追加原因行。
pub fn permission_classifier_reason(reason: &str) -> String {
    match lang() {
        Lang::En => format!("Denied by auto mode classifier\nReason: {reason}"),
        Lang::Zh => format!("已被自动模式分类器拒绝\n原因：{reason}"),
    }
}

// ---------------------------------------------------------------- 应用提示

/// 权限系统被关闭时尝试打开权限提示。
pub fn tool_permissions_disabled() -> &'static str {
    match lang() {
        Lang::En => "Tool permissions are disabled",
        Lang::Zh => "工具权限已禁用",
    }
}

/// 模型没有已验证的思考控制。
pub fn thinking_controls_unverified(model: &str) -> String {
    match lang() {
        Lang::En => format!("{model} has no verified thinking controls"),
        Lang::Zh => format!("{model} 没有已验证的思考控制"),
    }
}

/// 本会话无法更改某项设置。
pub fn settings_cannot_change(label: &str) -> String {
    match lang() {
        Lang::En => format!("Can't change {label} in this session"),
        Lang::Zh => format!("本会话无法更改 {label}"),
    }
}

/// 凭据存储被另一个进程占用。
pub fn credential_store_busy() -> &'static str {
    match lang() {
        Lang::En => "another Zeroth process is updating this credential; try again",
        Lang::Zh => "另一个 Zeroth 进程正在更新此凭据，请重试",
    }
}

/// 刷新后的凭据无法保存。
pub fn refresh_save_failed(key: &str, error: &str) -> String {
    match lang() {
        Lang::En => format!(
            "Refreshed credential {key} could not be saved: {error}. This session can continue, \
             but you may need /login after restarting. Check the credential store's permissions \
             and disk space."
        ),
        Lang::Zh => format!(
            "刷新后的凭据 {key} 无法保存：{error}。本会话可以继续，但重启后可能需要 /login。\
             请检查凭据存储的权限和磁盘空间。"
        ),
    }
}

/// 无法读取凭据文件。
pub fn store_read_failed(path: &str, error: &str) -> String {
    match lang() {
        Lang::En => format!("Couldn't read {path}: {error}"),
        Lang::Zh => format!("无法读取 {path}：{error}"),
    }
}

/// 无法写入凭据文件。
pub fn store_write_failed(path: &str, error: &str) -> String {
    match lang() {
        Lang::En => format!("Couldn't write {path}: {error}"),
        Lang::Zh => format!("无法写入 {path}：{error}"),
    }
}

/// 凭据文件内容无法解析。
pub fn store_parse_failed(path: &str, error: &str) -> String {
    match lang() {
        Lang::En => format!("{path} won't parse: {error}"),
        Lang::Zh => format!("{path} 无法解析：{error}"),
    }
}

/// 解析失败后的修复提示。
pub fn store_fix_hint(error: &str) -> String {
    match lang() {
        Lang::En => format!("{error} — fix or move it, then try again"),
        Lang::Zh => format!("{error} — 请修复或移走它，然后重试"),
    }
}

// ---------------------------------------------------------------- provider

/// 无法把用户输入的地址当作服务器地址。
pub fn local_unusable_address(typed: &str, example: &str) -> String {
    match lang() {
        Lang::En => format!("{typed} is not an address — type one like {example}."),
        Lang::Zh => format!("{typed} 不是有效地址 — 请按此格式填写：{example}。"),
    }
}

/// 本地服务器要求 API token。
pub fn local_verdict_unauthorized(name: &str, server: &str) -> String {
    match lang() {
        Lang::En => format!("{name} at {server} wants an API token."),
        Lang::Zh => format!("{server} 上的 {name} 需要 API token。"),
    }
}

/// 服务器有响应，但不像目标 provider。
pub fn local_verdict_not_listing(server: &str, name: &str) -> String {
    match lang() {
        Lang::En => format!("{server} answered, but not as {name} — check the address and port."),
        Lang::Zh => format!("{server} 有响应，但不像是 {name} — 请检查地址和端口。"),
    }
}

/// 服务器用 HTTP 状态码拒绝了测试。
pub fn local_verdict_answered(name: &str, server: &str, error: &str) -> String {
    match lang() {
        Lang::En => format!("{name} at {server} answered {error}"),
        Lang::Zh => format!("{server} 上的 {name} 返回了 {error}"),
    }
}

/// 连接本地服务器的 HTTP 请求失败。
pub fn local_http_failed(server: &str, message: &str) -> String {
    match lang() {
        Lang::En => format!("The connection to {server} failed: {message}"),
        Lang::Zh => format!("连接 {server} 失败：{message}"),
    }
}

/// 连接测试被用户取消。
pub fn local_test_stopped() -> &'static str {
    match lang() {
        Lang::En => "The test was stopped.",
        Lang::Zh => "测试已停止。",
    }
}

/// 服务器的上下文窗口对当前对话来说太小。
pub fn local_context_too_small(model: &str) -> String {
    match lang() {
        Lang::En => format!(
            "{model} is loaded with a context window too small for this conversation — raise \
             its context length in LM Studio, or load it with `lms load {model} \
             --context-length 32768`, then try again."
        ),
        Lang::Zh => format!(
            "{model} 加载的上下文窗口对当前对话来说太小 — 请在 LM Studio 中调大其上下文长度，\
             或用 `lms load {model} --context-length 32768` 重新加载，然后重试。"
        ),
    }
}

/// 本地服务器要求 API token，提示用户去 /login 填写。
pub fn local_refusal_wants_token(name: &str, server: &str) -> String {
    match lang() {
        Lang::En => format!("{name} at {server} wants an API token — run /login to enter it."),
        Lang::Zh => format!("{server} 上的 {name} 需要 API token — 运行 /login 填写。"),
    }
}

/// 本地服务器没有运行。
pub fn local_not_running(name: &str, server: &str) -> String {
    match lang() {
        Lang::En => format!("Nothing is answering at {server} — is {name}'s server running?"),
        Lang::Zh => format!("{server} 没有响应 — {name} 的服务器在运行吗？"),
    }
}

/// 无法解析地址中的主机名。
pub fn local_could_not_find(server: &str) -> String {
    match lang() {
        Lang::En => format!("Could not find {server} — check the address."),
        Lang::Zh => format!("找不到 {server} — 请检查地址。"),
    }
}

/// 服务器的证书不被信任。
pub fn local_untrusted_certificate(server: &str) -> String {
    match lang() {
        Lang::En => format!(
            "{server}'s certificate is not trusted — it may be self-signed. Point \
             ZEROTH_CA_FILE at its CA certificate, then test again."
        ),
        Lang::Zh => format!(
            "{server} 的证书不受信任 — 可能是自签名证书。请让 ZEROTH_CA_FILE 指向其 CA 证书，\
             然后重新测试。"
        ),
    }
}

/// 服务器不支持 https。
pub fn local_no_https(server: &str) -> String {
    match lang() {
        Lang::En => format!("{server} does not speak https — try http:// instead."),
        Lang::Zh => format!("{server} 不支持 https — 请改用 http://。"),
    }
}

/// 连接失败，且原因不属于已知类别。
pub fn local_could_not_connect(server: &str, message: &str) -> String {
    match lang() {
        Lang::En => format!("Could not connect to {server}: {message}"),
        Lang::Zh => format!("无法连接 {server}：{message}"),
    }
}

/// 服务器在超时时间内没有回应。
pub fn local_no_answer(server: &str) -> String {
    match lang() {
        Lang::En => format!("{server} did not answer in time — the server may be busy or down."),
        Lang::Zh => format!("{server} 未及时响应 — 服务器可能繁忙或已停止。"),
    }
}

/// Ollama 没有运行或地址错误。
pub fn ollama_unreachable(base: &str) -> String {
    match lang() {
        Lang::En => format!(
            "Could not reach Ollama at {base} — is `ollama serve` running? Point \
             OLLAMA_HOST at the server if it listens elsewhere."
        ),
        Lang::Zh => format!(
            "无法连接 {base} 上的 Ollama — `ollama serve` 在运行吗？若服务器监听其他地址，\
             请设置 OLLAMA_HOST。"
        ),
    }
}

/// Ollama 的主机名无法解析。
pub fn ollama_unresolved(base: &str) -> String {
    match lang() {
        Lang::En => format!("Could not resolve the Ollama host in {base} — check OLLAMA_HOST."),
        Lang::Zh => format!("无法解析 {base} 中的 Ollama 主机名 — 请检查 OLLAMA_HOST。"),
    }
}

/// 已退出登录的连接被再次使用。
pub fn connection_signed_out() -> &'static str {
    match lang() {
        Lang::En => "This connection is signed out. Run /login to reconnect.",
        Lang::Zh => "此连接已退出登录。运行 /login 重新连接。",
    }
}

/// 无法读取凭据存储。
pub fn credential_store_error(error: &str) -> String {
    match lang() {
        Lang::En => format!("Could not access the credential store: {error}"),
        Lang::Zh => format!("无法访问凭据存储：{error}"),
    }
}

/// Anthropic 账户达到消费上限。
pub fn anthropic_spend_limit() -> &'static str {
    match lang() {
        Lang::En => {
            "this account has reached its Anthropic spend limit — raise it in the Console, \
             or switch provider with /model."
        }
        Lang::Zh => {
            "此账户已达到 Anthropic 消费上限 — 请在 Console 中调高，或用 /model 切换 provider。"
        }
    }
}

/// Anthropic 拒绝了这把 API key。
pub fn anthropic_rejected_key() -> &'static str {
    match lang() {
        Lang::En => {
            "Anthropic rejected this API key — check it at platform.claude.com/settings/keys, \
             then run /login and enter it again."
        }
        Lang::Zh => {
            "Anthropic 拒绝了这把 API key — 请在 platform.claude.com/settings/keys 检查，\
             然后运行 /login 重新填写。"
        }
    }
}

/// Anthropic key 有效但无权进行该请求。
pub fn anthropic_no_permission() -> &'static str {
    match lang() {
        Lang::En => {
            "this Anthropic key isn't allowed to make that request — check the account's API \
             access in the Console."
        }
        Lang::Zh => "这把 Anthropic key 无权发起该请求 — 请在 Console 中检查账户的 API 访问权限。",
    }
}

/// Anthropic 对该账户限流。
pub fn anthropic_rate_limited() -> &'static str {
    match lang() {
        Lang::En => {
            "Anthropic is rate-limiting this account — wait for the limit to reset, \
             or switch provider with /model."
        }
        Lang::Zh => "Anthropic 正在对此账户限流 — 请等待限额重置，或用 /model 切换 provider。",
    }
}

/// Cline 拒绝了这把 API key。
pub fn cline_rejected_key() -> &'static str {
    match lang() {
        Lang::En => {
            "Cline rejected this API key — check it at app.cline.bot/dashboard/account, then \
             run /login and enter it again."
        }
        Lang::Zh => {
            "Cline 拒绝了这把 API key — 请在 app.cline.bot/dashboard/account 检查，\
             然后运行 /login 重新填写。"
        }
    }
}

/// Cline 账户余额不足。
pub fn cline_out_of_credits() -> &'static str {
    match lang() {
        Lang::En => {
            "this Cline account is out of credits — add credits at app.cline.bot/dashboard, \
             or switch provider with /model."
        }
        Lang::Zh => {
            "此 Cline 账户余额不足 — 请在 app.cline.bot/dashboard 充值，或用 /model 切换 provider。"
        }
    }
}

/// Cline 账户无权进行该请求。
pub fn cline_no_permission() -> &'static str {
    match lang() {
        Lang::En => {
            "this Cline account isn't allowed to make that request — check its access in the \
             Cline dashboard, or switch model with /model."
        }
        Lang::Zh => {
            "此 Cline 账户无权发起该请求 — 请在 Cline 控制台检查权限，或用 /model 切换模型。"
        }
    }
}

/// ClinePass 只适用于个人账户。
pub fn clinepass_org_account() -> &'static str {
    match lang() {
        Lang::En => {
            "ClinePass is for personal Cline accounts, and this is an organization account — \
             switch to your personal account at app.cline.bot, or use Cline's usage-billed \
             models through an API key."
        }
        Lang::Zh => {
            "ClinePass 仅适用于个人 Cline 账户，而当前是组织账户 — 请在 app.cline.bot 切换到个人账户，\
             或用 API key 使用 Cline 的按量计费模型。"
        }
    }
}

/// ClinePass 的当前计费窗口已达上限。
pub fn clinepass_limit(what: &str) -> String {
    match lang() {
        Lang::En => format!(
            "this account's ClinePass {what} — wait for it to reset, or switch with /model to \
             a usage-billed model or another provider."
        ),
        Lang::Zh => format!(
            "此账户的 ClinePass {what} — 请等待重置，或用 /model 切换到按量计费模型或其他 provider。"
        ),
    }
}

/// ClinePass 限额窗口的默认描述。
pub fn clinepass_default_window() -> &'static str {
    match lang() {
        Lang::En => "usage limit is reached for its current window",
        Lang::Zh => "当前窗口的使用额度已用尽",
    }
}

/// ClinePass 某个窗口的限额已用尽。
pub fn clinepass_window_limit(window: &str) -> String {
    match lang() {
        Lang::En => format!("{window} limit is reached"),
        Lang::Zh => format!("{window} 限额已用尽"),
    }
}

/// Cline 账户没有 ClinePass 订阅。
pub fn clinepass_not_subscribed() -> &'static str {
    match lang() {
        Lang::En => {
            "this Cline account has no ClinePass subscription on this key — subscribe at \
             app.cline.bot/dashboard/subscription, or use Cline's usage-billed models."
        }
        Lang::Zh => {
            "这把 key 所属的 Cline 账户没有 ClinePass 订阅 — 请在 \
             app.cline.bot/dashboard/subscription 订阅，或使用 Cline 的按量计费模型。"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::with_lang;

    #[test]
    fn english_is_the_original_literal() {
        with_lang(Lang::En, || {
            assert_eq!(login_remove_api_key(), "Remove API key");
            assert_eq!(login_method_api_key(), "Sign in with an API key");
            assert_eq!(
                login_connected_one_model("LM Studio"),
                "Connected to LM Studio — 1 model · run /model to use it"
            );
            assert_eq!(
                login_saved_override_many("A", "B"),
                "Saved — unset A and B in your environment, which override them"
            );
            assert_eq!(permission_title_write(), "Create file");
            assert_eq!(
                permission_question_create("a.rs"),
                "Do you want to create a.rs?"
            );
            assert_eq!(
                permission_option_remember_bash("cargo *"),
                "Yes, and don't ask again for: cargo *"
            );
            assert_eq!(permission_hint_cancel(), " to cancel");
            assert_eq!(
                permission_classifier_reason("too broad"),
                "Denied by auto mode classifier\nReason: too broad"
            );
            assert_eq!(
                local_not_running("LM Studio", "127.0.0.1:1234"),
                "Nothing is answering at 127.0.0.1:1234 — is LM Studio's server running?"
            );
            assert_eq!(
                ollama_unresolved("http://x"),
                "Could not resolve the Ollama host in http://x — check OLLAMA_HOST."
            );
            assert_eq!(
                connection_signed_out(),
                "This connection is signed out. Run /login to reconnect."
            );
            assert_eq!(
                anthropic_rejected_key(),
                "Anthropic rejected this API key — check it at platform.claude.com/settings/keys, \
                 then run /login and enter it again."
            );
        });
    }

    #[test]
    fn chinese_is_non_empty_and_differs() {
        with_lang(Lang::Zh, || {
            let zh = [
                login_remove_api_key(),
                login_method_api_key(),
                permission_title_write(),
                permission_option_yes(),
                permission_hint_cancel(),
                permission_denied_command(),
                local_test_stopped(),
                connection_signed_out(),
                anthropic_rate_limited(),
                clinepass_not_subscribed(),
            ];
            for text in zh {
                assert!(!text.is_empty());
                assert!(!text.is_ascii(), "translation should be Chinese: {text}");
            }
            assert_eq!(
                login_connected_one_model("LM Studio"),
                "LM Studio 已连接 — 1 个模型 · 运行 /model 使用"
            );
            assert_eq!(permission_question_edit("a.rs"), "要修改 a.rs 吗？");
            assert_eq!(
                permission_classifier_reason("太宽泛"),
                "已被自动模式分类器拒绝\n原因：太宽泛"
            );
        });
    }

    #[test]
    fn english_and_chinese_differ() {
        let en = with_lang(Lang::En, || permission_question_proceed().to_string());
        let zh = with_lang(Lang::Zh, || permission_question_proceed().to_string());
        assert_ne!(en, zh);
    }
}
