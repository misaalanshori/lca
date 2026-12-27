//! Extension catalogs (#227): the in-repo first-party catalog plus
//! user-configured custom catalogs, merged with provenance and
//! filtered by the host ABI window. Split from `lib.rs` for the
//! workspace file ceiling (gate 11). Fetch honors a TTL cache on
//! disk; offline falls back to cache, never crashes the hub.

use super::channel::{Channel, product_version, version_triple};
use super::{Error, http};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The catalog format this host reads (`[version] format`).
pub const CATALOG_FORMAT: u32 = 1;

/// Catalog cache time-to-live (#227: user-initiated fetch, no
/// background telemetry; an hour-old copy is fresh enough).
pub const CATALOG_TTL: Duration = Duration::from_secs(3600);

/// One catalog entry: what the hub lists and installs from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEntry {
    /// Extension name (matches the manifest's).
    pub name: String,
    /// Release version.
    pub version: String,
    /// The ABI line.
    pub abi: String,
    /// `provider`, `compaction`, `bridge`, `context-transform`, ...
    pub category: String,
    /// One-line description.
    pub description: String,
    /// Where the component comes from (`ghcr.io/...` or `https://`).
    pub oci_ref: String,
    /// Capability names (`net`, `credentials`, ...).
    pub capabilities: Vec<String>,
    /// The first host version that may show this row (`0.8.0`); `None` means
    /// every host.
    pub min_host: Option<String>,
}

/// Where an entry was discovered: the official catalog or a named
/// custom one. Provenance rides every merged row to the hub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogSource {
    /// Stable id (`official`, or the user's configured id).
    pub id: String,
    /// Display name (`Official (misaalanshori/lca)`, ...).
    pub name: String,
    /// The catalog URL. `None` is the in-repo official catalog,
    /// which the binary reads from its own tree. (Officialness is
    /// the source id, not URL absence — gh #256.)
    pub url: Option<String>,
}

/// The official first-party source: `extensions/catalog-next.toml`.
pub fn official_source() -> CatalogSource {
    CatalogSource {
        id: "official".to_string(),
        name: "Official (misaalanshori/lca)".to_string(),
        url: None,
    }
}

/// Parse one catalog document: format check first, then entries.
/// Unknown keys ride along ignored; a missing or mistyped field
/// refuses the file, never half-loads it.
pub fn parse_catalog(text: &str) -> Result<Vec<CatalogEntry>, Error> {
    let value: toml::Value = text
        .parse()
        .map_err(|err| Error::Invalid(format!("catalog does not parse: {err}")))?;
    let format = value
        .get("version")
        .and_then(|version| version.get("format"))
        .and_then(|format| format.as_integer())
        .ok_or_else(|| Error::Invalid("catalog lacks [version] format".to_string()))?;
    if format as u32 != CATALOG_FORMAT {
        return Err(Error::Invalid(format!(
            "catalog format {format} is not {CATALOG_FORMAT}"
        )));
    }
    let empty = Vec::new();
    let raw = value
        .get("extension")
        .and_then(|entries| entries.as_array())
        .unwrap_or(&empty);
    let mut entries = Vec::new();
    for entry in raw {
        entries.push(CatalogEntry {
            name: required_str(entry, "name")?,
            version: required_str(entry, "version")?,
            abi: required_str(entry, "abi")?,
            category: required_str(entry, "category")?,
            description: required_str(entry, "description")?,
            oci_ref: required_str(entry, "oci_ref")?,
            capabilities: entry
                .get("capabilities")
                .and_then(|list| list.as_array())
                .map(|list| {
                    list.iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            min_host: match entry.get("min_host") {
                None => None,
                Some(value) => match value.as_str() {
                    Some(text) if version_triple(text).is_some() => Some(text.to_string()),
                    _ => {
                        return Err(Error::Invalid(
                            "catalog entry `min_host` must be a version such as 0.8.0".to_string(),
                        ));
                    }
                },
            },
        });
    }
    // Gh #258: the parse (entry count, never catalog text).
    lca_debug::emit(
        lca_debug::Domain::Registry,
        "catalog.parse",
        &format!("entries={}", entries.len()),
    );
    Ok(entries)
}

/// Merge catalogs preserving source order: official entries first,
/// then each custom catalog's, every row carrying its provenance. A
/// name present in several catalogs lists once per source, so the
/// hub can show both and the user picks knowingly.
pub fn merge_catalogs(sources: &[(CatalogSource, Vec<CatalogEntry>)]) -> Vec<MergedEntry> {
    let mut merged = Vec::new();
    for (source, entries) in sources {
        for entry in entries {
            merged.push(MergedEntry {
                entry: entry.clone(),
                source_id: source.id.clone(),
                source_name: source.name.clone(),
                source_url: source.url.clone(),
                // Gh #256: officialness is the stable source id. The
                // runtime official source carries a fetch URL (the
                // binary never bakes the catalog in), so URL absence
                // misclassified every official row as third-party.
                official: source.id == "official",
            });
        }
    }
    merged
}

/// One merged row: the entry plus where it was discovered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergedEntry {
    /// The catalog entry.
    pub entry: CatalogEntry,
    /// Its catalog's stable id.
    pub source_id: String,
    /// Its catalog's display name.
    pub source_name: String,
    /// Its catalog document URL (`None` for the in-repo official
    /// catalog, which has no URL to fetch).
    pub source_url: Option<String>,
    /// True for the in-repo official catalog.
    pub official: bool,
}

/// Keep entries the host can load: the ABI window rule both the
/// manifest check and this filter answer through
/// (`lca_ext_abi::abi_in_window`).
pub fn abi_supported(entry: &CatalogEntry) -> bool {
    lca_ext_abi::abi_in_window(&entry.abi)
}

/// Read a cached catalog copy: `Some((entries, fresh))`, `None` when
/// absent or unparseable. Freshness is file age against
/// [`CATALOG_TTL`]; a stale copy still parses (the fetch path
/// refreshes it), so callers distinguish rather than fail.
pub fn read_cache(path: &Path) -> Option<(Vec<CatalogEntry>, bool)> {
    let text = std::fs::read_to_string(path).ok()?;
    let entries = parse_catalog(&text).ok()?;
    let age = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok());
    Some((entries, age.is_some_and(cache_fresh)))
}

/// Whether a cache age is still fresh: under [`CATALOG_TTL`].
/// The comparison the hub trusts; `read_cache` feeds it file age.
/// Split out so tests pin the boundary without touching the clock.
pub fn cache_fresh(age: Duration) -> bool {
    age < CATALOG_TTL
}

/// Write a fetched catalog copy for the TTL cache, **atomically** (gh #631).
///
/// The bytes are staged in a unique temp file beside the destination and
/// published with one rename, so a reader - `read_cache`, the hub, a second
/// `lca update --models` - sees either the previous complete document or the new
/// one. A half-written file is not a stale cache: `parse_catalog` refuses it, so
/// one interruption would cost the whole catalog for the session.
///
/// The temp name is unique because two refreshes can race; a shared name would
/// let their bytes interleave into a document neither of them wrote. A failed
/// publish removes the temp and leaves the previous document in place.
pub fn write_cache(path: &Path, text: &str) -> Result<(), Error> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!("tmp-{}", super::next_seq()));
    let published = std::fs::write(&temp, text).and_then(|()| std::fs::rename(&temp, path));
    if let Err(err) = published {
        let _ = std::fs::remove_file(&temp);
        return Err(err.into());
    }
    Ok(())
}

/// Fetch one catalog document: the TTL cache first (unless forced),
/// else HTTPS, caching what lands. Offline with a stale copy serves
/// the copy; offline with nothing is an error the hub reports as
/// offline guidance, never a crash.
pub async fn fetch_catalog(
    source: &CatalogSource,
    cache_path: &Path,
    force_refresh: bool,
) -> Result<Vec<CatalogEntry>, Error> {
    if !force_refresh && let Some((entries, true)) = read_cache(cache_path) {
        return Ok(entries);
    }
    let Some(url) = source.url.as_deref() else {
        // The official catalog ships in-repo; without it there is
        // nothing to fetch (a source build reads the tree directly).
        return read_cache(cache_path)
            .map(|(entries, _)| entries)
            .ok_or_else(|| Error::Invalid("official catalog is unavailable".to_string()));
    };
    match http::plain_get(url).await {
        Ok(bytes) => {
            let text = String::from_utf8(bytes)
                .map_err(|err| Error::Invalid(format!("catalog is not UTF-8: {err}")))?;
            let entries = parse_catalog(&text)?;
            let _ = write_cache(cache_path, &text);
            Ok(entries)
        }
        Err(err) => read_cache(cache_path)
            .map(|(entries, _)| entries)
            .ok_or(err),
    }
}

/// Whether a catalog id is usable as a cache-file name (gh #348).
///
/// The id comes from `[[extensions.catalogs]]`, which a *trusted* project
/// file can set (FR-PERM-9 gates the file, not this field), and it is
/// joined straight onto the cache directory. A charset rule is the right
/// shape rather than a blocklist of `..`/`/`/`\`: those characters simply
/// are not in the vocabulary, so no encoding trick reaches the path
/// builder. Non-empty, ASCII alphanumerics plus `-` and `_` - the same
/// shape extension and session ids already use.
///
/// `lca-config` enforces the identical rule at parse time (it cannot
/// depend on this crate), and a regression row pins the two together.
pub fn is_valid_catalog_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// What a rejected catalog id should say: the id, the rule, and what to
/// change. One copy so the config-time and cache-time refusals agree.
pub(crate) fn catalog_id_rule() -> &'static str {
    "a catalog id may use only ASCII letters, digits, `-`, and `_`"
}

/// Whether this build is new enough for the entry (gh #745).
///
/// An unstable build carries the number of the last release but newer code,
/// and a prerelease such as `0.8.0-rc.1` has everything its release has.
#[must_use]
pub fn host_supported(entry: &CatalogEntry, product_version: &str) -> bool {
    let Some(min) = entry.min_host.as_deref() else {
        return true;
    };
    if Channel::from_product_version(product_version) == Channel::Unstable {
        return true;
    }
    let host = product_version.split('-').next().and_then(version_triple);
    host.zip(version_triple(min))
        .is_some_and(|(host, min)| host >= min)
}

/// The cache file for one catalog under a data directory
/// (`~/.lca/catalogs/<id>.toml`).
///
/// Fails on an id outside [`is_valid_catalog_id`]'s vocabulary rather than
/// joining it (gh #348): the id is untrusted input from a configuration
/// file, and an unvalidated join let `id = "../../cron.d/x"` write
/// attacker-chosen bytes outside the cache directory on refresh.
pub fn cache_path(data_dir: &Path, id: &str) -> Result<PathBuf, Error> {
    if !is_valid_catalog_id(id) {
        return Err(Error::Invalid(format!(
            "invalid catalog id `{id}`: {}",
            catalog_id_rule()
        )));
    }
    Ok(data_dir.join("catalogs").join(format!("{id}.toml")))
}

/// The cache file for a catalog source (gh #745): the official list is
/// versioned per release (or `official-next.toml` on the unstable channel), so
/// a release never shows for up to an hour what another build stored. Custom
/// ids keep their one cache file.
pub fn source_cache_path(data_dir: &Path, source: &CatalogSource) -> Result<PathBuf, Error> {
    source_cache_path_for(data_dir, source, product_version())
}

fn source_cache_path_for(
    data_dir: &Path,
    source: &CatalogSource,
    product_version: &str,
) -> Result<PathBuf, Error> {
    if source.id != "official" {
        return cache_path(data_dir, &source.id);
    }
    let file = match Channel::from_product_version(product_version) {
        Channel::Unstable => "official-next.toml".to_string(),
        Channel::Release => format!("official-{}.toml", product_version.replace('.', "-")),
    };
    Ok(data_dir.join("catalogs").join(file))
}

fn required_str(entry: &toml::Value, key: &str) -> Result<String, Error> {
    entry
        .get(key)
        .and_then(|value| value.as_str())
        .map(str::to_string)
        .ok_or_else(|| Error::Invalid(format!("catalog entry lacks `{key}`")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str) -> CatalogEntry {
        CatalogEntry {
            name: name.to_string(),
            version: "1.0.0".to_string(),
            abi: "0.6".to_string(),
            category: "provider".to_string(),
            description: format!("{name} does things."),
            oci_ref: format!("ghcr.io/example/{name}:abi-0.6"),
            capabilities: Vec::new(),
            min_host: None,
        }
    }

    /// The traversal shapes a hostile `id` can take (gh #348).
    const HOSTILE_IDS: &[&str] = &[
        "..",
        "../..",
        "../../cron.d/malicious",
        "../escape",
        "a/../../b",
        "sub/dir",
        "/absolute",
        "\\windows\\path",
        "a\\b",
        "with space",
        "nul\0byte",
        "dots.in.name",
        "tilde~",
        "colon:443",
        "*",
        "%2e%2e",
        "ünicode",
    ];

    // Verifies: gh #348 - the charset rule rejects every traversal and
    // separators shape. Each of these, joined, used to land outside
    // `catalogs/`.
    #[test]
    fn hostile_catalog_ids_are_refused() {
        for id in HOSTILE_IDS {
            assert!(!is_valid_catalog_id(id), "`{id}` must be refused");
        }
    }

    // Verifies: gh #348 - legitimate ids keep working (no existing
    // catalog bricks): single words, hyphens, underscores, digits, and
    // the official id itself all pass.
    #[test]
    fn legitimate_catalog_ids_are_accepted() {
        for id in [
            "official",
            "acme",
            "acme-corp",
            "acme_corp",
            "acme2",
            "A-Z_09",
            "0",
        ] {
            assert!(is_valid_catalog_id(id), "`{id}` must be accepted");
            let path = cache_path(Path::new("/data"), id).expect("valid id builds a path");
            assert_eq!(
                path,
                Path::new("/data")
                    .join("catalogs")
                    .join(format!("{id}.toml"))
            );
            // The resolved path is a direct child of the cache directory.
            assert_eq!(
                path.parent(),
                Some(Path::new("/data").join("catalogs").as_path()),
                "`{id}` nests no deeper than the cache directory"
            );
        }
    }

    // Verifies: gh #348 - the refusal is loud and actionable: it names
    // the offending id and states the rule, so a user with a
    // hand-written config knows what to change.
    #[test]
    fn the_cache_path_refusal_names_the_id_and_the_rule() {
        let err = cache_path(Path::new("/data"), "../../cron.d/malicious")
            .expect_err("traversal refuses");
        let text = err.to_string();
        assert!(
            text.contains("../../cron.d/malicious"),
            "names the id: {text}"
        );
        assert!(
            text.contains("ASCII letters, digits"),
            "states the rule: {text}"
        );
    }

    // Verifies: gh #348 - an empty id refuses too. It would not traverse,
    // but `catalogs/.toml` is a shared file every empty-id catalog would
    // fight over, so it is out of the vocabulary like any other.
    #[test]
    fn an_empty_catalog_id_is_refused() {
        assert!(!is_valid_catalog_id(""));
        assert!(cache_path(Path::new("/data"), "").is_err());
    }

    // Verifies: gh #256 - the official source carries a fetch URL at
    // runtime (the binary never bakes the catalog in), so officialness
    // must come from the stable source id, not URL absence. A
    // URL-carrying official source still merges official rows.
    #[test]
    fn official_source_with_a_url_still_merges_official() {
        let official = CatalogSource {
            id: "official".to_string(),
            name: "Official (misaalanshori/lca)".to_string(),
            url: Some("https://example.invalid/catalog.toml".to_string()),
        };
        let custom = CatalogSource {
            id: "acme".to_string(),
            name: "Acme Corp".to_string(),
            url: Some("https://example.invalid/acme.toml".to_string()),
        };
        let merged = merge_catalogs(&[
            (official, vec![entry("anthropic")]),
            (custom, vec![entry("acme-deploy")]),
        ]);
        assert_eq!(merged.len(), 2);
        assert!(merged[0].official, "official id stays official with a URL");
        assert!(!merged[1].official, "custom id stays custom");
    }

    /// Verifies: gh #745 - a release and the unstable channel never share a
    /// cache file, each release has its own, and custom ids keep their one.
    #[test]
    fn each_release_and_channel_keeps_its_own_cached_list() {
        let data = Path::new("/data");
        let official = CatalogSource {
            id: "official".to_string(),
            name: "Official (misaalanshori/lca)".to_string(),
            url: Some("https://example.invalid/catalog-next.toml".to_string()),
        };
        assert_eq!(
            source_cache_path_for(data, &official, "0.8.0").expect("release"),
            Path::new("/data/catalogs/official-0-8-0.toml")
        );
        assert_eq!(
            source_cache_path_for(data, &official, "0.8.0.b1234567").expect("unstable"),
            Path::new("/data/catalogs/official-next.toml")
        );
        let current = source_cache_path(data, &official).expect("current build");
        assert_ne!(
            current,
            cache_path(data, "official").expect("old v0.7.0 cache"),
            "the old shared file is not reused"
        );
        let custom = CatalogSource {
            id: "acme".to_string(),
            name: "Acme Corp".to_string(),
            url: None,
        };
        assert_eq!(
            source_cache_path(data, &custom).expect("custom"),
            cache_path(data, "acme").expect("custom cache")
        );
    }

    /// Verifies: gh #745 - `min_host` must be `X.Y.Z`; a missing key is `None`,
    /// and a mistyped one refuses the whole file.
    #[test]
    fn a_min_host_that_is_no_version_refuses_the_file() {
        let text = r#"
[version]
format = 1

[[extension]]
name = "probe"
version = "1.0.0"
abi = "0.7"
category = "tool"
description = "Probe."
oci_ref = "ghcr.io/example/probe:abi-0.7"
capabilities = []
min_host = "0.8.0"
"#;
        let entries = parse_catalog(text).expect("min_host parses");
        assert_eq!(entries[0].min_host.as_deref(), Some("0.8.0"));
        for bad in ["0.8", "next", "0.8.0-rc.1", "v0.8.0"] {
            let broken = text.replace("\"0.8.0\"", &format!("\"{bad}\""));
            let err = parse_catalog(&broken).expect_err("bad min_host refuses");
            assert!(
                err.to_string()
                    .contains("catalog entry `min_host` must be a version such as 0.8.0"),
                "{bad:?}: {err}"
            );
        }
        let missing = text.replace("min_host = \"0.8.0\"\n", "");
        assert_eq!(
            parse_catalog(&missing).expect("missing min_host is None")[0].min_host,
            None
        );
    }
}
