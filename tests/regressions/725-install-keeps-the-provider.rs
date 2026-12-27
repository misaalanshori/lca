//! Gh #725: a registry rebuild keeps the session's live provider and model
//! while they still exist; only a changed configuration or a removed provider
//! moves them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use lca_cli::tui::{Followed, provider_after_rebuild};

fn followed(provider: &str, model: Option<&str>) -> Followed {
    Followed {
        provider: provider.to_string(),
        model: model.map(str::to_string),
    }
}

/// One row of the provider rule table: `offered` is what the live provider
/// answers for the configured model; `None` means the closure must not be
/// asked at all.
#[allow(clippy::too_many_arguments)]
fn check(
    label: &str,
    reload: bool,
    configured: &Followed,
    last_followed: &Followed,
    live: &str,
    live_registered: bool,
    offered: Option<bool>,
    expected: &str,
) {
    let answered = std::cell::Cell::new(false);
    let got = provider_after_rebuild(
        reload,
        configured,
        last_followed,
        live,
        live_registered,
        || {
            answered.set(true);
            offered.unwrap_or_else(|| panic!("{label}: live_offers_configured must not be asked"))
        },
    );
    assert_eq!(got, expected, "{label}");
    if let Some(want) = offered {
        assert!(
            answered.get(),
            "{label}: rule 3 asks whether the live provider offers the configured model"
        );
        let _ = want;
    } else {
        assert!(
            !answered.get(),
            "{label}: live_offers_configured is asked only for rule 3"
        );
    }
}

// Verifies: gh #725 - installing an extension (no reload) keeps a provider
// and model picked in the session from another provider.
#[test]
fn installing_an_extension_keeps_the_model_chosen_from_another_provider() {
    let configured = followed("configured", Some("configured-model"));
    let last_followed = configured.clone();
    check(
        "install rule 4: live provider survives",
        false,
        &configured,
        &last_followed,
        "picked",
        true,
        None,
        "picked",
    );
    check(
        "install rule 2: removed live provider falls back to configuration",
        false,
        &configured,
        &last_followed,
        "picked",
        false,
        None,
        "configured",
    );
}

// Verifies: gh #725 - the provider of a rebuilt registry follows the table:
// (1) /reload takes a changed configured provider, (2) a missing live provider
// falls back to configured, (3) /reload takes configured when a changed
// configured model is not offered by the live provider, (4) otherwise live.
#[test]
fn installing_an_extension_keeps_a_provider_picked_with_model() {
    let base_configured = followed("configured", Some("configured-model"));
    let changed_provider = followed("other", Some("configured-model"));
    let changed_model = followed("configured", Some("new-model"));

    for reload in [true, false] {
        check(
            &format!("rule 1 reload={reload}"),
            reload,
            &changed_provider,
            &base_configured,
            "picked",
            true,
            None,
            if reload { "other" } else { "picked" },
        );
        check(
            &format!("rule 2 reload={reload}"),
            reload,
            &base_configured,
            &base_configured,
            "picked",
            false,
            None,
            "configured",
        );
        if reload {
            check(
                "rule 3 reload=true, live does not offer configured model",
                reload,
                &changed_model,
                &base_configured,
                "picked",
                true,
                Some(false),
                "configured",
            );
            check(
                "rule 3 reload=true, live offers configured model -> live",
                reload,
                &changed_model,
                &base_configured,
                "picked",
                true,
                Some(true),
                "picked",
            );
        } else {
            check(
                "rule 4 install ignores a changed configured model",
                reload,
                &changed_model,
                &base_configured,
                "picked",
                true,
                None,
                "picked",
            );
        }
        check(
            &format!("rule 4 reload={reload}"),
            reload,
            &base_configured,
            &base_configured,
            "picked",
            true,
            None,
            "picked",
        );
    }
}
