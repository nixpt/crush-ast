//! Lightweight `capsule.toml` and `capsule.lock` discovery for `crush-repl`.
//!
//! Kept inside `crush-lang-sdk` with zero extra crate dependencies (so the
//! workspace DAG stays acyclic — `crush-pkg` depends on `crush-lang-sdk` — and
//! `crush-web` WASM builds are unaffected).
//!
//! Resolves:
//! - The capsule itself (`[capsule] name`, `entry`) as an [`ImportPackage`] and
//!   `home_package` so `import <name>` and `import <name>.sub` work even when
//!   `entry` lives under `src/lib.crush` or `src/main.crush`.
//! - Local `path` `[[dependencies]]` (recursively).
//! - Cached `git` / hub `[[dependencies]]` via `capsule.lock` and the exact
//!   `crush-pkg` cache layout (`$CRUSH_PKG_CACHE` / `$XDG_CACHE_HOME/crush-pkg`
//!   / `~/.cache/crush-pkg` → `git/<host>/<repo>-<sha256(url)[..8]>/<rev>/`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crush_frontend::import_system::ImportPackage;
use sha2::{Digest, Sha256};

const MANIFEST_NAMES: &[&str] = &["capsule.toml", "Capsule.toml", "crush.toml", "Crush.toml"];
const LOCK_FILE: &str = "capsule.lock";

/// Package roots discovered from a capsule directory's `capsule.toml` (+ optional `capsule.lock`).
#[derive(Debug, Clone, Default)]
pub struct CapsuleImportContext {
    pub home_package: Option<String>,
    pub packages: Vec<ImportPackage>,
    pub search_paths: Vec<PathBuf>,
    pub warnings: Vec<String>,
}

/// Normalize a capsule name into its Crush import identifier (`-` -> `_`),
/// matching `crush_pkg::builder::import_name`.
pub fn import_name(name: &str) -> String {
    name.replace('-', "_")
}

/// Find a capsule manifest in `dir` (`capsule.toml`, `Capsule.toml`, `crush.toml`, `Crush.toml`).
pub fn find_manifest(dir: &Path) -> Option<PathBuf> {
    MANIFEST_NAMES
        .iter()
        .map(|n| dir.join(n))
        .find(|p| p.is_file())
}

/// Discover a capsule in `dir` (if a manifest exists) and resolve its package
/// root plus any local `path` or locally-cached `git` dependencies.
pub fn discover_capsule(dir: &Path) -> Option<CapsuleImportContext> {
    let manifest_path = find_manifest(dir)?;
    let mut ctx = CapsuleImportContext::default();
    let mut visited = HashSet::new();
    let lock = read_lock_map(&dir.join(LOCK_FILE));
    load_capsule_dir(dir, &manifest_path, true, &lock, &mut visited, &mut ctx);
    Some(ctx)
}

#[derive(Debug, Default)]
struct ParsedManifest {
    name: Option<String>,
    entry: Option<String>,
    deps: Vec<ParsedDep>,
}

#[derive(Debug, Default, Clone)]
struct ParsedDep {
    name: Option<String>,
    path: Option<String>,
    git: Option<String>,
}

#[derive(Debug, Default, Clone)]
struct LockEntry {
    name: Option<String>,
    url: Option<String>,
    rev: Option<String>,
}

fn load_capsule_dir(
    dir: &Path,
    manifest_path: &Path,
    is_home: bool,
    root_lock: &HashMap<String, LockEntry>,
    visited: &mut HashSet<PathBuf>,
    ctx: &mut CapsuleImportContext,
) {
    let canonical = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !visited.insert(canonical) {
        return;
    }

    let raw = match std::fs::read_to_string(manifest_path) {
        Ok(s) => s,
        Err(e) => {
            ctx.warnings
                .push(format!("failed to read {}: {e}", manifest_path.display()));
            return;
        }
    };
    let parsed = parse_capsule_toml(&raw);
    let Some(raw_name) = parsed.name else {
        ctx.warnings.push(format!(
            "{}: missing [capsule].name",
            manifest_path.display()
        ));
        return;
    };
    let pkg_name = import_name(&raw_name);
    let entry_rel = parsed
        .entry
        .unwrap_or_else(|| "src/main.crush".to_string());
    let entry_path = dir.join(&entry_rel);
    let root_dir = entry_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| dir.to_path_buf());

    if is_home {
        ctx.home_package = Some(pkg_name.clone());
        if root_dir.is_dir() && !ctx.search_paths.contains(&root_dir) {
            ctx.search_paths.push(root_dir.clone());
        }
    }

    if !ctx.packages.iter().any(|p| p.name == pkg_name) {
        ctx.packages.push(ImportPackage {
            name: pkg_name,
            root: root_dir,
            entry: entry_path,
        });
    }

    // Also consult a lockfile local to this capsule if present.
    let local_lock = if is_home {
        None
    } else {
        let p = dir.join(LOCK_FILE);
        p.is_file().then(|| read_lock_map(&p))
    };

    for dep in parsed.deps {
        let Some(dep_name) = dep.name.as_deref() else {
            continue;
        };
        if let Some(rel) = dep.path.as_deref() {
            let dep_dir = dir.join(rel);
            if let Some(dep_manifest) = find_manifest(&dep_dir) {
                load_capsule_dir(&dep_dir, &dep_manifest, false, root_lock, visited, ctx);
            } else {
                ctx.warnings.push(format!(
                    "dependency '{dep_name}': no capsule.toml at {}",
                    dep_dir.display()
                ));
            }
        } else if let Some(url) = dep.git.as_deref() {
            let entry = root_lock
                .get(dep_name)
                .or_else(|| local_lock.as_ref().and_then(|m| m.get(dep_name)))
                .or_else(|| {
                    root_lock
                        .values()
                        .find(|e| e.url.as_deref() == Some(url))
                });
            if let Some(lock_entry) = entry
                && let Some(rev) = lock_entry.rev.as_deref()
            {
                let cached_dir = repo_cache_dir(url).join(rev);
                if let Some(dep_manifest) = find_manifest(&cached_dir) {
                    load_capsule_dir(&cached_dir, &dep_manifest, false, root_lock, visited, ctx);
                } else {
                    ctx.warnings.push(format!(
                        "dependency '{dep_name}' ({url} @ {rev}) is not cached yet — run `crush-pkg resolve` first"
                    ));
                }
            } else {
                ctx.warnings.push(format!(
                    "dependency '{dep_name}' ({url}) has no capsule.lock entry — run `crush-pkg resolve` first"
                ));
            }
        }
    }
}

/// Mirror of `crush_pkg::gitdep::cache_root`.
pub fn cache_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("CRUSH_PKG_CACHE").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("crush-pkg");
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    home.join(".cache").join("crush-pkg")
}

fn sanitize(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').to_string();
    if cleaned.is_empty() {
        "_".to_string()
    } else {
        cleaned
    }
}

/// Mirror of `crush_pkg::gitdep::repo_cache_dir`:
/// `<cache_root>/git/<host>/<repo>-<sha256(url)[..8]>`.
pub fn repo_cache_dir(url: &str) -> PathBuf {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let rest = rest
        .rsplit_once('@')
        .map(|(_, r)| r)
        .unwrap_or(rest)
        .replace(':', "/");
    let mut parts = rest.trim_matches('/').split('/').filter(|p| !p.is_empty());
    let host = if url.starts_with("file://") || !url.contains("://") && !url.contains('@') {
        "local".to_string()
    } else {
        sanitize(parts.next().unwrap_or("unknown"))
    };
    let repo = parts.next_back().unwrap_or("repo").trim_end_matches(".git");
    let digest = Sha256::digest(url.as_bytes());
    let hash8 = format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    );
    cache_root()
        .join("git")
        .join(host)
        .join(format!("{}-{hash8}", sanitize(repo)))
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return &line[..idx],
                _ => {}
            }
        }
    }
    line
}

fn parse_toml_string(val: &str) -> Option<String> {
    let v = val.trim();
    if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        let inner = &v[1..v.len() - 1];
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => break,
                }
            } else {
                out.push(c);
            }
        }
        Some(out)
    } else if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
        Some(v[1..v.len() - 1].to_string())
    } else {
        None
    }
}

fn parse_capsule_toml(raw: &str) -> ParsedManifest {
    #[derive(PartialEq, Eq)]
    enum Section {
        None,
        Capsule,
        Dependency,
        Other,
    }
    let mut out = ParsedManifest::default();
    let mut section = Section::None;
    for line in raw.lines() {
        let line = strip_toml_comment(line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("[[") && line.ends_with("]]") {
            let name = line[2..line.len() - 2].trim();
            if name == "dependencies" {
                section = Section::Dependency;
                out.deps.push(ParsedDep::default());
            } else {
                section = Section::Other;
            }
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let name = line[1..line.len() - 1].trim();
            section = if name == "capsule" {
                Section::Capsule
            } else {
                Section::Other
            };
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let Some(val) = parse_toml_string(v) else {
            continue;
        };
        match section {
            Section::Capsule => match key {
                "name" => out.name = Some(val),
                "entry" => out.entry = Some(val),
                _ => {}
            },
            Section::Dependency => {
                if let Some(dep) = out.deps.last_mut() {
                    match key {
                        "name" => dep.name = Some(val),
                        "path" => dep.path = Some(val),
                        "git" => dep.git = Some(val),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn read_lock_map(path: &Path) -> HashMap<String, LockEntry> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    let mut entries: Vec<LockEntry> = Vec::new();
    let mut in_git = false;
    for line in raw.lines() {
        let line = strip_toml_comment(line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("[[") && line.ends_with("]]") {
            let name = line[2..line.len() - 2].trim();
            in_git = name == "git";
            if in_git {
                entries.push(LockEntry::default());
            }
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_git = false;
            continue;
        }
        if !in_git {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let Some(val) = parse_toml_string(v) else {
            continue;
        };
        if let Some(cur) = entries.last_mut() {
            match k.trim() {
                "name" => cur.name = Some(val),
                "url" => cur.url = Some(val),
                "rev" => cur.rev = Some(val),
                _ => {}
            }
        }
    }
    let mut map = HashMap::new();
    for entry in entries {
        if let Some(name) = entry.name.clone() {
            map.insert(name, entry);
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_home_capsule_and_path_dependency() {
        let root = tempfile::tempdir().unwrap();
        let dep_dir = root.path().join("my-lib");
        std::fs::create_dir_all(dep_dir.join("src")).unwrap();
        std::fs::write(
            dep_dir.join("capsule.toml"),
            "[capsule]\nname = \"my-lib\"\nentry = \"src/lib.crush\"\n",
        )
        .unwrap();
        std::fs::write(
            dep_dir.join("src/lib.crush"),
            "pub fn hello() { return \"hi\" }\n",
        )
        .unwrap();

        let app_dir = root.path().join("app");
        std::fs::create_dir_all(app_dir.join("src")).unwrap();
        std::fs::write(
            app_dir.join("capsule.toml"),
            "[capsule]\nname = \"demo-app\"\nentry = \"src/main.crush\"\n\n[[dependencies]]\nname = \"my-lib\"\npath = \"../my-lib\"\n",
        )
        .unwrap();

        let ctx = discover_capsule(&app_dir).expect("should discover capsule");
        assert_eq!(ctx.home_package.as_deref(), Some("demo_app"));
        assert!(ctx.warnings.is_empty(), "warnings: {:?}", ctx.warnings);
        assert!(ctx.packages.iter().any(|p| p.name == "demo_app" && p.entry.ends_with("src/main.crush")));
        assert!(ctx.packages.iter().any(|p| p.name == "my_lib" && p.entry.ends_with("src/lib.crush")));
    }

    #[test]
    fn warns_gracefully_on_uncached_git_dependency() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("capsule.toml"),
            "[capsule]\nname = \"app\"\nentry = \"main.crush\"\n\n[[dependencies]]\nname = \"remote\"\ngit = \"https://github.com/nixpt/example\"\ntag = \"v1.0.0\"\n",
        )
        .unwrap();

        let ctx = discover_capsule(root.path()).expect("should discover");
        assert_eq!(ctx.home_package.as_deref(), Some("app"));
        assert_eq!(ctx.warnings.len(), 1);
        assert!(ctx.warnings[0].contains("remote"));
    }
}
