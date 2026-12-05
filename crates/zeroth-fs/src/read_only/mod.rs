//! 判断 `bash` 命令是否只**读**——两个问题、两个答案，刻意分开
//! （`docs/ui/tool-groups.md`）：
//!
//! - [`classify::read_kind`]：这条命令**读的是什么**——搜索、读文件，还是列目录。
//!   只服务折叠单元格的计数（“搜索了 1 个模式，读了 2 个文件”），宽松：认出程序名
//!   就够了。
//! - [`verdict::is_read_only`]：这条命令能否**证明**只读，于是 auto 模式可以不经
//!   分类器直接跑（`docs/state/permissions.md`）。严格：词法器看不穿的每种 shell
//!   结构都拒绝，每个程序都必须在白名单里。
//!
//! 两者是不同安全等级的判断，所以分在两个模块里：改展示文案时，没有任何机会
//! 碰到权限判定。
//!
//! 底下三层各管一件事：
//!
//! - [`lex`]：命令行拆成简单命令与词，并记下“光看词看不穿”的结构。
//! - [`allowlist`]：各程序的标志白名单，纯数据。
//! - [`shared`]：两个上层模块共用的谓词。
//!
//! 全部是对命令文本的纯函数。

mod allowlist;
mod classify;
mod lex;
mod shared;
mod verdict;

pub use classify::{ReadKind, read_kind, search_words};
pub use verdict::is_read_only;
