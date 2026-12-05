//! Zeroth 的文件系统层：工作目录、项目文档、路径原语与只读调用判定。

pub mod frontmatter;
pub mod fsutil;
pub mod git_diff;
pub mod paths;
pub mod project_doc;
pub mod read_only;
pub mod scratchpad;
pub mod workdir;
