//! `/config` resource manager rows (gh #397 slice 3): grouping by owner and
//! scope, the `Tab` scope toggle, dimmed disabled-via-pattern rows, the
//! synthesized `+`/`-` toggle write, and the optimistic failure notice.

use std::sync::{Arc, Mutex};

use lca_tui::engine::keybindings::KeybindingsManager;

use super::{chat, strip};
use crate::Chat;
use crate::chat_config::{
    ConfigData, ConfigManager, ResourceKind, ResourceRow, ResourceRuleWrite, ResourceScope,
    ScopeResources,
};

#[allow(clippy::too_many_arguments)] // test fixture mirrors every ResourceRow field
fn row(
    owner: &str,
    version: Option<&str>,
    source: Option<&str>,
    kind: ResourceKind,
    name: &str,
    path: &str,
    enabled: bool,
    pattern: Option<&str>,
    packaged: bool,
) -> ResourceRow {
    ResourceRow {
        owner: owner.to_string(),
        version: version.map(str::to_string),
        source: source.map(str::to_string),
        kind,
        name: name.to_string(),
        path: path.to_string(),
        enabled,
        pattern: pattern.map(str::to_string),
        packaged,
    }
}

fn data(global: Vec<ResourceRow>, project: Vec<ResourceRow>) -> ConfigData {
    ConfigData {
        global: ScopeResources {
            rows: global,
            banner: None,
        },
        project: ScopeResources {
            rows: project,
            banner: None,
        },
    }
}

fn painted(chat: &mut Chat, width: u16, height: u16) -> String {
    strip(&chat.viewport(width, height, 0)).join("\n")
}

// Verifies: gh #397 slice 3 - `/config` lists resources grouped by owning
// package (name, package version, source) and scope, and `Tab` toggles the
// scope with the scope marker moving with it.
#[test]
fn the_config_manager_lists_resources_grouped_by_owner_and_scope() {
    let mut options = super::options();
    options.plain = true;
    let cell = Arc::new(Mutex::new(data(
        vec![
            row(
                "demo-pack",
                Some("1.2.3"),
                Some("local:demo"),
                ResourceKind::Skill,
                "alpha",
                "skills/alpha/SKILL.md",
                true,
                None,
                true,
            ),
            row(
                "User",
                None,
                None,
                ResourceKind::Prompt,
                "review",
                "prompts/review.md",
                true,
                None,
                false,
            ),
        ],
        vec![row(
            "Project",
            None,
            None,
            ResourceKind::Skill,
            "proj-skill",
            "skills/proj-skill/SKILL.md",
            true,
            None,
            false,
        )],
    )));
    let listed = cell.clone();
    options.hooks.list_config = Some(Arc::new(move || listed.lock().expect("data").clone()));
    let mut chat = Chat::new(options, Arc::new(KeybindingsManager::new()));

    chat.dispatch_command("/config");
    assert!(chat.config_manager_open(), "/config opens the manager");
    let frame = painted(&mut chat, 120, 30);
    assert!(
        frame.contains("scope: global"),
        "the scope marker names global:\n{frame}"
    );
    assert!(
        frame.contains("demo-pack 1.2.3") && frame.contains("local:demo"),
        "the packaged group carries its package, version and source:\n{frame}"
    );
    assert!(
        frame.contains("alpha"),
        "the packaged skill row is listed:\n{frame}"
    );
    assert!(
        frame.contains("User") && frame.contains("review"),
        "top-level rows group by owner:\n{frame}"
    );

    chat.handle_key("\t");
    let frame = painted(&mut chat, 120, 30);
    assert!(
        frame.contains("scope: project"),
        "Tab moves the scope marker:\n{frame}"
    );
    assert!(
        frame.contains("proj-skill"),
        "the project rows are listed:\n{frame}"
    );
    assert!(
        !frame.contains("review"),
        "the global top-level row is not in the project scope:\n{frame}"
    );
    assert!(
        chat.world
            .overlays
            .get::<ConfigManager>()
            .is_some_and(|manager| manager.scope == ResourceScope::Project),
        "the manager's scope follows Tab"
    );
}

// Verifies: gh #397 slice 3 - a row disabled by a pattern is painted dim and
// names the exact pattern that hid it, so a missing resource has a visible
// reason.
#[test]
fn a_disabled_via_pattern_row_is_dimmed_and_names_its_pattern() {
    let mut options = super::options();
    options.plain = false;
    options.theme = "dark".to_string();
    let mut chat = Chat::new(options, Arc::new(KeybindingsManager::new()));
    chat.world.overlays.set(ConfigManager::ready(data(
        vec![
            row(
                "demo-pack",
                Some("1.2.3"),
                Some("local:demo"),
                ResourceKind::Skill,
                "alpha",
                "skills/alpha/SKILL.md",
                false,
                Some("-skills/alpha/SKILL.md"),
                true,
            ),
            row(
                "demo-pack",
                Some("1.2.3"),
                Some("local:demo"),
                ResourceKind::Skill,
                "beta",
                "skills/beta/SKILL.md",
                true,
                None,
                true,
            ),
        ],
        Vec::new(),
    )));

    let frame = chat.viewport(120, 30, 0);
    let disabled = frame
        .iter()
        .find(|row| strip(std::slice::from_ref(*row)).join("").contains("alpha"))
        .expect("the disabled row painted");
    let plain = strip(std::slice::from_ref(disabled)).join("");
    assert!(
        plain.contains("off · -skills/alpha/SKILL.md"),
        "the row names the hiding pattern: {plain}"
    );
    let dim_open = chat.theme.role(crate::theme::Role::Dim)("X");
    let dim_prefix = dim_open.split('X').next().unwrap_or_default();
    assert!(
        disabled.contains(dim_prefix),
        "the row is painted in the dim role: {disabled:?}"
    );
    let enabled = frame
        .iter()
        .find(|row| strip(std::slice::from_ref(*row)).join("").contains("beta"))
        .expect("the enabled row painted");
    assert!(
        !enabled.contains(dim_prefix),
        "an enabled row is not dimmed: {enabled:?}"
    );
}

// Verifies: gh #397 slice 3 - toggling a packaged row flips it optimistically
// and queues the synthesized `-` rule; the project scope writes the project
// file rule, and a successful flush refreshes from the host.
#[test]
fn toggling_a_packaged_resource_synthesizes_its_scope_rule() {
    let mut options = super::options();
    options.plain = true;
    let writes: Arc<Mutex<Vec<ResourceRuleWrite>>> = Arc::new(Mutex::new(Vec::new()));
    let data = data(
        Vec::new(),
        vec![row(
            "demo-pack",
            Some("1.2.3"),
            Some("local:demo"),
            ResourceKind::Skill,
            "alpha",
            "skills/alpha/SKILL.md",
            true,
            None,
            true,
        )],
    );
    let listed = data.clone();
    options.hooks.list_config = Some(Arc::new(move || listed.clone()));
    let sink = writes.clone();
    options.hooks.persist_resource_rule = Some(Arc::new(move |write: &ResourceRuleWrite| {
        sink.lock().expect("writes").push(write.clone());
        Ok(())
    }));
    let mut chat = Chat::new(options, Arc::new(KeybindingsManager::new()));

    chat.dispatch_command("/config");
    chat.handle_key("\t"); // global -> project
    chat.handle_key("\r"); // toggle alpha off
    let frame = painted(&mut chat, 120, 30);
    assert!(
        frame.contains("off · -skills/alpha/SKILL.md"),
        "the row flipped optimistically before the write:\n{frame}"
    );
    assert!(chat.has_pending_config(), "the write is queued");
    assert!(
        writes.lock().expect("writes").is_empty(),
        "the disk has not been touched before the frame"
    );
    assert!(chat.flush_pending_settings(), "the shared flush lands it");
    assert_eq!(
        writes.lock().expect("writes").as_slice(),
        &[ResourceRuleWrite {
            scope: ResourceScope::Project,
            package: "demo-pack".to_string(),
            path: "skills/alpha/SKILL.md".to_string(),
            rule: "-skills/alpha/SKILL.md".to_string(),
        }],
        "the synthesized minus rule names the project scope and path"
    );
}

// Verifies: gh #397 slice 3 - a failed `/config` write is not hidden by the
// optimistic render: the row goes back to the file's truth and the reader is
// told in a toast and in the transcript.
#[test]
fn a_failed_config_write_is_surfaced_by_the_optimistic_render() {
    let mut options = super::options();
    options.plain = true;
    let writes = Arc::new(Mutex::new(Vec::new()));
    let data = data(
        vec![row(
            "demo-pack",
            Some("1.2.3"),
            Some("local:demo"),
            ResourceKind::Skill,
            "alpha",
            "skills/alpha/SKILL.md",
            true,
            None,
            true,
        )],
        Vec::new(),
    );
    let listed = data.clone();
    options.hooks.list_config = Some(Arc::new(move || listed.clone()));
    let sink = writes.clone();
    options.hooks.persist_resource_rule = Some(Arc::new(move |write: &ResourceRuleWrite| {
        sink.lock().expect("writes").push(write.clone());
        Err("disk is read-only".to_string())
    }));
    let mut chat = Chat::new(options, Arc::new(KeybindingsManager::new()));

    chat.dispatch_command("/config");
    chat.handle_key("\r");
    let optimistic = painted(&mut chat, 120, 30);
    assert!(
        optimistic.contains("off · -skills/alpha/SKILL.md"),
        "the choice is on the frame it was made on:\n{optimistic}"
    );
    assert!(chat.has_pending_config(), "the write is still queued");
    assert!(
        writes.lock().expect("writes").is_empty(),
        "nothing written yet"
    );

    assert!(
        chat.flush_pending_settings(),
        "the failure moved the frame back"
    );
    assert_eq!(
        writes.lock().expect("writes").len(),
        1,
        "the writer was asked once"
    );
    let restored = painted(&mut chat, 120, 30);
    assert!(
        restored.contains("skill alpha [on]") && !restored.contains("off · -skills/alpha/SKILL.md"),
        "the row shows the file's truth again:\n{restored}"
    );
    let notice = chat.last_notice().unwrap_or_default();
    assert!(
        notice.contains("could not save -skills/alpha/SKILL.md")
            && notice.contains("demo-pack")
            && notice.contains("disk is read-only")
            && notice.contains("nothing changed"),
        "the notice names the rule, owner, reason and outcome: {notice}"
    );
    assert!(
        chat.toasts
            .iter()
            .any(|toast| toast.text.contains("could not save -skills/alpha/SKILL.md")),
        "a toast carries the same sentence for the reader looking at the box: {:?}",
        chat.toasts
            .iter()
            .map(|toast| &toast.text)
            .collect::<Vec<_>>()
    );
}

// Keep the unused fixture helper warning honest when a row edit removes a caller.
#[allow(dead_code)]
fn _fixture_reference() -> Chat {
    chat()
}
