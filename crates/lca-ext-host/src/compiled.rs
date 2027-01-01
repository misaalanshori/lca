//! A compiled copy of one installed extension, kept per digest and runtime
//! compatibility hash (gh #770, ADR-0001).
//!
//! # Safety
//!
//! Deserializing a compiled component is `unsafe` in Wasmtime because forged
//! bytes could run arbitrary code and a mapped file must not change. Only
//! [`deserialize_component`] carries the allowance: the file was produced by
//! `Component::serialize` in this program, sits in a folder only the user can
//! write, matches the SHA-256 in its own name, and is only ever replaced by a
//! rename. The hash finds damage, not an attacker; someone who can write that
//! folder can already replace the grants file or the `lca` program itself.

use super::*;
use sha2::{Digest, Sha256};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use wasmtime::component::Component;

/// Where one extension keeps its compiled copy, and what it was made from.
pub struct CompiledCopy {
    dir: PathBuf,
    digest: String,
}

impl CompiledCopy {
    /// The copy owned by `dir` for the component whose content digest is
    /// `digest` (`sha256:<hex>`).
    #[must_use]
    pub fn new(dir: impl Into<PathBuf>, digest: impl Into<String>) -> CompiledCopy {
        CompiledCopy {
            dir: dir.into(),
            digest: digest.into(),
        }
    }

    /// The compatibility key: the first 16 hex digits of SHA-256 over the
    /// component's digest, a zero byte, and the hash of Wasmtime's
    /// `precompile_compatibility_hash` (version, CPU features, engine
    /// settings including fuel and epochs).
    fn key(&self, engine: &Engine) -> String {
        let mut hasher = DefaultHasher::new();
        engine.precompile_compatibility_hash().hash(&mut hasher);
        let compat = hasher.finish();
        let mut sha = Sha256::new();
        sha.update(self.digest.as_bytes());
        sha.update([0u8]);
        sha.update(compat.to_le_bytes());
        format!("{:x}", sha.finalize()).chars().take(16).collect()
    }

    /// The first valid copy for this key in the folder, if any.
    fn find(&self, key: &str) -> Option<(PathBuf, String)> {
        let prefix = format!("{key}-");
        for entry in std::fs::read_dir(&self.dir).ok()?.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(rest) = name.strip_prefix(&prefix) else {
                continue;
            };
            let Some(sum) = rest.strip_suffix(".bin") else {
                continue;
            };
            return Some((entry.path(), sum.to_string()));
        }
        None
    }

    /// The copy for this engine, when there is a good one.
    pub(crate) fn load(&self, engine: &Engine) -> Option<Component> {
        let key = self.key(engine);
        let (path, expected_sum) = self.find(&key)?;
        let bytes = std::fs::read(&path).ok()?;
        if hex_sha256(&bytes) != expected_sum {
            return None;
        }
        deserialize_component(engine, &path, &bytes).ok()
    }

    /// Keep `component`. Failures are reported to the debug log only.
    pub(crate) fn save(&self, engine: &Engine, component: &Component) {
        if let Err(err) = self.try_save(engine, component) {
            lca_debug::wasm::event("compiled.save", &format!("error={err}"));
        }
    }

    fn try_save(&self, engine: &Engine, component: &Component) -> std::io::Result<()> {
        let bytes = component
            .serialize()
            .map_err(|err| std::io::Error::other(err.to_string()))?;
        let key = self.key(engine);
        let sum = hex_sha256(&bytes);
        lca_permissions::ensure_private_dir(&self.dir)?;
        let path = self.dir.join(format!("{key}-{sum}.bin"));
        lca_permissions::replace_private(&path, &bytes)?;
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let other = entry.path();
                if other != path && other.extension().and_then(|ext| ext.to_str()) == Some("bin") {
                    let _ = std::fs::remove_file(other);
                }
            }
        }
        Ok(())
    }
}

/// The SHA-256 of `bytes` as lowercase hex.
fn hex_sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// Load a verified compiled copy with Wasmtime.
///
/// On Unix it is mapped (`deserialize_file`); on Windows the bytes are
/// deserialized (`deserialize`) because a mapped file cannot be replaced while
/// another LCA runs, and `lca ext update` must not fail for that reason.
#[allow(unsafe_code)]
fn deserialize_component(
    engine: &Engine,
    path: &Path,
    bytes: &[u8],
) -> Result<Component, wasmtime::Error> {
    #[cfg(not(windows))]
    {
        let _ = bytes;
        // SAFETY: this file came from `Component::serialize` in this program,
        // sits in a folder only the user can write, matches the SHA-256 in its
        // name, and is only ever replaced by a rename.
        unsafe { Component::deserialize_file(engine, path) }
    }
    #[cfg(windows)]
    {
        let _ = path;
        // SAFETY: these bytes came from `Component::serialize` in this program,
        // sit in a folder only the user can write, and match the SHA-256 in
        // the file's name.
        unsafe { Component::deserialize(engine, bytes) }
    }
}

/// Compile `wasm`, counting the compilation for the saved-copy row (gh #770).
pub(crate) fn compile_component(engine: &Engine, wasm: &[u8]) -> Result<Component, LoadError> {
    COMPILE_COUNT.fetch_add(1, Ordering::SeqCst);
    Component::new(engine, wasm).map_err(LoadError::link)
}

/// Compile an installed component now and keep its compiled copy (gh #770):
/// the first start after an install then loads the copy instead of compiling.
///
/// # Errors
///
/// [`LoadError`] when the engine setup or the component compilation fails; the
/// caller reports it as a warning because the next start compiles anyway.
pub fn prepare(wasm: &[u8], copy: &CompiledCopy) -> Result<(), LoadError> {
    let engine = build_engine()?;
    let component = compile_component(&engine, wasm)?;
    copy.save(&engine, &component);
    Ok(())
}

#[cfg(test)]
mod tests {
    //! Unit rows for the saved copy (gh #770). They use the conformance
    //! fixture and the real engine builder.

    use super::*;
    use lca_permissions::{Decision, ProposalDiff};
    use std::time::Duration;

    const FIXTURE: &[u8] =
        include_bytes!("../../../extensions/conformance/fixtures/tool-world.wasm");
    const MANIFEST: &str = include_str!("../../../extensions/conformance/extension.toml");

    fn scratch(tag: &str) -> PathBuf {
        let root = lca_testkit::scratch_path(&format!("lca-compiled-{tag}"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        root
    }

    fn env(root: &Path) -> Arc<HostEnvironment> {
        for dir in ["workspace", "private", "config", "data", "tmp"] {
            std::fs::create_dir_all(root.join(dir)).expect("mkdir");
        }
        struct Allow;
        impl PermissionPrompt for Allow {
            fn ask(&mut self, _action: &lca_permissions::Action) -> Decision {
                Decision::Always
            }
            fn review_proposals(&mut self, _diff: &ProposalDiff) -> bool {
                false
            }
        }
        Arc::new(HostEnvironment {
            roots: ScopeRoots {
                workspace: root.join("workspace"),
                private: root.join("private"),
                home_config: root.join("config"),
                temp: root.join("tmp"),
                state_dir: root.join("data"),
            },
            prompt: Arc::new(Mutex::new(Allow)),
            grant_store: Arc::new(Mutex::new(
                GrantStore::open(&root.join("grants.json")).expect("grant store"),
            )),
            project: root.join("workspace"),
            proposals: None,
            dialogs: lca_permissions::SharedDialogs::default(),
        })
    }

    fn limits() -> ExtensionLimits {
        ExtensionLimits {
            memory_bytes: 64 * 1024 * 1024,
            fuel_per_call: 100_000_000,
            log_limit_bytes: 4096,
            cancel_grace: Duration::ZERO,
            on_crash: OnCrash::Disable,
            exclusive: false,
        }
    }

    // Verifies: gh #769 - a prior refused memory growth does not turn fuel
    // exhaustion or a cancel into a memory crash.
    #[test]
    fn fuel_and_cancel_stay_non_crashing_after_a_refused_memory_growth() {
        let root = scratch("memory-flag");
        let mut host = ExtHost::new(limits(), env(&root));
        let extension = host.load(FIXTURE, MANIFEST).expect("loads");
        for trap in [wasmtime::Trap::OutOfFuel, wasmtime::Trap::Interrupt] {
            let err = wasmtime::Error::new(trap);
            let outcome = extension.inner.classify(err, true);
            match trap {
                wasmtime::Trap::OutOfFuel => assert!(
                    matches!(outcome, CallError::FuelExhausted),
                    "{outcome:?}"
                ),
                wasmtime::Trap::Interrupt => {
                    assert!(matches!(outcome, CallError::Cancelled), "{outcome:?}")
                }
                _ => unreachable!(),
            }
            assert!(
                extension.is_enabled(),
                "{trap:?} does not disable the extension"
            );
        }
    }

    // Verifies: FR-EXT-15, gh #770 - a saved copy loads and answers exactly like the
    // original: the same tool list and the same tool answer.
    #[test]
    fn a_saved_copy_loads_and_answers_like_the_original() {
        let root = scratch("answers");
        let dir = root.join("compiled");
        let copy = CompiledCopy::new(&dir, "sha256:conformance-fixture");
        let mut host = ExtHost::new(limits(), env(&root));
        let original = host.load(FIXTURE, MANIFEST).expect("original loads");
        prepare(FIXTURE, &copy).expect("prepares the copy");
        let saved = host
            .load_installed(FIXTURE, MANIFEST, &copy)
            .expect("saved copy loads");
        let call = lca_protocol::ToolCall {
            call_id: "c1".to_string(),
            name: "conformance".to_string(),
            arguments: r#"{"mode":"ok"}"#.to_string(),
            parent_call_id: None,
        };
        let a = original.execute(&call).expect("original answers");
        let b = saved.execute(&call).expect("saved answers");
        assert_eq!(a.content, b.content, "the same answer");
        assert_eq!(
            original.schema().expect("schema").name,
            saved.schema().expect("schema").name,
            "the same tool list"
        );
    }

    // Verifies: gh #770 - a damaged copy (cut short, flipped byte, empty) is
    // ignored and the next prepare replaces it with a valid one.
    #[test]
    fn a_damaged_copy_is_ignored_and_replaced() {
        let root = scratch("damaged");
        let dir = root.join("compiled");
        let copy = CompiledCopy::new(&dir, "sha256:damaged");
        prepare(FIXTURE, &copy).expect("prepares");
        let engine = build_engine().expect("build the engine");
        let path = copy
            .find(&copy.key(&engine))
            .expect("the saved file exists")
            .0;
        let original = std::fs::read(&path).expect("read copy");
        let damages: Vec<Vec<u8>> = vec![
            original[..original.len() / 2].to_vec(),
            {
                let mut flipped = original.clone();
                flipped[0] ^= 0xff;
                flipped
            },
            Vec::new(),
        ];
        for damaged in damages {
            std::fs::write(&path, &damaged).expect("damage");
            assert!(copy.load(&engine).is_none(), "a damaged copy must not load");
            prepare(FIXTURE, &copy).expect("re-prepares");
            assert!(
                copy.load(&engine).is_some(),
                "the re-saved copy loads again"
            );
        }
    }

    // Verifies: gh #770 - a copy made by an engine with other settings (no
    // fuel) is not found by this engine.
    #[test]
    fn a_copy_for_other_engine_settings_is_not_found() {
        let root = scratch("other-engine");
        let copy = CompiledCopy::new(root.join("compiled"), "sha256:other-engine");
        prepare(FIXTURE, &copy).expect("prepares with fuel on");
        let engine = build_engine().expect("fuel engine");
        assert!(copy.load(&engine).is_some(), "the matching engine finds it");
        let mut config = wasmtime::Config::new();
        config.wasm_component_model(true);
        config.consume_fuel(false);
        config.epoch_interruption(true);
        let other = Engine::new(&config).expect("other engine");
        assert!(
            copy.load(&other).is_none(),
            "a different engine compatibility hash misses"
        );
    }

    // Verifies: gh #770 - saving keeps only the newest copy and the folder and
    // file are owner-only on Unix.
    #[test]
    fn saving_keeps_only_the_newest_copy() {
        let root = scratch("newest");
        let dir = root.join("compiled");
        let first = CompiledCopy::new(&dir, "sha256:first");
        let second = CompiledCopy::new(&dir, "sha256:second");
        prepare(FIXTURE, &first).expect("first prepares");
        prepare(FIXTURE, &second).expect("second prepares");
        let bins: Vec<_> = std::fs::read_dir(&dir)
            .expect("read dir")
            .flatten()
            .filter(|entry| entry.path().extension().and_then(|e| e.to_str()) == Some("bin"))
            .collect();
        assert_eq!(bins.len(), 1, "only the newest copy remains");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let dir_mode = std::fs::metadata(&dir).expect("dir").permissions().mode() & 0o777;
            let file_mode = std::fs::metadata(bins[0].path())
                .expect("file")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700, "the compiled folder is owner-only");
            assert_eq!(file_mode, 0o600, "the compiled file is owner-only");
        }
    }
}
