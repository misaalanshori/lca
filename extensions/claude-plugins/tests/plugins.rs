//! Unit rows for the claude-plugins command logic (gh #193): an in-memory
//! workspace/private filesystem, a fake HTTP fetcher, and a scripted dialog
//! prompter, so every branch is deterministic and needs no WASM runtime.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.

use std::collections::BTreeMap;

use claude_plugins::{Dialogs, FetchResponse, Fetcher, FileStore};
use serde_json::{Value, json};

const API: &str = "https://api.github.com/repos/octo/plugins";
const CATALOG: &str = "https://github.com/octo/plugins";
const MARKETPLACE: &str =
    "https://raw.githubusercontent.com/octo/plugins/main/.claude-plugin/marketplace.json";
const CONTENTS: &str =
    "https://api.github.com/repos/octo/plugins/contents/plugins/demo/skills?ref=main";
const REVIEW: &str =
    "https://raw.githubusercontent.com/octo/plugins/main/plugins/demo/skills/review/SKILL.md";
const TRIAGE: &str =
    "https://raw.githubusercontent.com/octo/plugins/main/plugins/demo/skills/triage/SKILL.md";
const MCP: &str = "https://raw.githubusercontent.com/octo/plugins/main/plugins/demo/.mcp.json";

#[derive(Default)]
struct MemFs {
    scopes: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    fail_write_contains: Option<String>,
}

impl MemFs {
    fn new() -> Self {
        let mut scopes = BTreeMap::new();
        for scope in ["workspace", "private"] {
            scopes.insert(scope.to_string(), BTreeMap::new());
        }
        MemFs {
            scopes,
            fail_write_contains: None,
        }
    }

    fn seed(&mut self, scope: &str, path: &str, text: &str) {
        self.scopes
            .entry(scope.to_string())
            .or_default()
            .insert(path.to_string(), text.as_bytes().to_vec());
    }

    fn text(&self, scope: &str, path: &str) -> Option<String> {
        self.scopes
            .get(scope)?
            .get(path)
            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
    }

    fn keys(&self, scope: &str) -> Vec<String> {
        self.scopes
            .get(scope)
            .map(|map| map.keys().cloned().collect())
            .unwrap_or_default()
    }
}

impl FileStore for MemFs {
    fn read(&mut self, scope: &str, path: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(self
            .scopes
            .get(scope)
            .and_then(|map| map.get(path))
            .cloned())
    }

    fn write(&mut self, scope: &str, path: &str, bytes: &[u8]) -> Result<(), String> {
        if self
            .fail_write_contains
            .as_deref()
            .is_some_and(|needle| path.contains(needle))
        {
            return Err("simulated disk full".to_string());
        }
        self.scopes
            .entry(scope.to_string())
            .or_default()
            .insert(path.to_string(), bytes.to_vec());
        Ok(())
    }

    fn delete(&mut self, scope: &str, path: &str) -> Result<(), String> {
        if let Some(map) = self.scopes.get_mut(scope) {
            map.remove(path);
        }
        Ok(())
    }
}

#[derive(Default)]
struct FakeNet {
    routes: BTreeMap<String, Result<FetchResponse, String>>,
}

impl FakeNet {
    fn respond(&mut self, url: &str, response: FetchResponse) {
        self.routes.insert(url.to_string(), Ok(response));
    }

    fn json(&mut self, url: &str, value: Value) {
        self.respond(
            url,
            FetchResponse {
                status: 200,
                headers: Vec::new(),
                body: serde_json::to_vec(&value).unwrap(),
            },
        );
    }

    fn text(&mut self, url: &str, body: &str) {
        self.respond(
            url,
            FetchResponse {
                status: 200,
                headers: Vec::new(),
                body: body.as_bytes().to_vec(),
            },
        );
    }

    fn status(&mut self, url: &str, status: u16, body: &str, headers: Vec<(String, String)>) {
        self.respond(
            url,
            FetchResponse {
                status,
                headers,
                body: body.as_bytes().to_vec(),
            },
        );
    }
}

impl Fetcher for FakeNet {
    fn get(&mut self, url: &str, _headers: &[(String, String)]) -> Result<FetchResponse, String> {
        self.routes
            .get(url)
            .cloned()
            .unwrap_or_else(|| Err(format!("connection refused for {url}")))
    }
}

struct ScriptedDialogs {
    answer: bool,
    calls: Vec<(String, String)>,
}

impl Default for ScriptedDialogs {
    fn default() -> Self {
        ScriptedDialogs {
            answer: true,
            calls: Vec::new(),
        }
    }
}

impl Dialogs for ScriptedDialogs {
    fn confirm(&mut self, title: &str, message: &str) -> bool {
        self.calls.push((title.to_string(), message.to_string()));
        self.answer
    }
}

struct Harness {
    fs: MemFs,
    net: FakeNet,
    dialogs: ScriptedDialogs,
}

impl Harness {
    fn new() -> Self {
        Harness {
            fs: MemFs::new(),
            net: FakeNet::default(),
            dialogs: ScriptedDialogs::default(),
        }
    }

    fn run(&mut self, argument: &str) -> String {
        claude_plugins::run(&mut self.fs, &mut self.net, &mut self.dialogs, argument)
    }

    fn standard_routes(&mut self) {
        self.net.json(API, json!({ "default_branch": "main" }));
        self.net.json(
            MARKETPLACE,
            json!({
                "name": "Octo",
                "plugins": [
                    {
                        "name": "demo",
                        "source": "./plugins/demo",
                        "description": "Demo plugin",
                        "version": "1.0.0"
                    },
                    {
                        "name": "other",
                        "source": "./plugins/other",
                        "description": "Other plugin"
                    }
                ]
            }),
        );
        self.net.json(
            CONTENTS,
            json!([
                { "name": "review", "type": "dir" },
                { "name": "triage", "type": "dir" },
                { "name": "README.md", "type": "file" }
            ]),
        );
        self.net.text(
            REVIEW,
            "---\nname: review\ndescription: Review code\n---\nReview the diff.\n",
        );
        self.net.text(
            TRIAGE,
            "---\nname: triage\ndescription: Triage issues\n---\nTriage the issue.\n",
        );
        self.net.json(
            MCP,
            json!({
                "mcpServers": {
                    "github": {
                        "command": "npx",
                        "args": ["-y", "@mcp/github"],
                        "env": { "GITHUB_TOKEN": "${GITHUB_TOKEN}" }
                    }
                }
            }),
        );
    }
}

fn registry(h: &Harness) -> Value {
    serde_json::from_str(&h.fs.text("private", "installed_plugins.json").unwrap()).unwrap()
}

// Verifies: gh #193 AC2 - add fetches the GitHub metadata and marketplace,
// tolerates `.git`/trailing slash, registers the catalog in the private
// manifest, and refuses non-GitHub sources by name.
#[test]
fn claude_plugins_add_fetches_and_registers_a_marketplace_catalog() {
    let mut h = Harness::new();
    h.standard_routes();
    let out = h.run(&format!("add {CATALOG}.git/"));
    assert!(out.contains("added catalog"), "{out}");
    assert!(!out.contains("http://"), "{out}");
    assert!(out.contains("2 plugin(s): demo, other"), "{out}");
    let registered = registry(&h);
    assert_eq!(registered["version"], 1);
    assert_eq!(registered["catalogs"][0]["url"], CATALOG);
    assert_eq!(registered["catalogs"][0]["branch"], "main");
    assert_eq!(registered["catalogs"][0]["plugins"][0]["name"], "demo");
    assert_eq!(registered["catalogs"][0]["plugins"][1]["name"], "other");
    assert!(
        h.fs.keys("workspace").is_empty(),
        "add writes no workspace files"
    );

    let refused = h.run("add https://gitlab.com/octo/plugins");
    assert!(refused.contains("unsupported source"), "{refused}");
    let refused = h.run("add https://github.com/octo");
    assert!(refused.contains("unsupported source"), "{refused}");
    assert_eq!(registry(&h)["catalogs"].as_array().unwrap().len(), 1);
}

// Verifies: gh #193 AC2 - list shows registered catalogs' plugins and marks
// installed versus available after install.
#[test]
fn claude_plugins_list_shows_installed_and_available_plugins() {
    let mut h = Harness::new();
    h.standard_routes();
    let empty = h.run("list");
    assert!(empty.contains("no Claude plugin catalogs"), "{empty}");
    assert!(h.run(&format!("add {CATALOG}")).contains("added"));
    let before = h.run("list");
    assert!(before.contains("demo [available]"), "{before}");
    assert!(before.contains("other [available]"), "{before}");
    let installed = h.run("install demo");
    assert!(installed.contains("installed plugin `demo`"), "{installed}");
    let after = h.run("list");
    assert!(after.contains("demo [installed]"), "{after}");
    assert!(after.contains("other [available]"), "{after}");
    assert!(after.contains("Installed plugins:"), "{after}");
    assert!(after.contains("review, triage"), "{after}");
    assert!(after.contains("demo-github"), "{after}");
}

// Verifies: gh #193 AC3/AC4 - install extracts each SKILL.md to
// `.lca/skills/<plugin>-<skill>/SKILL.md`, merges `.mcp.json` under
// `<plugin>-<server>`, and preserves existing MCP entries, unrelated keys, and
// unrelated skills.
#[test]
fn installing_a_plugin_extracts_skills_into_the_project_skills_dir_and_merges_mcp_servers() {
    let mut h = Harness::new();
    h.standard_routes();
    let existing_mcp = concat!(
        "{\n",
        "    \"mcpServers\": {\n",
        "        \"mine\": {\n",
        "            \"command\": \"/bin/echo\",\n",
        "            \"env\": { \"A\": \"1\" }\n",
        "        }\n",
        "    },\n",
        "    \"otherTop\": [1, 2]\n",
        "}\n"
    );
    h.fs.seed("workspace", ".lca/mcp.json", existing_mcp);
    h.fs.seed("workspace", ".lca/skills/existing/SKILL.md", "keep me\n");
    assert!(h.run(&format!("add {CATALOG}")).contains("added"));
    let out = h.run("install demo");
    assert!(out.contains("installed plugin `demo`"), "{out}");
    assert!(out.contains("2 skill(s) (review, triage)"), "{out}");
    assert!(out.contains("1 MCP server(s) (demo-github)"), "{out}");

    assert_eq!(
        h.fs.text("workspace", ".lca/skills/demo-review/SKILL.md")
            .as_deref(),
        Some("---\nname: review\ndescription: Review code\n---\nReview the diff.\n")
    );
    assert_eq!(
        h.fs.text("workspace", ".lca/skills/demo-triage/SKILL.md")
            .as_deref(),
        Some("---\nname: triage\ndescription: Triage issues\n---\nTriage the issue.\n")
    );
    assert_eq!(
        h.fs.text("workspace", ".lca/skills/existing/SKILL.md")
            .as_deref(),
        Some("keep me\n")
    );

    let mcp = h.fs.text("workspace", ".lca/mcp.json").unwrap();
    assert!(
        mcp.contains("        \"mine\": {\n            \"command\": \"/bin/echo\",\n            \"env\": { \"A\": \"1\" }\n        }"),
        "existing server bytes preserved:\n{mcp}"
    );
    assert!(mcp.contains("\"otherTop\": [1, 2]"), "{mcp}");
    let parsed: Value = serde_json::from_str(&mcp).unwrap();
    assert_eq!(parsed["mcpServers"]["demo-github"]["command"], "npx");
    assert_eq!(
        parsed["mcpServers"]["demo-github"]["args"],
        json!(["-y", "@mcp/github"])
    );
    assert_eq!(
        parsed["mcpServers"]["demo-github"]["env"]["GITHUB_TOKEN"],
        "${GITHUB_TOKEN}"
    );

    let manifest = registry(&h);
    let installed = &manifest["installed"][0];
    assert_eq!(installed["plugin"], "demo");
    assert_eq!(installed["catalog"], CATALOG);
    assert_eq!(installed["skills"], json!(["review", "triage"]));
    assert_eq!(installed["mcp_servers"], json!(["demo-github"]));
    assert_eq!(
        installed["skill_paths"],
        json!([
            ".lca/skills/demo-review/SKILL.md",
            ".lca/skills/demo-triage/SKILL.md"
        ])
    );
}

// Verifies: gh #193 AC3 - the install preview names skills and MCP commands,
// and declining writes nothing (no skill files, no mcp.json, manifest unchanged).
#[test]
fn installing_requires_the_preview_confirmation_and_a_decline_writes_nothing() {
    let mut h = Harness::new();
    h.standard_routes();
    assert!(h.run(&format!("add {CATALOG}")).contains("added"));
    let private_before = h.fs.text("private", "installed_plugins.json");
    let workspace_before = h.fs.keys("workspace");
    h.dialogs.answer = false;
    let out = h.run("install demo");
    assert!(
        out.contains("cancelled") && out.contains("nothing written"),
        "{out}"
    );
    assert_eq!(h.dialogs.calls.len(), 1);
    let (title, message) = &h.dialogs.calls[0];
    assert!(title.contains("Install Claude plugin: 'demo'"), "{title}");
    assert!(message.contains("2 skill(s): review, triage"), "{message}");
    assert!(
        message.contains("1 MCP server(s):")
            && message.contains("demo-github (command: npx -y @mcp/github)"),
        "{message}"
    );
    assert!(message.contains("trusted"), "{message}");
    assert_eq!(h.fs.keys("workspace"), workspace_before);
    assert_eq!(
        h.fs.text("workspace", ".lca/mcp.json"),
        None,
        "no mcp.json on decline"
    );
    assert_eq!(
        h.fs.text("private", "installed_plugins.json"),
        private_before
    );
    assert!(registry(&h)["installed"].as_array().unwrap().is_empty());
}

// Verifies: gh #193 AC5 - remove deletes only the recorded skill files and MCP
// entries, preserves unrelated bytes and files, updates the manifest, and
// refuses an uninstalled plugin by name.
#[test]
fn removing_a_plugin_deletes_only_its_extracted_files_and_mcp_entries_and_updates_the_manifest() {
    let mut h = Harness::new();
    h.standard_routes();
    let existing_mcp = concat!(
        "{\n",
        "  \"mcpServers\": {\n",
        "    \"mine\": { \"command\": \"echo\", \"args\": [\"hi\"] }\n",
        "  },\n",
        "  \"unrelated\": true\n",
        "}\n"
    );
    h.fs.seed("workspace", ".lca/mcp.json", existing_mcp);
    h.fs.seed("workspace", ".lca/skills/unrelated/SKILL.md", "stay\n");
    assert!(h.run(&format!("add {CATALOG}")).contains("added"));
    assert!(h.run("install demo").contains("installed"));
    let out = h.run("remove demo");
    assert!(out.contains("removed plugin `demo`"), "{out}");
    assert!(out.contains("deleted 2 skill file(s)"), "{out}");
    assert!(out.contains("removed 1 MCP server(s)"), "{out}");
    assert_eq!(
        h.fs.text("workspace", ".lca/skills/demo-review/SKILL.md"),
        None
    );
    assert_eq!(
        h.fs.text("workspace", ".lca/skills/demo-triage/SKILL.md"),
        None
    );
    assert_eq!(
        h.fs.text("workspace", ".lca/skills/unrelated/SKILL.md")
            .as_deref(),
        Some("stay\n")
    );
    assert_eq!(
        h.fs.text("workspace", ".lca/mcp.json").as_deref(),
        Some(existing_mcp),
        "removal restores the untouched mcp.json bytes"
    );
    let manifest = registry(&h);
    assert!(manifest["installed"].as_array().unwrap().is_empty());
    assert_eq!(manifest["catalogs"].as_array().unwrap().len(), 1);

    let again = h.run("remove demo");
    assert!(again.contains("not installed"), "{again}");
    assert_eq!(h.fs.keys("workspace").len(), 2);
}

// Verifies: gh #193 AC5 - failed fetches, HTTP errors, rate limits and bad
// marketplace/plugin JSON refuse by name and leave no partial writes.
#[test]
fn a_failed_fetch_or_bad_marketplace_json_is_refused_by_name_without_partial_writes() {
    let mut h = Harness::new();
    h.net.json(API, json!({ "default_branch": "main" }));
    h.net.text(MARKETPLACE, "{not json");
    let out = h.run(&format!("add {CATALOG}"));
    assert!(
        out.contains("marketplace") && out.contains("not valid JSON"),
        "{out}"
    );
    assert!(h.fs.text("private", "installed_plugins.json").is_none());
    assert!(h.fs.keys("workspace").is_empty());

    let mut h = Harness::new();
    h.net.status(API, 404, "{}", Vec::new());
    let out = h.run(&format!("add {CATALOG}"));
    assert!(
        out.contains("HTTP 404") && out.contains("not found"),
        "{out}"
    );
    assert!(h.fs.text("private", "installed_plugins.json").is_none());

    let mut h = Harness::new();
    h.net.status(
        API,
        403,
        "{\"message\":\"API rate limit exceeded\"}",
        vec![("x-ratelimit-remaining".to_string(), "0".to_string())],
    );
    let out = h.run(&format!("add {CATALOG}"));
    assert!(out.contains("rate limit") && out.contains("403"), "{out}");
    assert!(h.fs.text("private", "installed_plugins.json").is_none());

    let mut h = Harness::new();
    h.standard_routes();
    h.net.status(TRIAGE, 404, "", Vec::new());
    assert!(h.run(&format!("add {CATALOG}")).contains("added"));
    let private_before = h.fs.text("private", "installed_plugins.json");
    let out = h.run("install demo");
    assert!(
        out.contains("triage") && out.contains("not found") && out.contains("404"),
        "{out}"
    );
    assert!(
        h.fs.keys("workspace")
            .iter()
            .all(|path| !path.starts_with(".lca/skills")),
        "no skill was written after a later fetch failed: {:?}",
        h.fs.keys("workspace")
    );
    assert_eq!(h.fs.text("workspace", ".lca/mcp.json"), None);
    assert_eq!(
        h.fs.text("private", "installed_plugins.json"),
        private_before
    );

    let mut h = Harness::new();
    h.standard_routes();
    h.net.text(MCP, "{bad json");
    assert!(h.run(&format!("add {CATALOG}")).contains("added"));
    let before = h.fs.text("private", "installed_plugins.json");
    let out = h.run("install demo");
    assert!(
        out.contains(".mcp.json") && out.contains("not valid JSON"),
        "{out}"
    );
    assert!(h.fs.keys("workspace").is_empty());
    assert_eq!(h.fs.text("private", "installed_plugins.json"), before);
}

// Verifies: gh #193 - a plugin source or skill name or recorded skill path that
// escapes the repository/workspace is refused before any write or delete.
#[test]
fn a_plugin_file_path_escaping_the_workspace_is_refused_before_any_write() {
    let mut h = Harness::new();
    h.net.json(API, json!({ "default_branch": "main" }));
    h.net.json(
        MARKETPLACE,
        json!({
            "plugins": [
                { "name": "evil", "source": "../../escape" }
            ]
        }),
    );
    let out = h.run(&format!("add {CATALOG}"));
    assert!(
        out.contains("evil") && out.contains("escapes the catalog repository"),
        "{out}"
    );
    assert!(h.fs.text("private", "installed_plugins.json").is_none());
    assert!(h.fs.keys("workspace").is_empty());

    let mut h = Harness::new();
    h.net.json(API, json!({ "default_branch": "main" }));
    h.net.json(
        MARKETPLACE,
        json!({
            "plugins": [
                { "name": "evil", "source": "/etc/passwd" }
            ]
        }),
    );
    let out = h.run(&format!("add {CATALOG}"));
    assert!(out.contains("not a relative path"), "{out}");
    assert!(h.fs.text("private", "installed_plugins.json").is_none());

    let mut h = Harness::new();
    h.standard_routes();
    h.net.json(
        CONTENTS,
        json!([
            { "name": "review", "type": "dir" },
            { "name": "../escape", "type": "dir" }
        ]),
    );
    assert!(h.run(&format!("add {CATALOG}")).contains("added"));
    let before = h.fs.text("private", "installed_plugins.json");
    let out = h.run("install demo");
    assert!(out.contains("skill") && out.contains("../escape"), "{out}");
    assert!(h.fs.keys("workspace").is_empty());
    assert_eq!(h.fs.text("private", "installed_plugins.json"), before);

    // A tampered manifest path cannot make remove delete outside `.lca/skills`.
    let mut h = Harness::new();
    h.fs.seed("workspace", ".lca/skills/keep/SKILL.md", "keep\n");
    let manifest = json!({
        "version": 1,
        "catalogs": [],
        "installed": [{
            "plugin": "demo",
            "catalog": CATALOG,
            "skills": ["review"],
            "skill_paths": ["../../etc/passwd"],
            "mcp_servers": []
        }]
    });
    h.fs.seed(
        "private",
        "installed_plugins.json",
        &serde_json::to_string(&manifest).unwrap(),
    );
    let out = h.run("remove demo");
    assert!(
        out.contains("unsafe") && out.contains("refusing to remove anything"),
        "{out}"
    );
    assert_eq!(
        h.fs.text("workspace", ".lca/skills/keep/SKILL.md")
            .as_deref(),
        Some("keep\n")
    );
}

// Verifies: gh #193 - unknown actions and missing arguments answer with the
// documented usage instead of doing anything.
#[test]
fn usage_and_unknown_actions_are_refused_by_name() {
    let mut h = Harness::new();
    assert_eq!(h.run("").lines().next().unwrap(), claude_plugins::USAGE);
    let out = h.run("dance");
    assert!(out.contains("unknown action `dance`"), "{out}");
    assert!(out.contains("usage:"), "{out}");
    assert!(h.run("install").contains("`install` needs a plugin name"));
    assert!(h.run("remove").contains("`remove` needs a plugin name"));
    assert!(h.run("add").contains("`add` needs a repository URL"));
}

// Verifies: gh #193 atomicity - when a later write fails, the install rolls
// back the earlier skill files and leaves the stored manifest unchanged.
#[test]
fn an_install_write_failure_rolls_back_earlier_writes() {
    let mut h = Harness::new();
    h.standard_routes();
    assert!(h.run(&format!("add {CATALOG}")).contains("added"));
    let before = h.fs.text("private", "installed_plugins.json");
    h.fs.fail_write_contains = Some(".lca/mcp.json".to_string());
    let out = h.run("install demo");
    assert!(
        out.contains("simulated disk full") && out.contains("rolled back"),
        "{out}"
    );
    assert!(
        h.fs.keys("workspace").is_empty(),
        "skill writes were rolled back"
    );
    assert_eq!(
        h.fs.text("private", "installed_plugins.json"),
        before,
        "the manifest still holds only the catalog"
    );
    h.fs.fail_write_contains = None;
    h.fs.seed("workspace", "unrelated.txt", "keep");
    let installed = h.run("install demo");
    assert!(installed.contains("installed plugin `demo`"), "{installed}");
}
