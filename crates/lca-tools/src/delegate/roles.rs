//! The four built-in delegate roles (gh #409 §4.2): the named contract a
//! parent gets when it delegates to `scout`, `planner`, `reviewer` or
//! `worker`.
//!
//! Built in on purpose. A role is a contract the parent can rely on — its
//! prompt and its tool restriction travel together here, and no per-call
//! caller or project file edits the instructions. Pi's subagent example
//! discovers `~/.pi/agent/agents/*.md` frontmatter (`name`, `description`,
//! `tools`, `model`, body prompt); LCA keeps the same four role names and
//! the same split (instruction + tool scope + optional model) but does not
//! accept project-controlled prompt files for them: a project file must not
//! be able to widen what a read-only role may run. The model override is
//! named as not this slice: model ids are provider-profile specific in LCA,
//! so the child keeps the parent session's model.
//!
//! The read-only roles are **enforced in the child**, not asked for in the
//! prompt. Their `--tools` allowlist goes through the child's own gh #622
//! tool-selection predicate (`select_tools` -> `set_active_tools` /
//! `set_builtin_active`), so mutating tools are never declared and a
//! hallucinated call is refused by the child before it can run. `reviewer`
//! additionally gets `shell`, narrowed to single read-only git inspection
//! commands by `LCA_READ_ONLY_SHELL=1` (checked in `lca-tools`'s shell tool
//! with `lca_permissions::shell::read_only_git`).

use crate::READ_ONLY_SHELL_ENV;

/// One delegate role preset (gh #409 §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DelegateRole {
    /// Read-only exploration: read/list/glob/grep/skill, no shell or writes.
    Scout,
    /// Read-only plus the plan surface (the `Plan:` numbered-step grammar).
    Planner,
    /// Read-only plus read-only git inspection through `shell` (`git diff`,
    /// `git log`, `git show`, `git status`, ...).
    Reviewer,
    /// The default full tool set.
    Worker,
}

impl DelegateRole {
    /// Every role name, in the order the docs list them.
    pub(crate) const NAMES: [&'static str; 4] = ["scout", "planner", "reviewer", "worker"];

    /// Parse a role name; `None` is the compatibility default (`worker`).
    /// An unknown name is refused with the list, before any child starts.
    pub(crate) fn parse(name: Option<&str>) -> Result<DelegateRole, String> {
        let Some(name) = name else {
            return Ok(DelegateRole::Worker);
        };
        match name.trim() {
            "scout" => Ok(DelegateRole::Scout),
            "planner" => Ok(DelegateRole::Planner),
            "reviewer" => Ok(DelegateRole::Reviewer),
            "worker" => Ok(DelegateRole::Worker),
            other => Err(format!(
                "delegate role `{other}` is not one of {}; nothing ran",
                Self::NAMES.join(", ")
            )),
        }
    }

    /// The role's wire/display name.
    pub(crate) fn name(self) -> &'static str {
        match self {
            DelegateRole::Scout => "scout",
            DelegateRole::Planner => "planner",
            DelegateRole::Reviewer => "reviewer",
            DelegateRole::Worker => "worker",
        }
    }

    /// The short role instruction prepended to the child's task.
    pub(crate) fn instruction(self) -> &'static str {
        match self {
            DelegateRole::Scout => {
                "You are a scout: explore the workspace read-only and return the facts the parent needs, with file paths and line evidence. Do not modify files or run commands."
            }
            DelegateRole::Planner => {
                "You are a planner: explore the workspace read-only, then answer with a concrete plan using a `Plan:` line followed by numbered steps (`1. ...`, `2. ...`). Do not modify files or run commands."
            }
            DelegateRole::Reviewer => {
                "You are a reviewer: inspect the changes and report findings with file and line evidence. Do not modify files; your shell accepts only one read-only git inspection command at a time (such as `git diff`, `git log`, `git show` or `git status`)."
            }
            DelegateRole::Worker => {
                "You are a worker with the full tool set: complete the task autonomously and report the result."
            }
        }
    }

    /// The child CLI flags that enforce this role's tool scope through the
    /// child's own gh #622 tool-selection predicate. `worker` passes none, so
    /// its default full tool set is unchanged.
    pub(crate) fn child_args(self) -> &'static [&'static str] {
        match self {
            DelegateRole::Scout | DelegateRole::Planner => {
                &["--tools", "read,list,glob,grep,skill"]
            }
            DelegateRole::Reviewer => &["--tools", "read,list,glob,grep,skill,shell"],
            DelegateRole::Worker => &[],
        }
    }

    /// Extra child environment for enforcement that the tool allowlist alone
    /// cannot express: `reviewer`'s shell must stay read-only.
    pub(crate) fn child_env(self) -> Option<(&'static str, &'static str)> {
        match self {
            DelegateRole::Reviewer => Some((READ_ONLY_SHELL_ENV, "1")),
            _ => None,
        }
    }

    /// The full prompt handed to the child: the role contract first, then the
    /// task (or chain step prompt). The prompt lives here, not in the caller.
    pub(crate) fn prompt(self, task: &str) -> String {
        format!("{}\n\nTask:\n{task}", self.instruction())
    }
}
