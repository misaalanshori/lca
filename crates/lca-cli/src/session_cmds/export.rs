//! `lca export`: one session to JSON, and optionally to HTML beside it
//! (FR-SESS-*'s export paragraph).
//!
//! Split out of `session_cmds/mod.rs` at gate 11's 1,200-line ceiling (gh #543).
//! The seam is the **artifact**: `gc` (in `session_maint.rs`) reclaims a session's
//! bytes and this writes them out; what stays in `mod.rs` is the verb vocabulary
//! and the routing every subcommand shares. `--output` relocates both files, and
//! the HTML lands next to whichever JSON path this run actually reports.

use std::path::Path;

use lca_session::ExportOptions;
use lca_session::export_html::HtmlView;

use super::{exit, open_store};

/// What the page carries when the export runs from the command line (gh #404
/// slice 1).
///
/// There is no interface here, so no card is open and the colours come from the
/// **user's** configuration: `ui.theme` resolved the way the interface resolves
/// it, at truecolor (the page is not a terminal, so a 256-colour rung would
/// export indices a browser cannot paint). The project file is deliberately not
/// read: it is trust-gated (FR-PERM-9), and a file path read for a colour is not
/// worth widening that gate. With no configured theme this is `auto`, which is
/// exactly the interface's own default.
fn html_view(cwd: &Path, flags: &crate::CliFlags) -> HtmlView {
    let user_file = crate::paths::config_file();
    let setting = lca_config::Config::load(&lca_config::LoadInput {
        user_file: user_file.exists().then_some(user_file),
        env: lca_config::collect_env(),
        headless: true,
        ..Default::default()
    })
    .ok()
    .and_then(|config| config.ui_theme().map(str::to_string))
    .unwrap_or_else(|| "auto".to_string());
    // The run's own flag layer (gh #404 slice 1): `--theme <dir>` and
    // `--no-themes` say where a custom theme resolves, so the page honours them
    // exactly as the interface does. A trusted project's `.lca/themes` joins
    // only when the grant store trusts this folder (FR-PERM-9).
    let trusted = lca_permissions::GrantStore::open(&crate::data_dir().join("grants.json"))
        .map(|store| store.is_trusted(cwd))
        .unwrap_or(false);
    let dirs = crate::invoke::theme_extra_dirs(flags, cwd, &crate::data_dir(), trusted);
    let (theme, _) = lca_ui::theme::load_all_at(
        &setting,
        lca_ui::theme::detect_scheme(),
        &dirs,
        lca_ui::theme::ColorSupport::Truecolor,
    );
    HtmlView {
        theme_vars: lca_ui::theme::css_vars(&theme),
        expanded: std::collections::BTreeSet::new(),
        cards: std::collections::BTreeMap::new(),
    }
}

pub(crate) fn export_command(
    cwd: &Path,
    id: &str,
    audit: bool,
    html: bool,
    output: Option<&Path>,
    flags: &crate::CliFlags,
) -> i32 {
    let Ok((store, _)) = open_store() else {
        return exit::INTERNAL;
    };
    match store.session(cwd, id) {
        Ok(session) => {
            let json = match store.export(&session, ExportOptions { audit }) {
                Ok(path) => path,
                Err(err) => {
                    eprintln!("error: {err}");
                    return exit::SESSION;
                }
            };
            // `--output` relocates the JSON; the HTML lands next to
            // whichever JSON path this run reports.
            let json = match output {
                Some(dest) => match std::fs::copy(&json, dest) {
                    Ok(_) => dest.to_path_buf(),
                    Err(err) => {
                        eprintln!("error: {err}");
                        return exit::SESSION;
                    }
                },
                None => json,
            };
            println!("{}", json.display());
            if html {
                match store.export_html(&session, ExportOptions { audit }, &html_view(cwd, flags)) {
                    Ok(path) => {
                        let shown = match output {
                            Some(dest) => {
                                let sibling = dest.with_extension("html");
                                if std::fs::copy(&path, &sibling).is_ok() {
                                    sibling
                                } else {
                                    path
                                }
                            }
                            None => path,
                        };
                        println!("{}", shown.display());
                    }
                    Err(err) => {
                        eprintln!("error: {err}");
                        return exit::SESSION;
                    }
                }
            }
            exit::OK
        }
        Err(err) => {
            eprintln!("error: {err}");
            exit::SESSION
        }
    }
}
