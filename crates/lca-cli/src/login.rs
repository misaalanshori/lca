//! The `/login` flow (`api-key-login-plan.md` D1, ADR-0033): the host is
//! UI + courier + consent. It renders whatever the extension hands it,
//! ferries the typed values back, persists the opaque settings it is given,
//! and runs the ad hoc `net` grant (FR-PERM-16).
//!
//! Nothing here interprets provider-shaped data. Field ids are the neutral
//! ones ADR-0033 names (`api-key`, `base-url`, `model`); an unknown id is
//! prompted for generically and passed through untouched.
//!
//! This module holds no I/O - the flow is a state machine over values - so
//! the caller owns the credential write, the extension call, and the grant.

use std::collections::BTreeMap;

use lca_protocol::LoginOption;
use lca_ui::{LoginNext, PickerOption};

/// What one field asks for: the label to show, and whether to mask it.
///
/// A URL or a model id is shown as typed. Typing those blind is worse than
/// any leak of a value that is not secret; a key is always masked.
pub fn field_prompt(field: &str) -> (String, bool) {
    match field {
        "api-key" | "api_key" | "key" | "token" => ("API key (input hidden)".to_string(), true),
        "base-url" | "base_url" => ("Base URL (e.g. https://example.com/v1)".to_string(), false),
        "model" => ("Model id".to_string(), false),
        other => (format!("{other}:"), false),
    }
}

/// The host's picker row for one option. The label and hint are display
/// strings the extension produced; the host never derives meaning from them.
/// Provenance comes from the option's declared extras (gh #398 gap 4).
pub fn picker_row(provider: &str, option: &LoginOption) -> PickerOption {
    crate::login_status::picker_row(provider, option)
}

/// Split a device-code URL (gh #184): an `oauth_open` URL carrying a
/// `#code=...` fragment names the user code the device page shows.
/// The fragment never reaches the server, so navigation is unaffected;
/// the host shows the code beside the page link (the only freeze-safe
/// channel — no new host import). Returns the page URL without the
/// fragment, plus the code when present.
pub fn split_device_code(url: &str) -> (String, Option<String>) {
    let Some((page, fragment)) = url.split_once('#') else {
        return (url.to_string(), None);
    };
    let Some(code) = fragment.strip_prefix("code=") else {
        return (url.to_string(), None);
    };
    if code.is_empty() {
        return (url.to_string(), None);
    }
    (page.to_string(), Some(code.to_string()))
}

/// What a `/login` field's Enter does while the manual-callback hint is up
/// (gh #637 item 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginInputRoute {
    /// A pasted OAuth redirect: deliver it to the waiting flow.
    Callback,
    /// Anything else: the flow's own next field, whatever the user typed.
    Flow,
}

/// Route a typed `/login` value by its **shape**, not by whether the hint is on
/// screen (gh #637 item 3).
///
/// The defect this replaces: `login_complete` branched on
/// `login_manual_offered` (a latch about the UI) *before* the flow, so once the
/// 8-second "nothing in the browser?" hint had been offered - even for a wait
/// the user then abandoned - the next login's API key was rejected as "that is
/// not a callback URL", and the latch stayed set. A hint being shown must not
/// change what input is accepted: a value that parses as a redirect is a
/// callback, and anything else is the flow's business.
pub fn route_login_input(manual_offered: bool, value: &str) -> LoginInputRoute {
    if manual_offered && parse_callback(value).is_some() {
        LoginInputRoute::Callback
    } else {
        LoginInputRoute::Flow
    }
}

/// Parse an OAuth redirect callback (R4(c)'s manual fallback): the query
/// of a pasted callback URL, or a bare query string, into the `(name,
/// value)` pairs `oauth_await` would have delivered from the loopback
/// listener. Returns `None` when there is no query at all.
/// A `code#state` paste (gh #183: the shape Anthropic's copy-code page
/// shows, pi's `parseAuthorizationInput`) splits into its two pairs.
pub fn parse_callback(value: &str) -> Option<Vec<(String, String)>> {
    let trimmed = value.trim();
    if !trimmed.contains('?')
        && !trimmed.contains('=')
        && let Some((code, state)) = trimmed.split_once('#')
        && !code.is_empty()
        && !state.is_empty()
    {
        return Some(vec![
            ("code".to_string(), code.to_string()),
            ("state".to_string(), state.to_string()),
        ]);
    }
    let (query, had_question) = match trimmed.split_once('?') {
        Some((_, query)) => (query, true),
        None => (trimmed, false),
    };
    // A redirect with no query carries no code: refuse it rather than feed
    // a path (`/callback`) to the flow as a parameter.
    if !had_question && !query.contains('=') {
        return None;
    }
    let query = query.split('#').next().unwrap_or(query);
    let mut pairs = Vec::new();
    for pair in query.split('&').filter(|pair| !pair.is_empty()) {
        let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
        pairs.push((percent_decode(name), percent_decode(value)));
    }
    (!pairs.is_empty()).then_some(pairs)
}

/// The `scheme://host:port` a pasted callback URL came from, when it is a URL
/// (gh #629 §2).
///
/// The host matches it to the OAuth flow that bound that loopback port, so a
/// paste is delivered to the flow it belongs to rather than to "some flow that
/// happens to be pending". A provider with no loopback (a `code#state` paste)
/// yields `None`, and the host matches the flow by its registered `state`.
pub fn callback_origin(value: &str) -> Option<String> {
    let (scheme, rest) = value.trim().split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    (!authority.is_empty()).then(|| format!("{scheme}://{authority}"))
}

/// Decode `%XX` escapes; bytes that are not valid UTF-8 after decoding are
/// replaced lossily (the flow only cares about the ASCII `code`/`state`).
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && bytes.get(i + 1).is_some_and(u8::is_ascii_hexdigit)
            && bytes.get(i + 2).is_some_and(u8::is_ascii_hexdigit)
        {
            let hi = (bytes[i + 1] as char).to_digit(16).unwrap_or(0);
            let lo = (bytes[i + 2] as char).to_digit(16).unwrap_or(0);
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What [`LoginFlow::push`] produced: either the next prompt, or the
/// collected answers for the caller to submit.
pub enum Step {
    /// Ask for one more value.
    Next(LoginNext),
    /// Every field is answered; submit these.
    Submit {
        /// The provider being signed in to.
        provider: String,
        /// The chosen option id.
        choice: String,
        /// The chosen option's `kind` (gh #188): a `custom` option
        /// keeps the preset-less treatment downstream.
        kind: String,
        /// Field id -> value, in the order collected.
        values: BTreeMap<String, String>,
    },
}

struct Pending {
    provider: String,
    choice: String,
    kind: String,
    fields: Vec<String>,
    answers: BTreeMap<String, String>,
}

/// The `/login` state: what the picker offered, and the answers being
/// collected. One flow at a time, matching the one modal the UI shows.
#[derive(Default)]
pub struct LoginFlow {
    options: Vec<(String, LoginOption)>,
    pending: Option<Pending>,
}

impl LoginFlow {
    /// An empty flow.
    pub fn new() -> Self {
        Self::default()
    }

    /// Remember what the picker is showing so a later `pick` can find the
    /// option's declared fields, and return the modal to open.
    ///
    /// `options` is `(provider, option)` per choice. The host renders
    /// whatever the extensions declare and synthesizes nothing (gh
    /// #188): an empty set answers with the way out instead of a
    /// phantom entry.
    pub fn offer(&mut self, options: Vec<(String, LoginOption)>) -> LoginNext {
        self.pending = None;
        self.options = options;
        if self.options.is_empty() {
            return LoginNext::Message(
                "no login options are available: no provider extensions are installed or enabled. \
                 Install one (`lca ext install <provider>`) or re-enable one \
                 (`lca ext enable <provider>`)."
                    .to_string(),
            );
        }
        // Gh #398 gap 4: rows carry their credential provenance and auth type;
        // the fallback hint shape for a host-less option (gh #297) lives in
        // `login_status::rows`, the one row builder.
        let rows = crate::login_status::rows(&self.options);
        LoginNext::Picker { options: rows }
    }

    /// The user chose `choice`. An option with no fields submits right
    /// away (a local `auth = "none"` endpoint has no key step).
    pub fn pick(&mut self, provider: &str, choice: &str) -> Step {
        // gh #265: match inside the NAMED provider's scope first. An
        // id-only search is a cross-vendor credential leak: several
        // providers declare `id: "api-key"` / `id: "oauth"`, so it
        // matched whichever provider came first in the list and stored
        // the user's key in that provider's namespace — which then gets
        // *sent* the key. When no provider is named (the bare `/login`
        // picker, where a row carries no provider of its own) the old
        // id-only behavior is what the picker means, and stays.
        let scoped = |owner: &String, option: &LoginOption| {
            (provider.is_empty() || owner == provider) && option.id == choice
        };
        let Some((owner, option)) = self
            .options
            .iter()
            .find(|(owner, option)| scoped(owner, option))
            .or_else(|| {
                if provider.is_empty() {
                    self.options.iter().find(|(_, option)| option.id == choice)
                } else {
                    None
                }
            })
            .map(|(owner, option)| (owner.clone(), option.clone()))
        else {
            // Name the provider as well as the option: the fix for a
            // miss is to pick a provider that declares it, and the user
            // cannot know which without being told what was searched.
            return Step::Next(LoginNext::Message(if provider.is_empty() {
                format!("no login option named `{choice}`")
            } else {
                format!("`{provider}` has no login option named `{choice}`")
            }));
        };
        // A preset's fields win over the row's provider, so one option
        // always belongs to exactly one extension.
        let provider = if owner.is_empty() {
            provider.to_string()
        } else {
            owner
        };
        // The option's declared fields, whatever they are (gh #188):
        // the host prompts for them sequentially and never substitutes
        // its own list.
        self.pending = Some(Pending {
            provider: provider.clone(),
            choice: option.id.clone(),
            kind: option.kind.clone(),
            fields: option.fields.clone(),
            answers: BTreeMap::new(),
        });
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.fields.is_empty())
            && let Some(done) = self.pending.take()
        {
            // Every field was pre-filled: the flow is already done.
            return Step::Submit {
                provider: done.provider,
                choice: done.choice,
                kind: done.kind,
                values: done.answers,
            };
        }
        Step::Next(self.next_prompt())
    }

    /// Start again at the secret fields, keeping every other answer.
    ///
    /// Used after a sign-in attempt fails (either the first try or the check
    /// after an endpoint-host approval): the option is found among the offered
    /// ones, its masked answers are removed and made pending again, and the
    /// failure reason is shown above the first secret field with any repeated
    /// secret hidden.
    pub fn retry(
        &mut self,
        provider: &str,
        choice: &str,
        values: BTreeMap<String, String>,
        why: &str,
    ) -> LoginNext {
        let found = self
            .options
            .iter()
            .find(|(owner, option)| {
                (provider.is_empty() || owner == provider) && option.id == choice
            })
            .or_else(|| {
                if provider.is_empty() {
                    self.options.iter().find(|(_, option)| option.id == choice)
                } else {
                    None
                }
            })
            .map(|(owner, option)| (owner.clone(), option.clone()));
        let Some((owner, option)) = found else {
            self.pending = None;
            return LoginNext::Message(why.to_string());
        };
        let target = if owner.is_empty() {
            provider.to_string()
        } else {
            owner
        };
        let masked_fields: Vec<String> = option
            .fields
            .iter()
            .filter(|field| field_prompt(field).1)
            .cloned()
            .collect();
        if masked_fields.is_empty() {
            self.pending = None;
            return LoginNext::Message(why.to_string());
        }
        // Mask any secret answer repeated in the endpoint's message before the
        // text is shown; longest first so a secret inside a longer one cannot
        // leave a tail visible.
        let mut secrets: Vec<String> = masked_fields
            .iter()
            .filter_map(|field| values.get(field))
            .filter(|value| value.chars().count() >= 4)
            .cloned()
            .collect();
        secrets.sort_by_key(|secret| std::cmp::Reverse(secret.chars().count()));
        let mut shown = why.to_string();
        for secret in &secrets {
            shown = shown.replace(secret, "<hidden>");
        }
        let cut: String = shown.chars().take(300).collect();
        let shown = lca_ui::sanitize_text(&cut);
        let mut answers = values;
        for field in &masked_fields {
            answers.remove(field);
        }
        let (label, masked) = field_prompt(&masked_fields[0]);
        self.pending = Some(Pending {
            provider: target.clone(),
            choice: option.id.clone(),
            kind: option.kind.clone(),
            fields: masked_fields,
            answers,
        });
        LoginNext::AskAgain {
            why: shown,
            provider: target,
            label,
            masked,
        }
    }

    /// One value arrived from the prompt. Returns the next prompt, or the
    /// completed answers for the caller to submit.
    pub fn push(&mut self, _provider: &str, value: &str) -> Step {
        let Some(pending) = self.pending.as_mut() else {
            return Step::Next(LoginNext::Message("nothing to sign in to".to_string()));
        };
        let Some(field) = pending.fields.first().cloned() else {
            return Step::Next(LoginNext::Message("nothing to sign in to".to_string()));
        };
        pending.fields.remove(0);
        pending.answers.insert(field, value.to_string());
        if pending.fields.is_empty() {
            let Some(done) = self.pending.take() else {
                return Step::Next(LoginNext::Message("nothing to sign in to".to_string()));
            };
            return Step::Submit {
                provider: done.provider,
                choice: done.choice,
                kind: done.kind,
                values: done.answers,
            };
        }
        Step::Next(self.next_prompt())
    }

    /// Abandon the in-flight login.
    pub fn cancel(&mut self) {
        self.pending = None;
    }

    /// The prompt for the field the flow is waiting on.
    fn next_prompt(&self) -> LoginNext {
        let Some(pending) = &self.pending else {
            return LoginNext::Message("nothing to sign in to".to_string());
        };
        match pending.fields.first() {
            Some(field) => {
                let (label, masked) = field_prompt(field);
                LoginNext::Secret {
                    provider: pending.provider.clone(),
                    label,
                    masked,
                }
            }
            None => LoginNext::Message("nothing to sign in to".to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn option(id: &str, fields: &[&str]) -> LoginOption {
        LoginOption {
            id: id.to_string(),
            name: id.to_string(),
            kind: "api-key".to_string(),
            host: "example.test".to_string(),
            fields: fields.iter().map(|f| (*f).to_string()).collect(),
            extras: BTreeMap::new(),
        }
    }

    // Verifies: gh #637 item 3 - **an API key is accepted after the manual hint
    // was offered.** The defect: `login_complete` branched on
    // `login_manual_offered` before the flow, so a hint left over from an
    // abandoned wait rejected `sk-...` as "that is not a callback URL" - and kept
    // the latch set. The branch now tests the input's shape, so a key is the
    // flow's next field and the flow takes it.
    //
    // Mutation: routing on the latch (`if manual_offered { callback }`)
    // reddens this row.
    #[test]
    fn an_api_key_is_accepted_after_the_manual_hint_was_offered() {
        assert_eq!(
            route_login_input(true, "sk-live-0123456789"),
            LoginInputRoute::Flow,
            "a key is not a redirect, so it is the flow's own next field"
        );
        // And the flow really accepts it: the route the host takes is
        // `flow.push`, which fills the pending option's declared field.
        let mut flow = LoginFlow::new();
        let _ = flow.offer(vec![(
            "openai-compatible".to_string(),
            option("openai", &["api-key"]),
        )]);
        let _ = flow.pick("openai-compatible", "openai");
        match flow.push("openai-compatible", "sk-live-0123456789") {
            Step::Submit { values, .. } => assert_eq!(
                values.get("api-key").map(String::as_str),
                Some("sk-live-0123456789"),
                "the typed key reached the submit, not a callback error"
            ),
            Step::Next(other) => panic!("the key must complete the field list, got {other:?}"),
        }
    }

    // Verifies: gh #637 item 3 - **a pasted callback is still accepted there.**
    // The inverse of the row above, so the fix cannot be "accept everything":
    // while the hint is up, a redirect is delivered to the waiting flow, and
    // without the hint the same text is an ordinary value (typing a base URL
    // must not be mistaken for a callback).
    //
    // Mutation: dropping `parse_callback` from the route reddens this row.
    #[test]
    fn a_pasted_callback_is_still_accepted_there() {
        let redirect = "http://127.0.0.1:1455/callback?code=abc123&state=xyz";
        assert_eq!(
            route_login_input(true, redirect),
            LoginInputRoute::Callback,
            "a redirect is the manual fallback's input"
        );
        assert_eq!(
            route_login_input(false, redirect),
            LoginInputRoute::Flow,
            "without the hint the same text is a normal field value"
        );
        assert_eq!(
            route_login_input(true, "https://api.example.test/v1"),
            LoginInputRoute::Flow,
            "a bare endpoint is not a callback: there is no query to deliver"
        );
    }

    // Gh #188: the host synthesizes nothing. An empty option set
    // answers with the way out instead of a phantom custom entry.
    #[test]
    fn an_empty_option_set_names_the_way_out() {
        let mut flow = LoginFlow::new();
        let LoginNext::Message(text) = flow.offer(vec![]) else {
            panic!("no picker without options");
        };
        assert!(text.contains("lca ext install"), "{text}");
        assert!(text.contains("lca ext enable"), "{text}");
    }

    // Gh #188: an extension-declared custom option flows like any
    // preset - the host prompts for its declared fields in order and
    // hands the kind through for the preset-less treatment downstream.
    #[test]
    fn an_extension_declared_custom_option_collects_its_fields_in_order() {
        let mut custom = option("custom", &["base-url", "api-key", "model"]);
        custom.kind = "custom".to_string();
        custom.host = String::new();
        let mut flow = LoginFlow::new();
        let _ = flow.offer(vec![("openai-compatible".into(), custom)]);
        let Step::Next(next) = flow.pick("openai-compatible", "custom") else {
            panic!("the custom entry asks for its fields");
        };
        let LoginNext::Secret { masked, label, .. } = next else {
            panic!("base URL first, got {next:?}");
        };
        assert!(!masked, "a base URL is shown as typed");
        assert!(label.contains("Base URL"), "{label}");

        let Step::Next(next) = flow.push("", "https://x.test/v1") else {
            panic!("more to collect");
        };
        let LoginNext::Secret { masked, .. } = next else {
            panic!("the key next");
        };
        assert!(masked, "the key is masked");

        let Step::Next(next) = flow.push("", "sk-x") else {
            panic!("the model still to collect");
        };
        let LoginNext::Secret { masked, .. } = next else {
            panic!("the model last");
        };
        assert!(!masked, "a model id is shown as typed");

        let Step::Submit {
            choice,
            kind,
            values,
            ..
        } = flow.push("", "gpt-4o")
        else {
            panic!("three fields submit");
        };
        assert_eq!(choice, "custom");
        assert_eq!(kind, "custom", "the kind rides along");
        assert_eq!(
            values.get("base-url").map(String::as_str),
            Some("https://x.test/v1")
        );
        assert_eq!(values.get("api-key").map(String::as_str), Some("sk-x"));
        assert_eq!(values.get("model").map(String::as_str), Some("gpt-4o"));
    }

    #[test]
    fn a_preset_collects_its_declared_fields_then_submits() {
        let mut flow = LoginFlow::new();
        let _ = flow.offer(vec![(
            "openai-compatible".into(),
            option("openrouter", &["api-key"]),
        )]);
        let Step::Next(next) = flow.pick("openai-compatible", "openrouter") else {
            panic!("a preset with a key asks for it");
        };
        let LoginNext::Secret { masked, label, .. } = next else {
            panic!("a field prompt, got {next:?}");
        };
        assert!(masked, "a key is masked");
        assert!(label.contains("API key"), "{label}");
        let Step::Submit { choice, values, .. } = flow.push("openai-compatible", "sk-x") else {
            panic!("one field submits");
        };
        assert_eq!(choice, "openrouter");
        assert_eq!(values.get("api-key").map(String::as_str), Some("sk-x"));
    }

    #[test]
    fn an_option_with_no_fields_submits_without_a_prompt() {
        let mut flow = LoginFlow::new();
        let _ = flow.offer(vec![("openai-compatible".into(), option("ollama", &[]))]);
        // A local `auth = "none"` endpoint has no key step, so the choice
        // itself completes the login.
        let Step::Submit { choice, values, .. } = flow.pick("openai-compatible", "ollama") else {
            panic!("a field-less option submits on selection");
        };
        assert_eq!(choice, "ollama");
        assert!(values.is_empty(), "nothing was asked for");
    }

    // -----------------------------------------------------------------
    // gh #265: the pick must match inside the named provider's scope
    // -----------------------------------------------------------------

    /// Two providers that both declare `api-key` and `oauth` — the
    /// collision the leak needs. `anthropic` comes first, so an id-only
    /// search always lands on it.
    fn colliding_options() -> Vec<(String, LoginOption)> {
        vec![
            ("anthropic".into(), option("api-key", &["api-key"])),
            ("anthropic".into(), option("oauth", &[])),
            ("openrouter".into(), option("api-key", &["api-key"])),
            ("openrouter".into(), option("oauth", &[])),
        ]
    }

    // Verifies: gh #265 acceptance 1+3 — a choice made under a provider
    // routes to THAT provider, not to the first one declaring the id.
    // Red before the fix: the old id-only search matched `anthropic`.
    #[test]
    fn a_colliding_option_id_routes_to_the_named_provider() {
        let mut flow = LoginFlow::new();
        let _ = flow.offer(colliding_options());
        let Step::Submit { provider, .. } = flow.pick("openrouter", "oauth") else {
            panic!("the field-less oauth option submits on selection");
        };
        assert_eq!(
            provider, "openrouter",
            "api-key under OpenRouter must not be stored in Anthropic's namespace"
        );
    }

    // Verifies: gh #265 acceptance 2 — identical ids across providers
    // resolve unambiguously, each to its own owner.
    #[test]
    fn identical_ids_resolve_to_each_owner() {
        for (chosen, expected) in [("anthropic", "anthropic"), ("openrouter", "openrouter")] {
            let mut flow = LoginFlow::new();
            let _ = flow.offer(colliding_options());
            let Step::Submit { provider, .. } = flow.pick(chosen, "oauth") else {
                panic!("{chosen}/oauth submits");
            };
            assert_eq!(provider, expected, "pick({chosen}, oauth)");
        }
    }

    // Verifies: gh #265 acceptance 2 — the SAME for a key-bearing option,
    // where the wrong provider would receive the credential value.
    #[test]
    fn a_key_option_routes_to_the_named_provider() {
        for (chosen, expected) in [("anthropic", "anthropic"), ("openrouter", "openrouter")] {
            let mut flow = LoginFlow::new();
            let _ = flow.offer(colliding_options());
            let Step::Next(LoginNext::Secret { .. }) = flow.pick(chosen, "api-key") else {
                panic!("{chosen}/api-key asks for the key");
            };
            let Step::Submit {
                provider, values, ..
            } = flow.push(chosen, "FAKESECRET-265")
            else {
                panic!("one field submits");
            };
            assert_eq!(provider, expected, "the key is routed to {expected}");
            assert_eq!(
                values.get("api-key").map(String::as_str),
                Some("FAKESECRET-265")
            );
        }
    }

    // Verifies: gh #265 — a miss under a NAMED provider is the named
    // error step, never a silent fallback to another provider's option
    // of that id (a fallback here would be the leak again).
    #[test]
    fn a_miss_under_a_named_provider_is_refused_not_rerouted() {
        let mut flow = LoginFlow::new();
        let _ = flow.offer(colliding_options());
        let Step::Next(LoginNext::Message(text)) = flow.pick("grok", "api-key") else {
            panic!("grok declares no api-key: this must be the error step");
        };
        assert!(text.contains("api-key"), "names the option: {text}");
        assert!(
            text.contains("grok"),
            "and the provider, so the user knows what to do: {text}"
        );
    }

    // Verifies: gh #265 — the bare `/login` pick (no provider context)
    // keeps today's id-only behavior, which is intended: the picker row
    // the user clicked carries no provider of its own there.
    #[test]
    fn an_empty_provider_still_resolves_by_id_alone() {
        let mut flow = LoginFlow::new();
        let _ = flow.offer(colliding_options());
        let Step::Next(LoginNext::Secret { .. }) = flow.pick("", "api-key") else {
            panic!("the id alone still asks for the key");
        };
        let Step::Submit { provider, .. } = flow.push("", "FAKESECRET-265") else {
            panic!("one field submits");
        };
        assert_eq!(
            provider, "anthropic",
            "the first declarer, the documented fallback"
        );
    }

    // Verifies: gh #265 — a preset option's owner still wins over the
    // request, once matching is scoped (the owner-overwrite is correct
    // in its place: the matched option's owner IS the credential
    // namespace, so a preset declared by extension X always routes to X).
    #[test]
    fn the_matched_owner_still_wins_over_the_request() {
        let mut flow = LoginFlow::new();
        let _ = flow.offer(vec![(
            "openai-compatible".into(),
            option("openrouter", &[]),
        )]);
        // The caller names a different provider; the option belongs to
        // openai-compatible, so that is where the credential goes.
        let Step::Submit { provider, .. } = flow.pick("openai-compatible", "openrouter") else {
            panic!("submits");
        };
        assert_eq!(provider, "openai-compatible");
    }

    // Verifies: gh #265 — THE LEAK GUARD. The whole flow end to end:
    // pick an option under OpenRouter, type a key, and write it through
    // the real credential store. The chosen provider's namespace must
    // hold the value and the OTHER provider's namespace must stay
    // absent/empty. On the old code the key landed in `anthropic.json`,
    // which is the leak (that provider would then be *sent* the key).
    #[test]
    fn the_credential_lands_in_the_chosen_namespace_only() {
        let root = lca_testkit::scratch_path("gh265-leak");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        let grants =
            std::sync::Arc::new(std::sync::Mutex::new(lca_permissions::GrantStore::empty()));

        // Two providers both declaring `api-key`; anthropic is first.
        let mut flow = LoginFlow::new();
        let _ = flow.offer(colliding_options());

        // The user picks OpenRouter's api-key row.
        let Step::Next(LoginNext::Secret { .. }) = flow.pick("openrouter", "api-key") else {
            panic!("the key step");
        };
        let Step::Submit {
            provider, values, ..
        } = flow.push("openrouter", "FAKESECRET-265-LEAK")
        else {
            panic!("one field submits");
        };
        assert_eq!(provider, "openrouter", "routed to the chosen provider");

        // Write through the real store, exactly as the login flow does.
        let key = values.get("api-key").expect("the collected key");
        crate::store_provider_secret(&root, &root, &provider, "api_key", key, &grants)
            .expect("the secret stores");

        // The chosen namespace holds it...
        let chosen = root.join("credentials").join("openrouter.json");
        let text = std::fs::read_to_string(&chosen).expect("read the chosen namespace");
        assert!(
            text.contains("FAKESECRET-265-LEAK"),
            "the key is in the chosen provider's namespace: {text}"
        );
        // ...and the other namespace holds NOTHING (the leak).
        let other = root.join("credentials").join("anthropic.json");
        assert!(
            !other.exists(),
            "the wrong provider's namespace must not exist at all: {}",
            other.display()
        );
    }

    #[test]
    fn an_unknown_field_id_is_prompted_for_generically() {
        let (label, masked) = field_prompt("webhook-secret");
        assert!(label.contains("webhook-secret"), "{label}");
        assert!(!masked, "an unknown id is not assumed to be a secret");
    }

    #[test]
    fn an_unknown_choice_is_reported_not_panicked() {
        let mut flow = LoginFlow::new();
        let _ = flow.offer(vec![(
            "openai-compatible".into(),
            option("openrouter", &["api-key"]),
        )]);
        assert!(matches!(
            flow.pick("openai-compatible", "nope"),
            Step::Next(LoginNext::Message(_))
        ));
    }
}

/// The user's own presets, `~/.lca/provider-presets.toml` (D1's override
/// layer): named custom endpoints, merged with the extension's own list.
///
/// These are user data, not vendor data in the core - the file lives in the
/// user's config directory and is attributed to the openai-compatible
/// provider that will speak its shape. The host reads only the neutral
/// fields ADR-0033 names and never interprets the base URL beyond taking
/// the host to show in the `net` consent.
///
/// A malformed file yields no entries rather than an error: a typo in an
/// optional convenience file must not stop the user signing in.
pub(crate) fn override_presets(
    text: &str,
    dir: &std::path::Path,
    provider: &str,
    needs: Option<&crate::provider_needs::ProviderNeeds>,
) -> Vec<(String, LoginOption)> {
    #[derive(serde::Deserialize)]
    struct File {
        #[serde(default)]
        preset: Vec<Entry>,
    }
    #[derive(serde::Deserialize)]
    struct Entry {
        id: String,
        #[serde(default)]
        name: String,
        #[serde(default)]
        base_url: String,
        #[serde(default)]
        auth: String,
        #[serde(default)]
        models: Vec<String>,
    }

    // Gh #218: preset strings resolve `{env:}`/`{file:}` against the
    // presets file's directory. Any failure (bad TOML, missing secret
    // file) yields no entries: the file stays best-effort, and the
    // login flow prompts for whatever it still needs.
    let Ok(mut table) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    if lca_config::substitute::substitute_table(&mut table, dir, "provider presets").is_err() {
        return Vec::new();
    }
    let Ok(file) = table.try_into::<File>() else {
        return Vec::new();
    };
    file.preset
        .into_iter()
        .filter(|entry| !entry.id.is_empty())
        .map(|entry| {
            let name = if entry.name.is_empty() {
                entry.id.clone()
            } else {
                entry.name.clone()
            };
            let host = crate::ad_hoc_host_from_authority(
                entry
                    .base_url
                    .split("://")
                    .nth(1)
                    .unwrap_or(&entry.base_url),
                needs,
            )
            .unwrap_or_default();
            // `auth = "none"` has no key step; anything else asks for one.
            let fields = if entry.auth == "none" {
                Vec::new()
            } else {
                vec!["api-key".to_string()]
            };
            let mut extras = BTreeMap::new();
            if !entry.base_url.is_empty() {
                extras.insert("base_url".to_string(), entry.base_url.clone());
            }
            if !entry.models.is_empty() {
                extras.insert("models".to_string(), entry.models.join(","));
            }
            (
                provider.to_string(),
                LoginOption {
                    id: entry.id.clone(),
                    name,
                    kind: if entry.auth == "none" {
                        "custom".to_string()
                    } else {
                        "api-key".to_string()
                    },
                    host,
                    fields,
                    extras,
                },
            )
        })
        .collect()
}

#[cfg(test)]
mod callback_tests {
    use super::parse_callback;

    // Verifies: R4(c) - a pasted redirect URL yields exactly the query the
    // loopback listener would have delivered.
    #[test]
    fn a_redirect_url_yields_its_query_pairs() {
        let pairs =
            parse_callback("http://127.0.0.1:54123/callback?code=4%2F0Ac&state=xyz&scope=a")
                .expect("a callback URL parses");
        assert_eq!(
            pairs,
            vec![
                ("code".to_string(), "4/0Ac".to_string()),
                ("state".to_string(), "xyz".to_string()),
                ("scope".to_string(), "a".to_string()),
            ]
        );
    }

    // Verifies: a bare query string (what the browser's address bar shows
    // after a failed navigation) parses the same way.
    #[test]
    fn a_bare_query_parses_too() {
        let pairs = parse_callback("code=abc&state=s").expect("bare query");
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0].1, "abc");
    }

    // Verifies: gh #183 - a `code#state` paste (Anthropic's
    // copy-code page, pi's `parseAuthorizationInput`) delivers as
    // pairs, while a bare code with no state stays out.
    #[test]
    fn a_copy_code_paste_splits_into_code_and_state() {
        assert_eq!(
            parse_callback("spl-abc123#verifier-state"),
            Some(vec![
                ("code".to_string(), "spl-abc123".to_string()),
                ("state".to_string(), "verifier-state".to_string()),
            ])
        );
        assert_eq!(parse_callback("just-a-code"), None);
    }

    // Verifies: a redirect with no query carries no code, so it is refused
    // rather than fed to the flow as a path parameter.
    #[test]
    fn a_redirect_without_a_query_is_refused() {
        assert!(parse_callback("http://127.0.0.1:1/callback").is_none());
        assert!(parse_callback("http://example.com/").is_none());
        assert!(parse_callback("").is_none());
    }

    // Verifies: a fragment is dropped and non-UTF-8 escapes survive as
    // replacement characters rather than a panic.
    #[test]
    fn fragments_and_bad_escapes_do_not_panic() {
        let pairs = parse_callback("http://x/y?code=1#frag").expect("query");
        assert_eq!(pairs, vec![("code".into(), "1".into())]);
        let pairs = parse_callback("code=%FF%ZZ").expect("query");
        assert_eq!(pairs[0].0, "code");
    }
}

#[cfg(test)]
mod override_tests {
    use super::*;

    /// Manifest-driven needs for the override tests (gh #157): the
    /// openai-compatible declaration, as TOML text, so the old literal
    /// cases run as manifest rows.
    fn test_needs() -> crate::provider_needs::ProviderNeeds {
        let manifest = lca_ext_host::Manifest::parse(
            "name = \"acme\"\nversion = \"1.0.0\"\nabi = \"0.5\"\n\
             worlds = [\"provider\"]\n[capabilities.net]\nhosts = [\"api.acme.test\"]\n\
             [capabilities.credentials]\nnamespace = \"acme\"\n\
             [login]\nenv_base_url = \"ACME_BASE_URL\"\n",
        )
        .expect("the test manifest parses");
        crate::provider_needs::ProviderNeeds {
            defaults: manifest.net,
            local: manifest.net_local,
            env_base_url: manifest.login_env_base_url,
        }
    }

    // D1's override layer: named custom endpoints, merged with the
    // extension's own presets.
    #[test]
    fn a_user_preset_becomes_a_named_custom_endpoint() {
        let entries = override_presets(
            "[[preset]]\nid = \"my-proxy\"\nname = \"My Proxy\"\n\
             base_url = \"https://llm.example.com/v1\"\nauth = \"bearer\"\n\
             models = [\"a\", \"b\"]\n",
            std::path::Path::new("."),
            "openai-compatible",
            Some(&test_needs()),
        );
        assert_eq!(entries.len(), 1);
        let (provider, option) = &entries[0];
        assert_eq!(provider, "openai-compatible");
        assert_eq!(option.id, "my-proxy");
        assert_eq!(option.name, "My Proxy");
        assert_eq!(option.host, "llm.example.com");
        assert_eq!(option.fields, vec!["api-key".to_string()]);
        assert_eq!(
            option.extras.get("base_url").map(String::as_str),
            Some("https://llm.example.com/v1")
        );
    }

    #[test]
    fn a_local_user_preset_has_no_key_step() {
        let entries = override_presets(
            "[[preset]]\nid = \"box\"\nbase_url = \"http://localhost:1234/v1\"\nauth = \"none\"\n",
            std::path::Path::new("."),
            "openai-compatible",
            Some(&test_needs()),
        );
        assert_eq!(entries[0].1.fields, Vec::<String>::new());
    }

    #[test]
    fn a_malformed_override_file_yields_nothing_rather_than_an_error() {
        assert!(
            override_presets(
                "not toml [[[",
                std::path::Path::new("."),
                "openai-compatible",
                None
            )
            .is_empty()
        );
        assert!(
            override_presets("", std::path::Path::new("."), "openai-compatible", None).is_empty()
        );
        assert!(
            override_presets(
                "[[preset]]\nname = \"no id\"\n",
                std::path::Path::new("."),
                "openai-compatible",
                None
            )
            .is_empty(),
            "an entry with no id is dropped"
        );
    }
}

#[cfg(test)]
mod device_code_tests {
    use super::split_device_code;

    // Verifies: gh #184 - a `#code=` fragment splits into the page and
    // the user code; anything else passes through untouched.
    #[test]
    fn a_device_code_url_splits_into_page_and_code() {
        assert_eq!(
            split_device_code("https://github.com/login/device#code=ABCD-1234"),
            (
                "https://github.com/login/device".to_string(),
                Some("ABCD-1234".to_string())
            )
        );
        assert_eq!(
            split_device_code("https://example.test/auth"),
            ("https://example.test/auth".to_string(), None)
        );
        assert_eq!(
            split_device_code("https://example.test/cb#other=1"),
            ("https://example.test/cb#other=1".to_string(), None)
        );
        assert_eq!(
            split_device_code("https://example.test/cb#code="),
            ("https://example.test/cb#code=".to_string(), None)
        );
    }
}

#[cfg(test)]
mod subst_tests {
    // Verifies: gh #218 (preset strings resolve `{env:}`; a refused or
    // missing `{file:}` yields no entries, never an error).
    // SAFETY: unique process env var, no other thread reads it.
    #[allow(unsafe_code)]
    #[test]
    fn preset_strings_substitute_env() {
        // SAFETY: unique var name, no other thread reads it.
        unsafe { std::env::set_var("LCA_TEST_PRESET_HOST", "llm.example.com") };
        let entries = super::override_presets(
            "[[preset]]\nid = \"p\"\nbase_url = \"https://{env:LCA_TEST_PRESET_HOST}/v1\"\n",
            std::path::Path::new("."),
            "openai-compatible",
            None,
        );
        // SAFETY: same unique var.
        unsafe { std::env::remove_var("LCA_TEST_PRESET_HOST") };
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].1.host, "llm.example.com");
        let refused = super::override_presets(
            "[[preset]]\nid = \"p\"\nbase_url = \"{file:credentials/x}\"\n",
            std::path::Path::new("."),
            "openai-compatible",
            None,
        );
        assert!(refused.is_empty(), "credential refs yield nothing");
    }

    // Verifies: gh #341 (the `login.rs`/`provider-presets.toml` caller shares
    // the one seam, so a symlink into the state directory is refused here
    // too — the preset list comes back empty, never the secret).
    #[cfg(unix)]
    #[test]
    fn a_preset_symlink_into_the_state_directory_yields_nothing() {
        let env = lca_testkit::TestEnv::new("gh341-preset-symlink");
        let state = env.home().join(".lca");
        std::fs::create_dir_all(state.join("credentials")).expect("mkdir");
        std::fs::write(state.join("credentials/x.json"), "FAKESECRET-PRESET-1").expect("write");
        let dir = lca_testkit::scratch_path("gh341-preset-dir");
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::os::unix::fs::symlink(state.join("credentials/x.json"), dir.join("key_link"))
            .expect("symlink");
        let entries = super::override_presets(
            "[[preset]]\nid = \"p\"\nbase_url = \"https://example.com/{file:key_link}\"\n",
            &dir,
            "openai-compatible",
            None,
        );
        assert!(entries.is_empty(), "a state-dir symlink yields nothing");
    }
}

#[cfg(test)]
mod identity_row_hint_tests {
    use super::*;

    // Verifies: gh #297 - a synthesized subscription row is described as a
    // sign-in, not as the preset shape. Before this it inherited the generic
    // `base URL + key + model` hint, which described an OAuth row as a key
    // entry and made the provider look like something it is not.
    #[test]
    fn a_synthesized_row_says_sign_in_not_key_entry() {
        let options = vec![(
            "codex".to_string(),
            LoginOption {
                id: "sign-in".to_string(),
                name: "Sign in with codex".to_string(),
                kind: "oauth".to_string(),
                host: String::new(),
                fields: Vec::new(),
                extras: Default::default(),
            },
        )];
        let mut flow = LoginFlow::default();
        let next = flow.offer(options);
        let lca_ui::LoginNext::Picker { options } = next else {
            panic!("a picker opens");
        };
        assert_eq!(options.len(), 1);
        assert!(
            options[0].hint.contains("sign-in"),
            "the hint describes the flow: {}",
            options[0].hint
        );
        assert!(
            !options[0].hint.contains("key"),
            "an OAuth row is not a key entry: {}",
            options[0].hint
        );
    }

    // Verifies: gh #297 - a preset row keeps its own hint (a real host shows
    // it; a hosted preset with no host still reads as the key shape).
    #[test]
    fn a_preset_row_keeps_the_preset_hint() {
        let options = vec![(
            "openai-compatible".to_string(),
            LoginOption {
                id: "openai".to_string(),
                name: "OpenAI".to_string(),
                kind: "api-key".to_string(),
                host: "keys.example.com".to_string(),
                fields: vec!["api-key".to_string()],
                extras: Default::default(),
            },
        )];
        let mut flow = LoginFlow::default();
        let lca_ui::LoginNext::Picker { options } = flow.offer(options) else {
            panic!("a picker opens");
        };
        assert_eq!(options[0].hint, "keys.example.com", "the host is the hint");
    }
}

#[cfg(test)]
#[path = "login_retry_tests.rs"]
mod retry_tests;
