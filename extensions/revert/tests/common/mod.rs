//! Shared test doubles for the revert extension rows (gh #224, gh #728):
//! an in-memory workspace/private filesystem and a scripted dialog prompter,
//! moved out of `revert.rs` so the cross-crate regression rows drive the same
//! store and command code.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // test code: a panic here is a failed assertion.
#![allow(dead_code)] // shared across revert.rs and the cross-crate regression rows.

use std::collections::BTreeMap;
use std::sync::Mutex;

use revert::commands::{Answer, Question, RevertDialogs};
use revert::store::{RevertFs, Stat};

#[derive(Debug, Clone)]
pub enum Node {
    Dir,
    File(Vec<u8>),
}

#[derive(Default)]
struct MemState {
    scopes: BTreeMap<String, BTreeMap<String, Node>>,
}

pub struct MemFs {
    state: Mutex<MemState>,
}

impl MemFs {
    pub fn new() -> MemFs {
        let mut scopes = BTreeMap::new();
        for scope in ["workspace", "private"] {
            let mut root = BTreeMap::new();
            root.insert(String::new(), Node::Dir);
            scopes.insert(scope.to_string(), root);
        }
        MemFs {
            state: Mutex::new(MemState { scopes }),
        }
    }

    pub fn ws(&self, path: &str, bytes: &str) {
        self.ws_bytes(path, bytes.as_bytes());
    }

    pub fn ws_bytes(&self, path: &str, bytes: &[u8]) {
        let mut state = self.state.lock().unwrap();
        let scope = state.scopes.get_mut("workspace").unwrap();
        ensure_parents(scope, path);
        scope.insert(path.to_string(), Node::File(bytes.to_vec()));
    }

    pub fn dir_ws(&self, path: &str) {
        let mut state = self.state.lock().unwrap();
        let scope = state.scopes.get_mut("workspace").unwrap();
        ensure_parents(scope, path);
        scope.insert(normalize(path), Node::Dir);
    }

    pub fn remove_ws(&self, path: &str) {
        let mut state = self.state.lock().unwrap();
        state.scopes.get_mut("workspace").unwrap().remove(path);
    }

    pub fn ws_text(&self, path: &str) -> Option<String> {
        let state = self.state.lock().unwrap();
        match state.scopes.get("workspace")?.get(path)? {
            Node::File(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
            Node::Dir => None,
        }
    }

    pub fn ws_exists(&self, path: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .scopes
            .get("workspace")
            .unwrap()
            .contains_key(path)
    }

    pub fn private_files(&self) -> Vec<String> {
        let state = self.state.lock().unwrap();
        state
            .scopes
            .get("private")
            .unwrap()
            .iter()
            .filter(|(_, node)| matches!(node, Node::File(_)))
            .map(|(path, _)| path.clone())
            .collect()
    }
}

fn ensure_parents(scope: &mut BTreeMap<String, Node>, path: &str) {
    let mut prefix = String::new();
    let parts: Vec<&str> = path.split('/').collect();
    for part in &parts[..parts.len().saturating_sub(1)] {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(part);
        scope.entry(prefix.clone()).or_insert(Node::Dir);
    }
}

fn normalize(path: &str) -> String {
    let trimmed = path.trim_start_matches("./");
    if trimmed == "." {
        String::new()
    } else {
        trimmed.to_string()
    }
}

impl RevertFs for MemFs {
    fn read(&self, scope: &str, path: &str) -> Result<Option<Vec<u8>>, String> {
        let state = self.state.lock().unwrap();
        let map = state
            .scopes
            .get(scope)
            .ok_or_else(|| format!("unknown scope {scope}"))?;
        match map.get(&normalize(path)) {
            Some(Node::File(bytes)) => Ok(Some(bytes.clone())),
            Some(Node::Dir) => Err(format!("`{path}` is a directory")),
            None => Ok(None),
        }
    }

    fn write(&self, scope: &str, path: &str, bytes: &[u8]) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let map = state
            .scopes
            .get_mut(scope)
            .ok_or_else(|| format!("unknown scope {scope}"))?;
        let key = normalize(path);
        ensure_parents(map, &key);
        map.insert(key, Node::File(bytes.to_vec()));
        Ok(())
    }

    fn delete(&self, scope: &str, path: &str) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let map = state
            .scopes
            .get_mut(scope)
            .ok_or_else(|| format!("unknown scope {scope}"))?;
        map.remove(&normalize(path));
        Ok(())
    }

    fn list(&self, scope: &str, path: &str) -> Result<Vec<String>, String> {
        let state = self.state.lock().unwrap();
        let map = state
            .scopes
            .get(scope)
            .ok_or_else(|| format!("unknown scope {scope}"))?;
        let dir = normalize(path);
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        let mut names = Vec::new();
        for key in map.keys() {
            if key.is_empty() || !key.starts_with(&prefix) {
                continue;
            }
            let rest = &key[prefix.len()..];
            if rest.is_empty() {
                continue;
            }
            let name = rest.split('/').next().unwrap_or("");
            if !names.iter().any(|existing: &String| existing == name) {
                names.push(name.to_string());
            }
        }
        names.sort();
        Ok(names)
    }

    fn stat(&self, scope: &str, path: &str) -> Result<Option<Stat>, String> {
        let state = self.state.lock().unwrap();
        let map = state
            .scopes
            .get(scope)
            .ok_or_else(|| format!("unknown scope {scope}"))?;
        match map.get(&normalize(path)) {
            Some(Node::Dir) => Ok(Some(Stat {
                is_dir: true,
                len: 0,
            })),
            Some(Node::File(bytes)) => Ok(Some(Stat {
                is_dir: false,
                len: bytes.len() as u64,
            })),
            None => Ok(None),
        }
    }
}

#[derive(Default)]
pub struct ScriptDialogs {
    pub select_choice: Option<String>,
    pub select_options: Vec<String>,
    pub select_calls: usize,
    pub answers: Option<Vec<Answer>>,
    pub questions: Vec<Question>,
}

impl RevertDialogs for ScriptDialogs {
    fn select(&mut self, _title: &str, options: &[String]) -> Result<Option<String>, String> {
        self.select_calls += 1;
        self.select_options = options.to_vec();
        Ok(self.select_choice.clone())
    }

    fn questionnaire(
        &mut self,
        _title: &str,
        questions: &[Question],
    ) -> Result<Option<Vec<Answer>>, String> {
        self.questions = questions.to_vec();
        Ok(self.answers.clone())
    }
}
