//! Delegate argument parsing and the chain handoff rule (gh #409 §4.2).
//!
//! Split from `delegate.rs` for the workspace file ceiling (gate 11): the
//! modes (`task` / `tasks` / `chain`), their caps, and the rule that carries a
//! completed chain step's summary into the next step's prompt.

use serde_json::Value;

use super::roles::DelegateRole;

/// How many children one parallel call may start at once (gh #409 §4.2).
///
/// Each worker is a full `lca` process with its own WASM runtimes and
/// editor turn loop; four keeps an 8 GB box responsive with the parent
/// alongside them while still letting a scout/reviewer pair or a small fan-out
/// run together. More tasks are refused before any child starts; split them
/// into batches.
const MAX_PARALLEL_WORKERS: usize = 4;
/// How many sequential steps one chain call may have (gh #409 §4.2). Each step
/// is bounded in parent context by [`SUMMARY_MAX_BYTES`], so the chain's cost
/// depends on the model work, not on spawned memory; eight matches the fleet
/// batch size and keeps one call's result readable.
const MAX_CHAIN_STEPS: usize = 8;

/// One parsed task/step: the display name, the task text, and its role
/// preset (gh #409 §4.2).
#[derive(Debug, Clone)]
pub(super) struct DelegateTask {
    pub(super) name: String,
    pub(super) task: String,
    pub(super) role: DelegateRole,
}

/// Which navigation mode the model asked for.
pub(super) enum DelegateMode {
    Single(DelegateTask),
    Parallel(Vec<DelegateTask>),
    Chain(Vec<DelegateTask>),
}

/// Parse the top-level `role` (gh #409 §4.2): absent/null is the
/// compatibility default `worker`; an unknown or non-string value refuses
/// the whole call before any child starts.
fn parse_role(value: Option<&Value>, label: &str) -> Result<DelegateRole, String> {
    let value = value.filter(|value| !value.is_null());
    let Some(value) = value else {
        return DelegateRole::parse(None);
    };
    let Some(name) = value.as_str() else {
        return Err(format!(
            "delegate `{label}` must be one of scout, planner, reviewer, worker; nothing ran"
        ));
    };
    DelegateRole::parse(Some(name))
}

pub(super) fn parse_delegate_mode(args: &Value) -> Result<DelegateMode, String> {
    let has_task = args.get("task").is_some();
    let has_tasks = args.get("tasks").is_some();
    let has_chain = args.get("chain").is_some();
    let count = usize::from(has_task) + usize::from(has_tasks) + usize::from(has_chain);
    if count != 1 {
        return Err(
            "delegate needs exactly one of `task` (single worker), `tasks` (parallel) or `chain` (sequential); nothing ran"
                .to_string(),
        );
    }
    let role = parse_role(args.get("role"), "role")?;
    if has_task {
        let task = task_string(args.get("task"), "task")?;
        let name = name_string(args.get("name")).unwrap_or_else(|| role.name().to_string());
        return Ok(DelegateMode::Single(DelegateTask { name, task, role }));
    }
    if has_tasks {
        let list = task_list(args.get("tasks"), "tasks", role)?;
        if list.len() > MAX_PARALLEL_WORKERS {
            return Err(format!(
                "delegate accepts at most {MAX_PARALLEL_WORKERS} parallel tasks per call (got {}); each task starts a full child lca process, so split the batch; nothing ran",
                list.len()
            ));
        }
        let tasks = list
            .into_iter()
            .enumerate()
            .map(|(index, item)| DelegateTask {
                name: item
                    .name
                    .unwrap_or_else(|| format!("{} {}", item.role.name(), index + 1)),
                task: item.task,
                role: item.role,
            })
            .collect();
        return Ok(DelegateMode::Parallel(tasks));
    }
    let list = task_list(args.get("chain"), "chain", role)?;
    if list.len() > MAX_CHAIN_STEPS {
        return Err(format!(
            "delegate accepts at most {MAX_CHAIN_STEPS} chain steps per call (got {}); split the chain; nothing ran",
            list.len()
        ));
    }
    let steps = list
        .into_iter()
        .enumerate()
        .map(|(index, item)| DelegateTask {
            name: item.name.unwrap_or_else(|| format!("step {}", index + 1)),
            task: item.task,
            role: item.role,
        })
        .collect();
    Ok(DelegateMode::Chain(steps))
}

struct ParsedItem {
    name: Option<String>,
    task: String,
    role: DelegateRole,
}

fn task_list(
    value: Option<&Value>,
    field: &str,
    default_role: DelegateRole,
) -> Result<Vec<ParsedItem>, String> {
    let Some(array) = value.and_then(Value::as_array) else {
        return Err(format!(
            "delegate `{field}` must be an array of task strings or {{ \"task\": string, \"name\": string, \"role\": string }} objects; nothing ran"
        ));
    };
    if array.is_empty() {
        return Err(format!("delegate `{field}` is empty; nothing ran"));
    }
    array
        .iter()
        .enumerate()
        .map(|(index, item)| {
            if let Some(text) = item.as_str() {
                let task = text.trim();
                if task.is_empty() {
                    return Err(format!(
                        "delegate `{field}[{index}]` must be a non-empty task string; nothing ran"
                    ));
                }
                return Ok(ParsedItem {
                    name: None,
                    task: task.to_string(),
                    role: default_role,
                });
            }
            let Some(object) = item.as_object() else {
                return Err(format!(
                    "delegate `{field}[{index}]` must be a task string or an object; nothing ran"
                ));
            };
            let task = task_string(object.get("task"), &format!("{field}[{index}].task"))?;
            let name = name_string(object.get("name"));
            let role = {
                let item_role = object.get("role").filter(|value| !value.is_null());
                if item_role.is_some() {
                    parse_role(item_role, &format!("{field}[{index}].role"))?
                } else {
                    default_role
                }
            };
            Ok(ParsedItem { name, task, role })
        })
        .collect()
}

fn task_string(value: Option<&Value>, label: &str) -> Result<String, String> {
    let Some(text) = value.and_then(Value::as_str).map(str::trim) else {
        return Err(format!("delegate needs a `{label}` string; nothing ran"));
    };
    if text.is_empty() {
        return Err(format!(
            "delegate needs a non-empty `{label}` string; nothing ran"
        ));
    }
    Ok(text.to_string())
}

fn name_string(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| name.chars().take(40).collect())
}

/// Run a parallel fleet: start all rows up front, spawn one child per task at
/// once (bounded by [`MAX_PARALLEL_WORKERS`]), and join every worker so one
/// failure does not cancel its siblings. The parent gets each compact summary
/// plus the rollup.
#[allow(clippy::too_many_arguments)]
/// Pass the previous summary to the next chain step: `{previous}` is replaced
/// when the task carries the placeholder, otherwise the summary is appended as
/// a labelled block. The first step passes `None` and gets no block.
pub(super) fn chain_prompt(task: &str, previous_summary: Option<&str>) -> String {
    let Some(previous) = previous_summary else {
        return task.replace("{previous}", "");
    };
    let previous = previous.trim();
    if task.contains("{previous}") {
        return task.replace("{previous}", previous);
    }
    let block = if previous.is_empty() {
        "(the previous step produced no summary)"
    } else {
        previous
    };
    format!("{task}\n\nPrevious step summary:\n{block}")
}
