//! A **second project** in the harness's one data home (gh #395 slice 4).
//!
//! The store keys a project by its canonical path, so a sibling folder is a second
//! project; `/resume`'s all-projects scope needs two of them, written by the
//! product rather than replicated. These two methods live beside the harness
//! instead of inside it because `common/mod.rs` hit gate 11's ceiling on the day
//! they landed - the split the harness already carries for `hosts`, `pointer`,
//! `sockets`, `readiness` and `load`, and an inherent `impl` may be partitioned
//! across files without changing a caller's path.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use super::{Command, Mock, Output, Sandbox, Stdio};

impl Sandbox {
    /// [`Sandbox::run`] with the working directory chosen, for a test that needs
    /// **two real projects in one data home** - the store keys a project by its
    /// canonical path, so a second folder is a second project. `/resume`'s
    /// all-projects scope is the caller (gh #395 slice 4).
    ///
    /// The consent written for the loopback mock names one project; the second
    /// project's run needs the same entry under its own path, so callers add it
    /// with [`Sandbox::approve_loopback_net_for`].
    pub fn run_in(&self, dir: &std::path::Path, mock: Option<&Mock>, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_lca"));
        command
            .args(args)
            .current_dir(dir)
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("XDG_DATA_HOME", &self.data)
            .env("APPDATA", &self.data)
            .env("LOCALAPPDATA", &self.data)
            .env("XDG_CONFIG_HOME", self.home.join(".config"))
            .env("LCA_UPDATE_CHECK", "false")
            .env_remove("OPENAI_BASE_URL")
            .env_remove("OPENAI_API_KEY")
            .env_remove("OPENAI_MODEL")
            .env_remove("LCA_MODEL")
            .env_remove("LCA_PROVIDER")
            .env_remove("LCA_TOOL_MAX_ITERATIONS")
            .stdin(Stdio::null());
        if let Some(mock) = mock {
            command
                .env("OPENAI_BASE_URL", mock.url())
                .env("OPENAI_API_KEY", "test-key")
                .env("OPENAI_MODEL", "test-model");
        }
        command.output().expect("spawn lca")
    }

    /// Add the loopback mock's consent for a second project directory (gh #395
    /// slice 4): the same entry [`Sandbox::approve_loopback_net`] writes for the
    /// sandbox's own project, under another canonical path.
    pub fn approve_loopback_net_for(&self, dir: &std::path::Path) {
        let grants_path = self.state_dir().join("grants.json");
        let mut grants: serde_json::Value = std::fs::read(&grants_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_else(|| serde_json::json!({"version": 1, "projects": {}}));
        let project = std::fs::canonicalize(dir).expect("canonical project");
        if let Some(projects) = grants.get_mut("projects").and_then(|v| v.as_object_mut()) {
            projects.insert(
                project.to_string_lossy().into_owned(),
                serde_json::json!({"trusted": true, "net_patterns": ["127.0.0.1"]}),
            );
        }
        std::fs::create_dir_all(self.state_dir()).expect("mkdir lca");
        std::fs::write(
            &grants_path,
            serde_json::to_vec_pretty(&grants).expect("grants serialize"),
        )
        .expect("write grants");
    }
}
