//! The Anthropic logins against the mock gateway (gh #183): the
//! browser loopback flow, the copy-code paste, the API key, and the
//! state-mismatch refusal before any exchange.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod common;

use common::{mock_server, sandbox};

fn stored(cap: &Arc<lca_tools::Capabilities>, key: &str) -> Option<String> {
    lca_protocol::ProviderCap::credentials_get(cap.as_ref(), key)
}

/// Drive the browser login on a thread and complete it the headless
/// way: read the published authorization URL, paste the callback back
/// through the manual-delivery seam (the same wakeup the loopback
/// listener gives).
fn drive_browser_login(
    cap: &Arc<lca_tools::Capabilities>,
) -> Result<lca_protocol::IdentityOutcome, String> {
    let for_thread = cap.clone();
    let result: Arc<Mutex<Option<Result<lca_protocol::IdentityOutcome, String>>>> =
        Arc::new(Mutex::new(None));
    let slot = result.clone();
    std::thread::spawn(move || {
        let outcome =
            anthropic::run_login(for_thread.as_ref(), for_thread.as_ref()).map_err(|err| err.0);
        *slot.lock().expect("slot") = Some(outcome);
    });

    let deadline = Instant::now() + Duration::from_secs(15);
    let auth_url = loop {
        if let Some(url) = cap.oauth_opened().last().cloned() {
            break url;
        }
        if Instant::now() > deadline {
            return Err("the login never published an authorization URL".to_string());
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let state = auth_url
        .split('&')
        .find_map(|pair| pair.strip_prefix("state="))
        .ok_or_else(|| "the authorization URL carries no state".to_string())?
        .to_string();
    assert!(
        auth_url.contains("code=true"),
        "pi's flag rides: {auth_url}"
    );
    assert!(auth_url.contains("code_challenge="), "PKCE challenge sent");

    // The user opens the URL elsewhere and pastes the redirect back.
    cap.oauth_deliver_manual(
        vec![
            ("code".to_string(), "mock-code".to_string()),
            ("state".to_string(), state),
        ],
        None,
    )
    .map_err(|err| err.to_string())?;

    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        if let Some(outcome) = result.lock().expect("slot").take() {
            return outcome;
        }
        if Instant::now() > deadline {
            return Err("the login never finished after the paste".to_string());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

// Verifies: gh #183 - the browser flow stores the token triple and
// exchanges JSON (the form endpoint would 400): the verifier and the
// loopback redirect cross in a JSON body.
#[test]
fn browser_login_stores_the_token_triple_over_json() {
    let mock = mock_server();
    let cap = sandbox("anthropic", "browser", &mock, anthropic::manifest_grants());
    let outcome = drive_browser_login(&cap).expect("login runs");
    assert_eq!(outcome, lca_protocol::IdentityOutcome::Ok);
    // Gh #633 §1: one record, written once.
    let record = lca_subscription::Credentials::load(cap.as_ref()).expect("the record");
    assert_eq!(record.access, "mock-access");
    assert_eq!(record.refresh.as_deref(), Some("mock-refresh"));
    assert!(record.expires_at > 0);
    let exchanges = mock.requests_of("/token");
    assert_eq!(exchanges.len(), 1, "one exchange: {exchanges:?}");
    assert!(
        exchanges[0].contains("code_verifier"),
        "the verifier crossed: {}",
        exchanges[0]
    );
    assert!(
        exchanges[0].contains("127.0.0.1"),
        "the loopback redirect crossed: {}",
        exchanges[0]
    );
    assert!(cap.denials().is_empty(), "everything was granted");
}

// Verifies: gh #183 - the copy-code choice opens the platform page
// (not the loopback) and the pasted `code#state` pairs exchange
// against the copy-code redirect.
#[test]
fn copy_code_login_exchanges_against_the_platform_redirect() {
    let mock = mock_server();
    let cap = sandbox("anthropic", "copycode", &mock, anthropic::manifest_grants());
    let for_thread = cap.clone();
    type Outcome = Result<Vec<(String, String)>, String>;
    let result: Arc<Mutex<Option<Outcome>>> = Arc::new(Mutex::new(None));
    let slot = result.clone();
    std::thread::spawn(move || {
        let answer = lca_protocol::LoginAnswer {
            choice: anthropic::CHOICE_COPY_CODE.to_string(),
            values: Default::default(),
        };
        let outcome = anthropic::login_submit(for_thread.as_ref(), for_thread.as_ref(), &answer);
        *slot.lock().expect("slot") = Some(outcome);
    });

    let deadline = Instant::now() + Duration::from_secs(15);
    let auth_url = loop {
        if let Some(url) = cap.oauth_opened().last().cloned() {
            break url;
        }
        if Instant::now() > deadline {
            panic!("the copy-code login never published its URL");
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    let state = auth_url
        .split('&')
        .find_map(|pair| pair.strip_prefix("state="))
        .expect("state rides")
        .to_string();
    assert!(
        auth_url.contains("platform.claude.com%2Foauth%2Fcode%2Fcallback")
            || auth_url.contains("platform.claude.com/oauth/code/callback"),
        "the platform page opens, not the loopback: {auth_url}"
    );
    // What the host's `code#state` parse delivers (pinned in the CLI).
    cap.oauth_deliver_manual(
        vec![
            ("code".to_string(), "spl-pasted".to_string()),
            ("state".to_string(), state),
        ],
        None,
    )
    .expect("deliver");

    let deadline = Instant::now() + Duration::from_secs(60);
    let outcome = loop {
        if let Some(outcome) = result.lock().expect("slot").take() {
            break outcome;
        }
        if Instant::now() > deadline {
            panic!("the copy-code login never finished after the paste");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    outcome.expect("copy-code login runs");
    let record = lca_subscription::Credentials::load(cap.as_ref()).expect("the record");
    assert_eq!(record.access, "mock-access");
    let exchanges = mock.requests_of("/token");
    assert_eq!(exchanges.len(), 1, "one exchange: {exchanges:?}");
    assert!(
        exchanges[0].contains("spl-pasted"),
        "the pasted code crossed: {}",
        exchanges[0]
    );
}

// Verifies: gh #183 and gh #629 §2 - a callback whose `state` is not the one
// this flow registered is refused before any exchange crosses.
//
// Gh #629 moved the first refusal to the **host**: the flow registers its
// state at `oauth_begin`, and a paste carrying anything else never reaches the
// waiting flow. The extension's own check (unchanged, and still covered by the
// kit's `a_state_mismatch_fails_before_any_exchange`, which drives `oauth_await`
// directly) is the second line for a flow driven without the host's routing.
#[test]
fn a_state_mismatch_fails_before_any_exchange() {
    let mock = mock_server();
    let cap = sandbox("anthropic", "mismatch", &mock, anthropic::manifest_grants());
    let for_thread = cap.clone();
    let result: Arc<Mutex<Option<Result<lca_protocol::IdentityOutcome, String>>>> =
        Arc::new(Mutex::new(None));
    let slot = result.clone();
    std::thread::spawn(move || {
        let outcome =
            anthropic::run_login(for_thread.as_ref(), for_thread.as_ref()).map_err(|err| err.0);
        *slot.lock().expect("slot") = Some(outcome);
    });

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if cap.oauth_opened().last().is_some() {
            break;
        }
        if Instant::now() > deadline {
            panic!("the login never published an authorization URL");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let err = cap
        .oauth_deliver_manual(
            vec![
                ("code".to_string(), "mock-code".to_string()),
                ("state".to_string(), "someone-elses-state".to_string()),
            ],
            None,
        )
        .expect_err("a foreign state is not this flow's callback");
    assert!(
        err.to_string().contains("no oauth flow is waiting"),
        "nothing was waiting for that state: {err}"
    );
    // The flow is still waiting, not consumed: its own callback completes it.
    assert!(mock.requests_of("/token").is_empty(), "no exchange crossed");
    let state = cap
        .oauth_opened()
        .last()
        .and_then(|url| {
            url.split("state=")
                .nth(1)
                .and_then(|rest| rest.split('&').next())
                .map(str::to_string)
        })
        .expect("the authorize URL carries the state");
    cap.oauth_deliver_manual(
        vec![
            ("code".to_string(), "mock-code".to_string()),
            ("state".to_string(), state),
        ],
        None,
    )
    .expect("the right state delivers");
    let deadline = Instant::now() + Duration::from_secs(60);
    let outcome = loop {
        if let Some(outcome) = result.lock().expect("slot").take() {
            break outcome;
        }
        if Instant::now() > deadline {
            panic!("the login never finished after the paste");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!(
        outcome.expect("the matching callback completes the login"),
        lca_protocol::IdentityOutcome::Ok
    );
    assert_eq!(
        mock.requests_of("/token").len(),
        1,
        "exactly one exchange, for the callback that matched"
    );
}

// Verifies: gh #183 + gh #633 §2 - the API-key choice stores the key and
// nothing else, **as a credential record of its own kind**; an empty key is
// refused.
#[test]
fn the_api_key_choice_stores_the_key() {
    let mock = mock_server();
    let cap = sandbox("anthropic", "apikey", &mock, anthropic::manifest_grants());
    let answer = lca_protocol::LoginAnswer {
        choice: anthropic::CHOICE_API_KEY.to_string(),
        values: [("api-key".to_string(), "sk-ant-test".to_string())]
            .into_iter()
            .collect(),
    };
    anthropic::login_submit(cap.as_ref(), cap.as_ref(), &answer).expect("stores");
    // Gh #633 §2: one record, and the kind says it can never be refreshed. The
    // pre-record drawer key is retired on the way, so there is exactly one answer
    // to "which credential is this".
    let record = lca_subscription::Credentials::load(cap.as_ref()).expect("the record");
    assert!(
        record.is_api_key(),
        "stored as an API key, not an OAuth login"
    );
    assert_eq!(record.access, "sk-ant-test");
    assert_eq!(record.refresh, None, "a key has nothing to refresh with");
    assert_eq!(
        stored(&cap, "api_key"),
        None,
        "and the pre-record slot is not kept beside it"
    );
    let empty = lca_protocol::LoginAnswer {
        choice: anthropic::CHOICE_API_KEY.to_string(),
        values: Default::default(),
    };
    assert!(
        anthropic::login_submit(cap.as_ref(), cap.as_ref(), &empty).is_err(),
        "an empty key is refused"
    );
}

// Verifies: gh #633 §2 - **the shadowing defect.** Log in by API key, then log in
// with the subscription: the subscription must be what the next request carries.
//
// It used to be impossible: the key was a drawer value read *before* the record,
// so `/login` with OAuth appeared to do nothing - the new credential was stored
// and never used. The row asserts the bearer the provider receives, which is the
// only place the defect was visible.
#[test]
fn logging_in_with_oauth_after_an_api_key_uses_the_oauth_credential() {
    let mock = mock_server();
    let cap = sandbox("anthropic", "shadow", &mock, anthropic::manifest_grants());
    // 1. An API-key login.
    let key = lca_protocol::LoginAnswer {
        choice: anthropic::CHOICE_API_KEY.to_string(),
        values: [("api-key".to_string(), "sk-ant-old".to_string())]
            .into_iter()
            .collect(),
    };
    anthropic::login_submit(cap.as_ref(), cap.as_ref(), &key).expect("key login");
    assert!(
        lca_subscription::Credentials::load(cap.as_ref())
            .expect("record")
            .is_api_key()
    );

    // 2. A subscription login replaces it.
    let outcome = drive_browser_login(&cap).expect("oauth login");
    assert_eq!(outcome, lca_protocol::IdentityOutcome::Ok);
    let record = lca_subscription::Credentials::load(cap.as_ref()).expect("the record");
    assert!(
        !record.is_api_key(),
        "the subscription login replaced the key's record"
    );
    assert_eq!(record.access, "mock-access");

    // 3. And the wire proves it: the bearer is the subscription token, and no
    //    OAuth beta header is missing (the identity pair rides a subscription).
    let request = lca_protocol::CompletionRequest {
        messages: vec![lca_protocol::ChatMessage {
            role: lca_protocol::MessageRole::User,
            content: vec![lca_protocol::ContentBlock::Text {
                text: "hi".to_string(),
            }],
            tool_calls: Vec::new(),
            tool_call_id: None,
            usage: None,
            extras: Default::default(),
        }],
        tools: Vec::new(),
        model: "claude-3-5-sonnet".to_string(),
        stable_prefix: 0,
        extras: Default::default(),
    };
    let mut events = Vec::new();
    anthropic::run_provider_stream(cap.as_ref(), &request, &mut |event| {
        events.push(event);
        true
    })
    .expect("the subscription turn runs");
    let sent = mock.requests_of("/v1/messages");
    assert_eq!(sent.len(), 1, "one request: {sent:?}");
    assert!(
        sent[0].contains("mock-access"),
        "the subscription token is the bearer: {}",
        sent[0]
    );
    assert!(
        !sent[0].contains("sk-ant-old"),
        "the old API key is nowhere on the wire: {}",
        sent[0]
    );
    assert!(
        sent[0].contains("oauth-2025-04-20"),
        "and the subscription identity betas ride: {}",
        sent[0]
    );
}

// Verifies: gh #633 §2 - the mirror. A key login after a subscription login
// replaces the record too, so the provider gets the key and the stale OAuth
// record cannot refresh behind it.
#[test]
fn a_key_login_replaces_an_oauth_record() {
    let mock = mock_server();
    let cap = sandbox(
        "anthropic",
        "key-after-oauth",
        &mock,
        anthropic::manifest_grants(),
    );
    lca_subscription::Credentials {
        kind: lca_subscription::CredentialKind::OAuth,
        access: "stale-oauth-access".to_string(),
        refresh: Some("stale-oauth-refresh".to_string()),
        expires_at: u64::MAX - 60,
    }
    .store(cap.as_ref())
    .expect("seed an oauth record");
    let answer = lca_protocol::LoginAnswer {
        choice: anthropic::CHOICE_API_KEY.to_string(),
        values: [("api-key".to_string(), "sk-ant-new".to_string())]
            .into_iter()
            .collect(),
    };
    anthropic::login_submit(cap.as_ref(), cap.as_ref(), &answer).expect("key login");
    let record = lca_subscription::Credentials::load(cap.as_ref()).expect("the record");
    assert!(record.is_api_key());
    assert_eq!(record.access, "sk-ant-new");
    assert!(
        record.refresh.is_none(),
        "the OAuth record's refresh token is gone with it"
    );
}
