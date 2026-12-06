---
name: general-purpose
description: General-purpose agent for researching complex questions, searching for code, and running multi-step tasks. Use it when a job is open-ended and you want the conclusion rather than every intermediate step.
# `model:` picks what this type runs on: any model id the session's provider
#   serves (`kimi-k3`, `claude-sonnet-5`, …), or `inherit` to reuse the session's
#   own model. `inherit` is spelled out here rather than left implicit.
model: inherit
# `tools:` is a comma-separated allowlist of the calls this type may make. With
#   no such key (as here) the type gets every tool the session has.
#
#     tools: Bash, Read, Edit, Skill, mcp__deepwiki__*
#
#   Built-in names are capitalized (`Bash` covers the `bash` tool — matching
#   folds case). MCP tools keep their wire spelling, and a trailing `*` globs:
#   `mcp__deepwiki__*` takes that one server, `mcp__*` takes every server.
#   Dropping `Write` and `Edit` is how a type becomes read-only; the allowlist is
#   checked when a call runs, not merely when tools are offered. `Agent` is never
#   available regardless of what is listed: subagents do not nest.
#
# Everything under the closing `---` is this type's system prompt, and it
# replaces the Zeroth persona for agents of this type (the environment and
# scratchpad blocks still ride along). Nothing follows the marker below, so this
# type keeps the session's own persona.
---
