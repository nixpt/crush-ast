//! `crush-pkg check`: the capabilities a package uses against the ones its
//! `capsule.toml` declares (CRUSH-170).
//!
//! "Used" comes from [`crush_vm::capabilities_used`] over the program
//! `build` compiles (entry + path deps), so it names exactly what the VM
//! will gate on. Ambient capabilities (VM built-ins such as `io.print`,
//! `str.*`, the always-on `caison.parse`, and the pure stdlib; see
//! [`crush_lang_sdk::effects::catalog`]) may be declared but don't have to
//! be. Every other used capability must be covered by an entry in
//! `[capabilities] required` or `optional`. An entry covers a capability
//! when it is:
//!
//! - the same name: `"fs.cat"`;
//! - the same name with a scope: `"fs.read:/var/log"` (the scope isn't
//!   checked);
//! - a family: `"fs"` or `"fs.*"` covers every `fs.<x>`.
//!
//! A `required` entry that covers nothing the program uses is reported as
//! unused. `optional` entries are never reported unused.

use std::collections::{BTreeMap, BTreeSet};

use crate::manifest::Manifest;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Error,
    Warning,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Error => "error",
            Level::Warning => "warning",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapFinding {
    pub level: Level,
    /// The capability (or `capsule.toml` entry) the finding is about.
    pub capability: String,
    pub message: String,
    pub hint: String,
}

/// The result of checking one package.
#[derive(Debug, Clone, Default)]
pub struct CheckReport {
    /// Every capability the program can request, sorted.
    pub used: BTreeSet<String>,
    pub findings: Vec<CapFinding>,
    /// What each package's own code uses, and its limit (per-dependency
    /// limits, stage 2). The root first, then dependencies by name. Only
    /// packages whose reachable code requests a capability are listed.
    pub packages: Vec<PackageUse>,
}

/// One package's row in [`CheckReport::packages`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageUse {
    /// The dependency name, `None` for the root package. A library directory
    /// (`-L`, `CRUSH_PATH`) shows as its program id (`dir:lib`).
    pub name: Option<String>,
    /// The non-ambient capabilities its own code requests.
    pub used: BTreeSet<String>,
    /// Its limit from the root manifest: `caps` on its `[[dependencies]]`
    /// line and every `[[grants]]` that reaches it, merged. `None` when the
    /// root gives it none (it would get nothing once limits are enforced).
    /// Always `None` for the root, whose limit is `[capabilities]`.
    pub limit: Option<Vec<String>>,
}

/// What [`diff_packages`] needs to know about one resolved dependency.
#[derive(Debug, Clone, Default)]
pub struct DepInfo {
    pub name: String,
    /// Whether the root lists it itself (`DepResolution::direct`).
    pub direct: bool,
    /// The dependencies that list it (`DepResolution::parents`).
    pub parents: Vec<String>,
    /// A few routes to it from the root, shortest first, for messages
    /// (`DepResolution::chains`; not every route).
    pub chains: Vec<Vec<String>>,
}

/// Whether `via` is a real route from the root: its first name is a direct
/// dependency of the root, and each name lists the next one. Answered from
/// each package's parents, so it costs `via.len()` lookups however many
/// routes the graph has.
fn is_chain(via: &[String], deps: &BTreeMap<&str, &DepInfo>) -> bool {
    let Some(first) = via.first() else {
        return false;
    };
    if !deps.get(first.as_str()).is_some_and(|d| d.direct) {
        return false;
    }
    via.windows(2).all(|w| {
        deps.get(w[1].as_str())
            .is_some_and(|d| d.parents.iter().any(|p| p == &w[0]))
    })
}

/// The program id the compiler gives a crush-pkg dependency's code
/// (`pkg:<import name>`, COSM `fn_packages`).
pub fn package_id(dep_name: &str) -> String {
    format!("pkg:{}", crate::builder::import_name(dep_name))
}

/// Per-dependency limits, stage 2 (warnings only; nothing is enforced yet).
/// `by_package` is [`crush_vm::capabilities_used_by_package`] of the built
/// program; `manifest` is the root capsule's; `deps` every resolved
/// dependency; `import_mode` whether the entry reaches its dependencies
/// through `import` (in concatenation mode all code is the root's, so no
/// dependency can be told apart).
///
/// Warns when a dependency's code uses a capability its limit doesn't
/// cover, when it has no limit at all, and when a `[[grants]]` row names a
/// chain that doesn't exist or a direct dependency. Ambient capabilities
/// (pure stdlib, `str.*`, `io.print`, …; see
/// [`crush_lang_sdk::effects::catalog`]) never need a limit.
pub fn diff_packages(
    by_package: &BTreeMap<Option<String>, BTreeSet<String>>,
    manifest: &Manifest,
    deps: &[DepInfo],
    import_mode: bool,
) -> (Vec<CapFinding>, Vec<PackageUse>) {
    let catalog = crush_lang_sdk::effects::catalog();
    let ambient = |cap: &str| {
        catalog
            .iter()
            .find(|c| c.name == cap)
            .is_some_and(|c| c.is_ambient())
    };
    let mut findings = Vec::new();
    let mut rows = Vec::new();
    let by_name: BTreeMap<&str, &DepInfo> = deps.iter().map(|d| (d.name.as_str(), d)).collect();

    let quote = |v: &[String]| {
        v.iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(", ")
    };

    // `[[grants]]` rows that don't fit the graph.
    for g in &manifest.grants {
        let Some(last) = g.via.last() else {
            findings.push(CapFinding {
                level: Level::Warning,
                capability: "[[grants]]".to_string(),
                message: "a [[grants]] row has an empty `via`".to_string(),
                hint: "name the chain from a direct dependency: via = [\"http\", \"tls\"]"
                    .to_string(),
            });
            continue;
        };
        if g.via.len() == 1 {
            findings.push(CapFinding {
                level: Level::Warning,
                capability: last.clone(),
                message: format!(
                    "[[grants]] names `{last}` alone, a direct dependency; it is ignored"
                ),
                hint: format!(
                    "put caps = [{}] on `{last}`'s [[dependencies]] entry instead",
                    quote(&g.caps)
                ),
            });
            continue;
        }
        if !is_chain(&g.via, &by_name) {
            findings.push(CapFinding {
                level: Level::Warning,
                capability: last.clone(),
                message: format!(
                    "[[grants]] via [{}] is not a dependency chain of this package; it is ignored",
                    quote(&g.via)
                ),
                hint: "each name in `via` must list the next one in its own [[dependencies]]"
                    .to_string(),
            });
        }
    }

    let limit_of = |dep: &DepInfo| -> Option<Vec<String>> {
        let mut limit: Option<Vec<String>> = None;
        let mut add = |caps: &[String]| {
            let l = limit.get_or_insert_with(Vec::new);
            for c in caps {
                if !l.contains(c) {
                    l.push(c.clone());
                }
            }
        };
        if dep.direct
            && let Some(caps) = manifest
                .dependencies
                .iter()
                .find(|d| d.name == dep.name)
                .and_then(|d| d.caps.as_ref())
        {
            add(caps);
        }
        for g in &manifest.grants {
            if g.via.len() > 1 && g.via.last() == Some(&dep.name) && is_chain(&g.via, &by_name) {
                add(&g.caps);
            }
        }
        limit
    };

    let mut by_id: BTreeMap<String, &DepInfo> = BTreeMap::new();
    for d in deps {
        by_id.insert(package_id(&d.name), d);
    }

    for (id, caps) in by_package {
        let used: BTreeSet<String> = caps.iter().filter(|c| !ambient(c)).cloned().collect();
        let Some(id) = id else {
            if !used.is_empty() {
                rows.insert(
                    0,
                    PackageUse {
                        name: None,
                        used,
                        limit: None,
                    },
                );
            }
            continue;
        };
        let Some(dep) = by_id.get(id.as_str()) else {
            if !used.is_empty() {
                findings.push(CapFinding {
                    level: Level::Warning,
                    capability: id.clone(),
                    message: format!(
                        "code from `{id}` (a library directory, not a dependency) uses {}; it \
                         can't be given a limit",
                        quote(&used.iter().cloned().collect::<Vec<_>>())
                    ),
                    hint: "make it a [[dependencies]] entry so capsule.toml can limit it"
                        .to_string(),
                });
                rows.push(PackageUse {
                    name: Some(id.clone()),
                    used,
                    limit: None,
                });
            }
            continue;
        };
        if used.is_empty() {
            continue;
        }
        let limit = limit_of(dep);
        let shortest = dep
            .chains
            .first()
            .cloned()
            .unwrap_or_else(|| vec![dep.name.clone()]);
        let fix = |caps: &[String]| {
            if shortest.len() == 1 {
                format!(
                    "add caps = [{}] to `{}`'s [[dependencies]] entry",
                    quote(caps),
                    dep.name
                )
            } else {
                format!(
                    "add [[grants]] via = [{}] caps = [{}]",
                    quote(&shortest),
                    quote(caps)
                )
            }
        };
        match &limit {
            None => {
                let all: Vec<String> = used.iter().cloned().collect();
                findings.push(CapFinding {
                    level: Level::Warning,
                    capability: dep.name.clone(),
                    message: format!(
                        "dependency `{}` uses {}, but capsule.toml gives it no capabilities; \
                         once per-dependency limits are enforced it will be refused",
                        dep.name,
                        quote(&all)
                    ),
                    hint: fix(&all),
                });
            }
            Some(l) => {
                let missing: Vec<String> = used
                    .iter()
                    .filter(|cap| !l.iter().any(|entry| covers(entry, cap)))
                    .cloned()
                    .collect();
                if !missing.is_empty() {
                    findings.push(CapFinding {
                        level: Level::Warning,
                        capability: dep.name.clone(),
                        message: format!(
                            "dependency `{}` uses {}, which its limit doesn't cover; once \
                             per-dependency limits are enforced it will be refused",
                            dep.name,
                            quote(&missing)
                        ),
                        hint: fix(&missing),
                    });
                }
            }
        }
        rows.push(PackageUse {
            name: Some(dep.name.clone()),
            used,
            limit,
        });
    }

    if !import_mode && manifest.dependencies.iter().any(|d| d.caps.is_some()) {
        findings.push(CapFinding {
            level: Level::Warning,
            capability: "[[dependencies]]".to_string(),
            message: "the entry has no `import`, so its dependencies are pasted into one \
                      program and their code can't be told apart; per-dependency caps have no \
                      effect"
                .to_string(),
            hint: "import the dependencies: `import <dependency>`".to_string(),
        });
    }
    (findings, rows)
}

impl CheckReport {
    pub fn has_errors(&self) -> bool {
        self.findings.iter().any(|f| f.level == Level::Error)
    }
}

/// Does `entry` (a `[capabilities]` string) cover capability `cap`? The
/// same rule as `@capabilities` in source (CRUSH-243).
pub use crush_lang_sdk::effects::covers;

/// Compare `used` with `manifest`'s `[capabilities]`, and with its
/// `platforms` (a `web` capsule gets a warning for every capability the
/// browser doesn't provide).
pub fn diff(used: &BTreeSet<String>, manifest: &Manifest) -> Vec<CapFinding> {
    let catalog = crush_lang_sdk::effects::catalog();
    let info = |cap: &str| catalog.iter().find(|c| c.name == cap);
    let caps = &manifest.capabilities;
    let declared = || caps.required.iter().chain(&caps.optional);
    let mut findings = Vec::new();

    for cap in used {
        let ambient = info(cap).is_some_and(|c| c.is_ambient());
        if ambient || declared().any(|entry| covers(entry, cap)) {
            continue;
        }
        let grant = match info(cap) {
            Some(c) => format!("; `{}` grants it at run time", c.grant),
            None if cap.starts_with("polyglot.") => "; `--polyglot` grants it at run time".into(),
            None => String::new(),
        };
        findings.push(CapFinding {
            level: Level::Error,
            capability: cap.clone(),
            message: format!("the program uses `{cap}`, which [capabilities] does not declare"),
            hint: format!("add \"{cap}\" to [capabilities] required{grant}"),
        });
    }

    for entry in &caps.required {
        if !used.iter().any(|cap| covers(entry, cap)) {
            findings.push(CapFinding {
                level: Level::Warning,
                capability: entry.clone(),
                message: format!(
                    "[capabilities] required declares `{entry}`, which the program never uses"
                ),
                hint: format!("remove \"{entry}\" from [capabilities] required"),
            });
        }
    }

    if manifest.capsule.platforms.iter().any(|p| p == "web") {
        // crush-web runs `crush_vm::run` with no host registry, so the
        // browser provides exactly the VM's built-in capabilities.
        let browser = crush_vm::capabilities();
        for cap in used
            .iter()
            .filter(|cap| !browser.contains_key(cap.as_str()))
        {
            findings.push(CapFinding {
                level: Level::Warning,
                capability: cap.clone(),
                message: format!(
                    "[capsule] platforms includes \"web\", but the browser doesn't provide `{cap}`"
                ),
                hint: "the browser runs only the VM built-ins (io.print, str.*, conv.chr/ord, …); \
                       drop \"web\" or stop using this capability"
                    .to_string(),
            });
        }
    }
    findings
}

/// The `capsule.toml` line (1-based) a finding points at: the first line
/// quoting its capability, else the `[capabilities]` header.
pub fn line_of(manifest_text: &str, capability: &str) -> Option<u32> {
    let quoted = format!("\"{capability}\"");
    let lines = || manifest_text.lines();
    lines()
        .position(|line| line.contains(&quoted))
        .or_else(|| lines().position(|line| line.trim() == "[capabilities]"))
        .map(|i| i as u32 + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{CapabilitiesSection, CapsuleSection};

    fn manifest(required: &[&str], optional: &[&str], platforms: &[&str]) -> Manifest {
        Manifest {
            capsule: CapsuleSection {
                name: "t".into(),
                platforms: platforms.iter().map(|s| s.to_string()).collect(),
                ..Default::default()
            },
            capabilities: CapabilitiesSection {
                required: required.iter().map(|s| s.to_string()).collect(),
                optional: optional.iter().map(|s| s.to_string()).collect(),
            },
            ..Default::default()
        }
    }

    fn used(caps: &[&str]) -> BTreeSet<String> {
        caps.iter().map(|s| s.to_string()).collect()
    }

    fn summary(findings: &[CapFinding]) -> Vec<(Level, &str)> {
        findings
            .iter()
            .map(|f| (f.level, f.capability.as_str()))
            .collect()
    }

    #[test]
    fn coverage_rules() {
        assert!(covers("fs.cat", "fs.cat"));
        assert!(covers("fs.read:/var/log", "fs.read"));
        assert!(covers("fs-read", "fs.read"));
        assert!(covers("fs-read", "fs.list"));
        assert!(covers("fs-read", "text.grep"));
        assert!(!covers("fs-read", "fs.write"));
        assert!(!covers("fs-read", "fs.rm"));
        assert!(covers("fs", "fs.cat"));
        assert!(covers("fs.*", "fs.cat"));
        assert!(!covers("fs", "fsx.cat"));
        assert!(!covers("fs.cat", "fs.catalog"));
        assert!(!covers("fs.read", "fs.cat"));
        assert!(!covers("", "fs.cat"));
    }

    #[test]
    fn exact_declaration_is_clean() {
        let f = diff(
            &used(&["fs.cat", "env.get", "io.print"]),
            &manifest(&["fs.cat", "env.get"], &[], &[]),
        );
        assert!(f.is_empty(), "{f:?}");
    }

    #[test]
    fn undeclared_granted_capability_is_an_error_ambient_is_not() {
        let f = diff(
            &used(&["fs.cat", "io.print", "str.split"]),
            &manifest(&[], &[], &[]),
        );
        assert_eq!(summary(&f), [(Level::Error, "fs.cat")]);
        assert!(f[0].hint.contains("--fs"), "{}", f[0].hint);
    }

    #[test]
    fn unknown_and_polyglot_capabilities_must_be_declared() {
        let f = diff(
            &used(&["polyglot.python", "module.load"]),
            &manifest(&[], &[], &[]),
        );
        assert_eq!(
            summary(&f),
            [
                (Level::Error, "module.load"),
                (Level::Error, "polyglot.python")
            ]
        );
        assert!(f[1].hint.contains("--polyglot"));
    }

    #[test]
    fn unused_required_entry_is_a_warning_optional_is_not() {
        let f = diff(
            &used(&["fs.cat"]),
            &manifest(&["fs", "net.http_get", "io.print"], &["time.now"], &[]),
        );
        assert_eq!(
            summary(&f),
            [
                (Level::Warning, "net.http_get"),
                (Level::Warning, "io.print")
            ]
        );
    }

    #[test]
    fn optional_entry_covers_a_used_capability() {
        let f = diff(&used(&["time.now"]), &manifest(&[], &["time"], &[]));
        assert!(f.is_empty(), "{f:?}");
    }

    #[test]
    fn web_platform_warns_for_capabilities_the_browser_lacks() {
        let f = diff(
            &used(&["io.print", "str.len", "fs.cat"]),
            &manifest(&["fs.cat"], &[], &["linux", "web"]),
        );
        assert_eq!(summary(&f), [(Level::Warning, "fs.cat")]);
        assert!(f[0].message.contains("web"));
        // Not web: no warning.
        assert!(diff(&used(&["fs.cat"]), &manifest(&["fs.cat"], &[], &["linux"])).is_empty());
    }

    #[test]
    fn line_of_finds_the_quoted_entry() {
        let text =
            "[capsule]\nname = \"x\"\n\n[capabilities]\nrequired = [\n  \"fs\",\n  \"net\",\n]\n";
        assert_eq!(line_of(text, "net"), Some(7));
        assert_eq!(line_of(text, "time"), Some(4));
        assert_eq!(line_of("[capsule]\n", "time"), None);
    }
}
