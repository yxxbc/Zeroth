//! macOS：借 AppKit 自己把粘贴板上的图**转成 PNG**，专治 arboard 读不了的形状。
//!
//! macOS 的截图落在粘贴板上是 **`public.tiff`**，而 `NSImage.tiffRepresentation`
//! 默认按**每通道 16 位**写（`bitsPerSample = 16,16,16,16`、`sampleFormat = 3`）。
//! arboard 的 macOS 后端要到那份 TIFF 就交给 `image` crate，而它的 TIFF 解码器
//! 拒绝这个形状（`Unhandled TIFF sample format 3 for 16 bits`），于是
//! [`arboard::Clipboard::get_image`] 对最普通的一张 macOS 截图回答
//! `Err(ConversionFailure)`；而 [`super::read_clipboard_image`] 的原始字节兜底又把
//! 一切错误翻成 `None`——一张满的剪贴板就这么报成了**“剪贴板上没有图片”**。
//!
//! 要注意哪些本来就成立，也就能理解本模块为什么只是兜底：`public.png` 复制与
//! 8 位 TIFF 都能被 arboard 正常读出来，因为 `NSPasteboard` **会做类型转换**——它会
//! 把 PNG owner 的图按需重编码成 TIFF。它不肯做的是把 16 位 TIFF 降成 `image` 能解
//! 的 8 位：原始 16 位字节原样给过来。所以快路径一个字都不动，只有那次拒绝才落到
//! 这里。
//!
//! **为什么用 `osascript` 而不是直接调 AppKit。** 转换需要
//! `NSBitmapImageRep::representationUsingType:properties:`，而 `objc2-app-kit` 把它
//! 标成 `unsafe`——本 crate 设了 `unsafe_code = "forbid"`（`Cargo.toml`）。
//! `/usr/bin/osascript` 是苹果自己的二进制、本来就会说 AppKit，于是本 crate 既不用
//! `unsafe` 也不加依赖；代价是**只在失败路径上**多一个子进程（截图实测约 150 ms），
//! 而那本来就在工作线程上、不在事件循环里。
//!
//! 仍然拿不到图的——复制的是文本、复制的是文件（那条由 arboard 的 `file_list()`
//! 处理）、自动化权限被拒——一律回答 `Ok(None)` / [`StreamError::Failed`]，由调用方
//! 报它自己的拒绝理由。
//!
//! 本模块分三块：会话闸门（[`require_gui_session`]，纯判定在 [`judge_session`]）、
//! 转换器（[`coerce_into`]）、以及把 `osascript` 的失败翻成人话的映射
//! （[`refusal_for`]）。闸门排在构造 arboard 与 `osascript` **之前**，所以没有窗口
//! 服务器的会话压根不会去碰它们。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::StreamError;

/// `launchctl managername` 对一个**窗口服务器**会话的回答：`Aqua` 是已登录的桌面，
/// `Background`（守护进程、`ssh` 登录）与 `LoginWindow`（锁屏）都没有可读的粘贴板。
const AQUA_SESSION: &str = "Aqua";

/// 没有 GUI 会话时拒绝粘贴的理由，以及替代做法——和 Linux 那条是一对：把图片文件
/// 存到这个会话够得着的地方，让 Zeroth 去读它的路径。
pub(super) const NO_GUI_SESSION_REASON: &str = "no desktop clipboard in this session (it is \
     not a GUI login, so `NSPasteboard` has nothing to read). Save the image file where this \
     session can reach it, then ask Zeroth to read its path";

/// 自动化权限缺失时拒绝粘贴的理由：macOS 用 **TCC** 把关“一个应用读另一个应用的剪贴
/// 板”，而那个授权框只会在 GUI 会话里弹出来。点名具体的面板很重要——"自动化"是多数人
/// 从没打开过的子页面。
pub(super) const AUTOMATION_DENIED_REASON: &str = "macOS has not allowed this terminal to read \
     the clipboard. Allow it in System Settings → Privacy & Security → Automation, then try \
     again — or save the image file where this session can reach it and ask Zeroth to read \
     its path";

// ===== 会话闸门 =====

/// 这个进程到底有没有粘贴板——在构造 arboard 或 `osascript` **之前**就判掉，是
/// [`super::require_display`] 在 macOS 上的对应物。
///
/// `launchctl managername` 对已登录桌面回答 `Aqua`，对守护进程或 `ssh` 登录回答
/// `Background`。`ssh` 值得一提：与 Linux 不同，macOS 确实会给终端应用留着显示环境，
/// 但一个从未进入窗口服务器的会话读不到粘贴板，arboard 的 `generalPasteboard` 在那里
/// 只会给 NULL。先问一句，拒绝理由才能说清原因，而不是“clipboard unavailable: …”。
pub(super) fn require_gui_session() -> Result<(), String> {
    judge_session(session_name().as_deref())
}

/// [`require_gui_session`] 用的那条规则，纯对 `launchctl` 的回答判定，于是不必碰真实
/// 会话就能单测：`None`（问不出来）放行——问不出来不该拒绝一次本可成功的粘贴；
/// `Aqua` 放行；其余拒绝。
pub(super) fn judge_session(name: Option<&str>) -> Result<(), String> {
    match name {
        None => Ok(()),
        Some(name) if is_desktop_session(name) => Ok(()),
        Some(_) => Err(NO_GUI_SESSION_REASON.to_string()),
    }
}

/// `launchctl managername` 的回答（去空白）；读不出来时 `None`。
fn session_name() -> Option<String> {
    let output = Command::new("/bin/launchctl")
        .arg("managername")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// 一个 `launchctl managername` 的回答是不是桌面会话。除 `Aqua` 之外——空回答也算——
/// 都不是。
pub(super) fn is_desktop_session(managername: &str) -> bool {
    managername.trim() == AQUA_SESSION
}

// ===== 把 AppKit 的图转成 PNG =====

/// 让 AppKit 把粘贴板上的图**以 PNG** 写进 `path`。
///
/// `the clipboard as «class PNGf»` 是一次**类型转换**：AppKit 把粘贴板上的图加载
/// （16 位 TIFF、PNG、它能打开的 file URL）再重编码成 PNG，与在预览里按 ⌘V 完全一样。
/// 粘贴板上没有图时它失败并报 `-1700`（"can't make … into the expected type"），所以
/// 它既是转换器也是探针。
///
/// 目标路径从 `argv` 进来（`item 1 of argv`），**绝不**拼进脚本文本：路径里的单引号
/// 不该能终结一个字符串字面量。`set eof fp to 0` 先跑，免得上一次尝试留下的更长文件
/// 在 PNG 的 `IEND` 之后还拖着字节；错误分支先关句柄再抛，写失败也不会漏句柄。
///
/// 脚本按行拼装，每行一条语句——比一整段续行字符串好读，也好在测试里逐行断言。
fn applescript() -> String {
    [
        "on run argv",
        "\tset outPath to item 1 of argv",
        "\tset png_data to (the clipboard as «class PNGf»)",
        "\tset fp to open for access POSIX file outPath with write permission",
        "\ttry",
        "\tset eof fp to 0",
        "\twrite png_data to fp",
        "\ton error errMsg number errNum",
        "\tclose access fp",
        "\terror errMsg number errNum",
        "\tend try",
        "\tclose access fp",
        "end run",
    ]
    .join("\n")
}

/// 一次转换的结果。用枚举而不是 `Err("")` 这种空字符串哨兵：调用方必须显式处理
/// “粘贴板上就是没有图”这一种，而不是去猜一个错误消息为什么是空的。
enum Coerced {
    /// PNG 已经写进目标文件。
    Written,
    /// 粘贴板上没有图片（`-1700`）——复制文本或复制文件时的正常结果，不值得单独提示。
    NoPicture,
}

/// 让 AppKit 把粘贴板上的图转成 PNG 写进 `path`。
fn coerce_png(path: &Path) -> Result<Coerced, String> {
    let output = Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(applescript())
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("could not run osascript: {e}"))?;
    if output.status.success() {
        return Ok(Coerced::Written);
    }
    let reason = String::from_utf8_lossy(&output.stderr);
    let reason = reason.trim();
    // "Can't make … into the expected type"：粘贴板上没有像图的东西。
    if reason.contains(NO_PICTURE_ERROR) {
        return Ok(Coerced::NoPicture);
    }
    if reason.is_empty() {
        return Err("the clipboard image could not be converted to PNG".to_string());
    }
    Err(refusal_for(reason))
}

/// AppleScript 在“粘贴板上没有可转换的东西”时报的错误码。
const NO_PICTURE_ERROR: &str = "-1700";

/// 把 `osascript` 的失败翻成粘贴要报的理由。
///
/// `-1743` 是 `errAEEventNotPermitted`：TCC 拒绝了这次自动化请求。它是唯一一个用户
/// 能自己修的失败，所以直接点出面板和该打开什么。其余一律保留 AppleScript 自己的措
/// 辞——比本函数能编出来的任何话都具体。
pub(super) fn refusal_for(reason: &str) -> String {
    if reason.contains(TCC_DENIED_ERROR) {
        AUTOMATION_DENIED_REASON.to_string()
    } else {
        format!("the clipboard image could not be converted to PNG: {reason}")
    }
}

/// `errAEEventNotPermitted`：TCC 拒绝了自动化请求。
const TCC_DENIED_ERROR: &str = "-1743";

/// 把粘贴板上无论什么形状的图转成粘贴目录 `dir` 里的下一个编号；粘贴板上没有图时
/// `Ok(None)`。见本模块文档。
///
/// AppKit 只肯往真实路径写，所以它的 PNG 先落在目录**里面的隐藏暂存文件**上
/// （[`super::staging_file`]）——那个文件自己从不占编号。**粘贴最后留下的是去掉了元
/// 数据的那一份**，这是隐私要求而非偏好：`«class PNGf»` 会把粘贴板的元数据连同像素一
/// 起复制过来——TIFF 的 `ImageDescription`、`Artist`、`Software` 会进 PNG 的 `eXIf`
/// 块，AppKit 还会合成一段 `iTXt` XMP 把它们再写一遍；一张照片的相机型号与位置标签
/// 走的是同一条路，而那张图随后会被 `base64` 进对话的**每一次后续请求**
/// （`docs/architecture/context.md`）。
///
/// [`super::store_png_without_metadata`] 逐块做这份副本，只留真正画图的那几块——从不
/// 解码——并经过与其他粘贴相同的 `store_image`，所以同样受上限约束、做头部校验、按编
/// 号落盘。无论这次粘贴怎么结束，AppKit 写的那个文件都会被删掉。
pub(super) fn coerce_into(dir: &Path) -> Result<Option<PathBuf>, StreamError> {
    let staging = super::staging_file(dir, "png").map_err(StreamError::Failed)?;
    match coerce_png(staging.path()).map_err(StreamError::Failed)? {
        Coerced::NoPicture => return Ok(None),
        Coerced::Written => {}
    }
    super::store_png_without_metadata(dir, staging.path(), super::CLIPBOARD_IMAGE_MAX_BYTES)
        .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 目标路径走 `argv`，所以路径里的任何内容都改不了脚本形状；同时把转换依赖的两个
    /// 性质逐条钉住。
    #[test]
    fn the_applescript_takes_its_path_as_an_argument() {
        let script = applescript();
        assert!(script.contains("item 1 of argv"), "{script}");
        assert!(script.contains("«class PNGf»"), "{script}");
        assert!(
            !script.contains("POSIX file \""),
            "路径绝不能拼进脚本：{script}"
        );
        assert!(
            script.contains("set eof fp to 0"),
            "更短的图不能继承更长文件的尾巴：{script}"
        );
    }

    /// 一个 `-e` 参数、`try`/`end try` 平衡——脚本写歪会让每次粘贴都失败，所以形状要
    /// 钉住，而不是留给边界测试去碰。
    #[test]
    fn the_applescript_is_balanced() {
        let script = applescript();
        let exact = |wanted: &str| script.lines().filter(|line| line.trim() == wanted).count();
        assert_eq!(exact("end try"), 1, "{script}");
        assert_eq!(exact("try"), 1, "{script}");
        assert_eq!(script.matches("open for access").count(), 1, "{script}");
        assert_eq!(script.matches("close access").count(), 2, "{script}");
        assert!(
            script.lines().all(|line| !line.starts_with(' ')),
            "缩进一律用制表符，续行拼接过的脚本最怕混进空格：{script}"
        );
    }

    #[test]
    fn the_session_rule_allows_aqua_and_an_unaskable_host() {
        assert_eq!(judge_session(Some("Aqua")), Ok(()));
        assert_eq!(
            judge_session(None),
            Ok(()),
            "问不出来，不能拒绝一次本可成功的粘贴"
        );
        for other in ["Background", "LoginWindow", ""] {
            assert_eq!(
                judge_session(Some(other)),
                Err(NO_GUI_SESSION_REASON.to_string()),
                "{other:?} 没有粘贴板"
            );
        }
    }

    #[test]
    fn only_aqua_is_a_desktop_session() {
        assert!(is_desktop_session("Aqua"));
        assert!(is_desktop_session(" Aqua\n"), "launchctl 的回答带换行");
        for other in ["Background", "LoginWindow", "", "aqua", "StandardIO"] {
            assert!(!is_desktop_session(other), "{other:?} 不是桌面");
        }
    }

    #[test]
    fn both_refusals_name_the_way_around_them() {
        for reason in [NO_GUI_SESSION_REASON, AUTOMATION_DENIED_REASON] {
            assert!(reason.contains("read its path"), "{reason}");
        }
        assert!(
            AUTOMATION_DENIED_REASON.contains("Privacy & Security → Automation"),
            "权限拒绝要点名具体面板：{AUTOMATION_DENIED_REASON}"
        );
        assert!(
            NO_GUI_SESSION_REASON.contains("NSPasteboard") || NO_GUI_SESSION_REASON.contains("GUI")
        );
    }

    #[test]
    fn a_tcc_refusal_is_explained_and_anything_else_keeps_its_cause() {
        let denied = refusal_for("execution error: Not authorized to send Apple events (-1743)");
        assert_eq!(denied, AUTOMATION_DENIED_REASON);
        let other = refusal_for("something odd happened");
        assert!(other.contains("something odd happened"), "{other}");
    }
}
