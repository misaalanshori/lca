//! The run-scoped policy builder shared by the TUI, headless and ACP parent
//! paths (gh #663): one place derives the child `DelegatePolicy` from the
//! merged config and the parsed flags, so a delegated worker inherits the same
//! trust, approval, network and resource policy as the process that spawned it.

use lca_config::Config;
use lca_tools::DelegatePolicy;

/// Build the effective parent policy for a delegated worker (gh #663).
///
/// `yolo` is the CLI flag; a merged config file or env that set
/// `permissions.mode = "yolo"` is folded in here, so the child gets the
/// effective mode rather than only the explicit flag. `allow_host` is the
/// separate repeated CLI argument (not a `CliFlags` field).
pub(crate) fn delegate_policy(
    flags: &crate::CliFlags,
    yolo: bool,
    config: &Config,
    allow_host: &[String],
) -> DelegatePolicy {
    DelegatePolicy {
        yolo: yolo || config.permissions_mode() == Some("yolo"),
        approve: flags.approve,
        no_approve: flags.no_approve,
        offline: flags.offline,
        no_mcp: flags.no_mcp,
        no_extensions: flags.no_extensions,
        extensions: flags.extension.clone(),
        skills: flags.skill.clone(),
        no_skills: flags.no_skills,
        themes: flags.theme.clone(),
        no_themes: flags.no_themes,
        no_context_files: flags.no_context_files,
        allow_host: allow_host.to_vec(),
        no_session: flags.no_session,
        system_prompt: flags.system_prompt.clone(),
        append_system_prompt: flags.append_system_prompt.clone(),
        models: flags.models.clone(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

    use super::delegate_policy;
    use lca_config::Config;

    // Verifies: gh #663 - one builder folds the CLI flags and merged config
    // into the policy a child inherits, including config-level yolo.
    #[test]
    fn the_shared_builder_carries_every_run_scoped_flag_and_effective_yolo() {
        let flags = crate::CliFlags {
            approve: true,
            offline: true,
            no_mcp: true,
            no_extensions: true,
            extension: vec!["ext.wasm".into()],
            skill: vec!["skill.md".into()],
            no_skills: true,
            theme: vec!["theme.toml".into()],
            no_themes: true,
            no_context_files: true,
            no_session: true,
            system_prompt: Some("sys.txt".into()),
            append_system_prompt: Some("app.txt".into()),
            models: Some("zen/*".into()),
            ..crate::CliFlags::default()
        };
        let config = Config::defaults();
        let policy = delegate_policy(&flags, false, &config, &["llm.example.com".into()]);
        assert!(!policy.yolo, "ask config keeps yolo off");
        assert!(policy.approve && !policy.no_approve);
        assert!(policy.offline && policy.no_mcp && policy.no_extensions);
        assert_eq!(
            policy.extensions,
            vec![std::path::PathBuf::from("ext.wasm")]
        );
        assert_eq!(policy.skills, vec![std::path::PathBuf::from("skill.md")]);
        assert!(policy.no_skills);
        assert_eq!(policy.themes, vec![std::path::PathBuf::from("theme.toml")]);
        assert!(policy.no_themes && policy.no_context_files && policy.no_session);
        assert_eq!(policy.allow_host, vec!["llm.example.com".to_string()]);
        assert_eq!(policy.system_prompt, Some("sys.txt".into()));
        assert_eq!(policy.append_system_prompt, Some("app.txt".into()));
        assert_eq!(policy.models.as_deref(), Some("zen/*"));

        // Config-level yolo is effective policy even without the flag.
        let yolo_config = Config::load(&lca_config::LoadInput {
            flags: std::collections::BTreeMap::from([(
                "permissions.mode".to_string(),
                "yolo".to_string(),
            )]),
            ..Default::default()
        })
        .expect("load yolo config");
        assert!(delegate_policy(&crate::CliFlags::default(), false, &yolo_config, &[]).yolo);
    }
}
