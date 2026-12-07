//! `/resume` 会话选择器：工具栏过滤/排序状态、实时搜索、按项目分组列表与加载恢复。

use std::collections::BTreeMap;

use super::super::views::TOOL_VIEW_PAGE;
use super::super::*;

/// `/resume` 选择器的排序键：`Updated`（默认，按文件最后修改时间）与 `Created`（按会话开始时间）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResumeSort {
    /// 最近修改优先（默认）。
    #[default]
    Updated,
    /// 最近创建优先。
    Created,
}

/// `/resume` 选择器的范围过滤：`Cwd`（当前项目，含目录移动后的同项目会话）与 `All`（全部项目，按项目分组）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResumeFilter {
    /// 仅当前项目（包括通过项目指纹匹配到的已移动目录会话）。
    #[default]
    Cwd,
    /// 全部项目（按项目分组展示）。
    All,
}

/// Tab 切换焦点的工具栏控件。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResumeControl {
    /// 范围过滤控件（`[Project] All`）。
    #[default]
    Filter,
    /// 排序控件（`[Updated] Created`）。
    Sort,
}

/// 左侧列表渲染用的一行：项目分组标题或具体会话条目。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeListRow<'a> {
    /// 项目分组头（用于 `All` 模式按项目分类展示，或在 `Cwd` 模式下展示当前项目头）。
    GroupHeader {
        project_name: String,
        is_current: bool,
        count: usize,
    },
    /// 一条可恢复的会话记录，`match_index` 对应 [`ResumePicker::matches`] 的下标。
    Session {
        match_index: usize,
        session: &'a SessionSummary,
    },
}

/// `/resume` 全屏会话选择器状态（[`View::ResumePicker`]）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResumePicker {
    /// 打开选择器时扫描到的全部可用会话摘要。
    pub sessions: Vec<SessionSummary>,
    /// 当前高亮会话在 [`matches`](ResumePicker::matches) 中的下标。
    pub selected: usize,
    /// 实时搜索关键词（匹配标题、项目名或路径）。
    pub query: String,
    /// 当前工作目录字符串（`Path::display` 格式）。
    pub cwd: String,
    /// 当前工作目录解析出的稳定项目指纹。
    pub project_id: String,
    /// 当前工作目录解析出的项目展示名。
    pub project_name: String,
    /// 当前过滤范围（默认当前项目）。
    pub filter: ResumeFilter,
    /// 当前排序键（默认 `Updated`）。
    pub sort: ResumeSort,
    /// 当前 Tab 焦点的工具栏控件。
    pub focus: ResumeControl,
    /// 打开选择器时正被另一个活进程写着的 rollout → 该进程 pid。
    ///
    /// 一个 rollout 只能有一个写者（`docs/state/resume.md`），所以这些行在
    /// 列表里标 `[in use]`：选中并回车不会写坏别人的会话，而会被租约拒绝。
    /// 这是打开那一刻的快照；`Enter` 时仍以边界层的 `SessionLease::claim` 为准。
    pub held: BTreeMap<std::path::PathBuf, u32>,
}

impl ResumePicker {
    /// 当前过滤与搜索条件下命中的全部会话，顺序与界面列表中的会话出现顺序完全一致。
    #[must_use]
    pub fn matches(&self) -> Vec<&SessionSummary> {
        let query = self.query.to_lowercase();
        let mut rows: Vec<&SessionSummary> = self
            .sessions
            .iter()
            .filter(|session| {
                self.filter == ResumeFilter::All
                    || session.matches_project(&self.project_id, &self.project_name, &self.cwd)
            })
            .filter(|session| {
                query.is_empty()
                    || session.preview.to_lowercase().contains(&query)
                    || session.project_name.to_lowercase().contains(&query)
                    || session.cwd.to_lowercase().contains(&query)
            })
            .collect();

        let sort_key = |s: &&SessionSummary| match self.sort {
            ResumeSort::Updated => s.updated_secs,
            ResumeSort::Created => s.created_secs,
        };

        if self.filter == ResumeFilter::Cwd {
            rows.sort_by_key(sort_key);
            return rows;
        }

        // `All` 模式下按项目分组：当前项目置顶，其余项目按组内最新会话时间排序。
        let groups = self.build_project_groups(rows);
        groups.into_iter().flat_map(|g| g.sessions).collect()
    }

    /// 构建包含项目分组头的渲染行列表；其中的 `Session` 顺序与 [`matches`](Self::matches) 严格一致。
    #[must_use]
    pub fn grouped_rows(&self) -> Vec<ResumeListRow<'_>> {
        let query = self.query.to_lowercase();
        let rows: Vec<&SessionSummary> = self
            .sessions
            .iter()
            .filter(|session| {
                self.filter == ResumeFilter::All
                    || session.matches_project(&self.project_id, &self.project_name, &self.cwd)
            })
            .filter(|session| {
                query.is_empty()
                    || session.preview.to_lowercase().contains(&query)
                    || session.project_name.to_lowercase().contains(&query)
                    || session.cwd.to_lowercase().contains(&query)
            })
            .collect();

        if rows.is_empty() {
            return Vec::new();
        }

        if self.filter == ResumeFilter::Cwd {
            let mut sorted = rows;
            match self.sort {
                ResumeSort::Updated => sorted.sort_by_key(|s| s.updated_secs),
                ResumeSort::Created => sorted.sort_by_key(|s| s.created_secs),
            }
            return sorted
                .into_iter()
                .enumerate()
                .map(|(match_index, session)| ResumeListRow::Session {
                    match_index,
                    session,
                })
                .collect();
        }

        let groups = self.build_project_groups(rows);
        let mut out = Vec::new();
        let mut match_index = 0usize;
        for group in groups {
            out.push(ResumeListRow::GroupHeader {
                project_name: group.project_name,
                is_current: group.is_current,
                count: group.sessions.len(),
            });
            for session in group.sessions {
                out.push(ResumeListRow::Session {
                    match_index,
                    session,
                });
                match_index += 1;
            }
        }
        out
    }

    fn build_project_groups<'a>(&self, rows: Vec<&'a SessionSummary>) -> Vec<ProjectGroup<'a>> {
        let mut map: BTreeMap<String, ProjectGroup<'a>> = BTreeMap::new();
        for session in rows {
            let is_current =
                session.matches_project(&self.project_id, &self.project_name, &self.cwd);
            let group_key = if is_current {
                "0:current".to_string()
            } else if !session.project_id.is_empty() {
                format!("1:{}", session.project_id)
            } else {
                format!("2:{}", session.cwd)
            };
            let display_name = if !session.project_name.is_empty() {
                session.project_name.clone()
            } else {
                zeroth_model::session::project_name_from_cwd(&session.cwd)
            };
            let entry = map.entry(group_key).or_insert_with(|| ProjectGroup {
                project_name: display_name,
                is_current,
                best_age: u64::MAX,
                sessions: Vec::new(),
            });
            let age = match self.sort {
                ResumeSort::Updated => session.updated_secs,
                ResumeSort::Created => session.created_secs,
            };
            if age < entry.best_age {
                entry.best_age = age;
            }
            entry.sessions.push(session);
        }

        let mut groups: Vec<ProjectGroup<'a>> = map.into_values().collect();
        for group in &mut groups {
            match self.sort {
                ResumeSort::Updated => group.sessions.sort_by_key(|s| s.updated_secs),
                ResumeSort::Created => group.sessions.sort_by_key(|s| s.created_secs),
            }
        }
        groups.sort_by_key(|g| (!g.is_current, g.best_age));
        groups
    }
}

struct ProjectGroup<'a> {
    project_name: String,
    is_current: bool,
    best_age: u64,
    sessions: Vec<&'a SessionSummary>,
}

/// PageUp / PageDown 在 `/resume` 选择器中每次跳转的行数。
pub(super) const RESUME_PAGE: usize = TOOL_VIEW_PAGE;
