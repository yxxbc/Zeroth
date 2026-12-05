//! The `skill` tool family: `SKILL.md` discovery, parsing, ranking and loading.
//!
//! The model mentions a skill with `$` or calls the `Skill` tool; this crate
//! owns the filesystem walk ([`skills`]) and the tool adapter that renders the
//! body ([`skill`]). See `docs/tools/skills.md`.

pub mod skill;
pub mod skills;
