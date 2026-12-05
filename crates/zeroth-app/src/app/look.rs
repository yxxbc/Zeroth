//! 外观（look）选择的分目录持久化。目前唯一的使用者是状态行的 spinner
//! 样式（`spinner.json`，见 `docs/ui/spinner.md`），但格式本身与具体目录无关。
//!
//! 文件名沿用 `config.json` 的分目录约定
//! （`docs/state/per-directory-state.md`），内容形如：
//!
//! ```json
//! {
//!   "spinner": "gravity",
//!   "projects": {
//!     "/home/user/work/api": { "spinner": "wave" }
//!   }
//! }
//! ```
//!
//! 顶层的值记录“最近一次在任何地方做出的选择”，同时也是分目录功能出现之前
//! 的旧文件格式，所以老文件仍可原样读取。某个目录第一次被打开时，会把当时的
//! 顶层选择**固化**成自己的条目（[`LookFile::adopt`]），此后别处再做选择也
//! 不会影响它；在某个目录里做选择则同时更新该目录条目和顶层值
//! （[`LookFile::record`]）。本模块只处理数据：边界层（`tui::config`）负责
//! 读文件、按进程 cwd 取键、再以读-改-写的方式写回。
//!
//! 不同外观目录的格式完全一致，因此这里写成一次性的泛型实现，用 [`Look`]
//! 描述具体目录；[`SpinnerFile`] 是它当前的实例。

use std::collections::BTreeMap;

use serde_json::{Map, Value};

/// 以“名字 ↔ 条目”映射为共同点的一类外观目录，其选择按工作目录持久化。
/// 由 `Spinner` 实现。
pub trait Look: Copy + Eq {
    /// 在文件里记录选择所用的键（`"spinner"`）：顶层和每个目录条目都使用
    /// 同一个键，因此目录条目与分目录之前的单值文件结构完全相同。
    const KEY: &'static str;

    /// 写入文件时使用的小写名字。
    fn name(self) -> &'static str;

    /// 按名字（不区分大小写）查目录条目。
    fn from_name(name: &str) -> Option<Self>;
}

/// 某个外观的配置文件：顶层是最近一次选择，下面按工作目录各存一份选择。
/// 目录键是边界层传入的绝对路径（`Session::cwd`，不是 git 根目录），所以
/// `repo/` 与 `repo/src` 是两个不同的条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookFile<T: Look> {
    /// 最近一次在任何地方做出的选择；新目录打开时从这里起步并固化。
    /// 还没选过（全新安装）时为 `None`，此时写出的文件只有目录条目。
    pub last: Option<T>,
    /// 各工作目录自己的选择。为空时整个键都不写入，于是文件退回旧的单值格式。
    pub projects: BTreeMap<String, T>,
}

/// `spinner.json` 文件（`docs/ui/spinner.md`）。
pub type SpinnerFile = LookFile<crate::app::Spinner>;

/// 目录条目所在的 JSON 键。
const PROJECTS_KEY: &str = "projects";

/// 手写而非 derive：这样不需要 `T: Default` —— 空文件意味着“没选过”，
/// 与目录自身的默认值无关。
impl<T: Look> Default for LookFile<T> {
    fn default() -> Self {
        Self {
            last: None,
            projects: BTreeMap::new(),
        }
    }
}

/// 把一个 JSON 值当作名字来查目录；非字符串或未知名字都只丢掉这一个值。
fn name_choice<T: Look>(value: &Value) -> Option<T> {
    T::from_name(value.as_str()?)
}

/// 读出 `projects` 下的全部目录条目；该键缺失或不是对象时返回空表。
fn read_projects<T: Look>(root: &Map<String, Value>) -> BTreeMap<String, T> {
    match root.get(PROJECTS_KEY) {
        Some(Value::Object(entries)) => entries
            .iter()
            .filter_map(|(dir, entry)| {
                Some((dir.clone(), entry.get(T::KEY).and_then(name_choice::<T>)?))
            })
            .collect(),
        _ => BTreeMap::new(),
    }
}

/// 把一个选择写成目录条目（与顶层单值文件同形）。
fn entry_value<T: Look>(look: T) -> Value {
    let mut obj = Map::new();
    obj.insert(T::KEY.to_owned(), Value::String(look.name().to_owned()));
    Value::Object(obj)
}

impl<T: Look> LookFile<T> {
    /// 该工作目录是否有自己的条目，有则返回它。
    #[must_use]
    pub fn project(&self, dir: &str) -> Option<T> {
        self.projects.get(dir).copied()
    }

    /// `dir` 中的会话最终采用的外观：目录条目优先，其次是最近一次选择，
    /// 都没有则由目录自己的默认值兜底。
    #[must_use]
    pub fn choice_for(&self, dir: &str) -> Option<T> {
        self.project(dir).or(self.last)
    }

    /// 在 `dir` 还没有条目时，把当前顶层选择固化为它的条目 —— 目录首次
    /// 打开时调用，使之后别处的选择不会改变它。返回是否真的写入了内容
    /// （边界层据此决定要不要落盘）；已有条目或尚无顶层选择时不动。
    pub fn adopt(&mut self, dir: &str) -> bool {
        match (self.projects.contains_key(dir), self.last) {
            (false, Some(last)) => {
                self.projects.insert(dir.to_owned(), last);
                true
            }
            _ => false,
        }
    }

    /// 记录在 `dir` 里做出的选择：它同时成为目录条目和新的顶层选择
    /// （下一个新目录将由此起步）。其它目录的条目保持不变 —— 调用方会先
    /// 重新读文件，因此两个目录里的会话不会互相覆盖。
    pub fn record(&mut self, dir: &str, look: T) {
        self.projects.insert(dir.to_owned(), look);
        self.last = Some(look);
    }

    /// 尽力而为地读回文件：损坏的偏好文件绝不能阻碍启动，所以只要顶层不是
    /// JSON 对象就视为什么都没选；未知名字（无论在顶层还是某个条目里）
    /// 也只丢掉那个值，不会连累文件其余部分。名字不区分大小写
    /// （[`Look::from_name`]）。
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let parsed = serde_json::from_str::<Value>(text);
        let Ok(Value::Object(root)) = parsed else {
            return Self::default();
        };
        Self {
            last: root.get(T::KEY).and_then(name_choice::<T>),
            projects: read_projects::<T>(&root),
        }
    }

    /// 序列化以便写回：两空格缩进的 JSON，选择键在前，`projects` 仅在非空时
    /// 出现，末尾补一个换行 —— 没有目录条目时就是旧的单值文件。
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut root = Map::new();
        if let Some(last) = self.last {
            root.insert(T::KEY.to_owned(), Value::String(last.name().to_owned()));
        }
        if !self.projects.is_empty() {
            let entries = self
                .projects
                .iter()
                .map(|(dir, &look)| (dir.clone(), entry_value(look)))
                .collect();
            root.insert(PROJECTS_KEY.to_owned(), Value::Object(entries));
        }
        let mut text =
            serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_else(|_| "{}".to_owned());
        text.push('\n');
        text
    }
}
