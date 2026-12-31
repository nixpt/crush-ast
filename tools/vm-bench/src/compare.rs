//! `compare`: the same capsules and the same harness source, built against two
//! crush-ast checkouts.
//!
//! The harness is written into the work directory as a standalone package with
//! path dependencies into each checkout, so neither checkout is modified and a
//! baseline that predates this tool can still be measured.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

const SOURCES: [(&str, &str); 5] = [
    ("main.rs", include_str!("main.rs")),
    ("engine.rs", include_str!("engine.rs")),
    ("group.rs", include_str!("group.rs")),
    ("report.rs", include_str!("report.rs")),
    ("compare.rs", include_str!("compare.rs")),
];

const CRATES: [&str; 6] = [
    "casm",
    "crush-frontend",
    "crush-vm",
    "crush-lang-sdk",
    "crush-aot",
    "crush-jit",
];

/// The generated package's manifest, for the checkout at `root`.
pub fn manifest(root: &Path) -> String {
    let mut deps = String::new();
    for name in CRATES {
        let path = root.join("crates").join(name);
        let path = path.to_string_lossy();
        deps.push_str(&format!("{name} = {{ path = {path:?} }}\n"));
    }
    format!(
        "[package]\nname = \"vm-bench\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n\
         [workspace]\n\n[dependencies]\n{deps}\
         anyhow = \"1.0\"\nlibc = \"0.2\"\nclap = {{ version = \"4.0\", features = [\"derive\"] }}\n\
         serde = {{ version = \"1.0\", features = [\"derive\"] }}\n\
         serde_json = {{ version = \"1.0\", features = [\"float_roundtrip\"] }}\n\n\
         [profile.release]\nlto = \"thin\"\ncodegen-units = 1\nopt-level = 3\n"
    )
}

/// Short commit of a checkout, `+dirty` when tracked files are modified.
pub fn commit(root: &Path) -> String {
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    match git(&["rev-parse", "--short", "HEAD"]) {
        Some(head) => match git(&["status", "--porcelain", "--untracked-files=no"]) {
            Some(s) if s.is_empty() => head,
            _ => format!("{head}+dirty"),
        },
        None => "unknown".into(),
    }
}

/// Build the harness against `root` and return the binary.
pub fn build(root: &Path, side: &str, work: &Path) -> Result<PathBuf> {
    let package = work.join(side);
    std::fs::create_dir_all(package.join("src"))?;
    for (name, text) in SOURCES {
        std::fs::write(package.join("src").join(name), text)?;
    }
    std::fs::write(package.join("Cargo.toml"), manifest(root))?;
    std::fs::copy(root.join("Cargo.lock"), package.join("Cargo.lock"))
        .with_context(|| format!("{side}: {} has no Cargo.lock", root.display()))?;
    // One target directory per side: the two builds must not share artifacts.
    let target = package.join("target");
    // Run from the checkout so its rust-toolchain.toml applies.
    let status = Command::new("cargo")
        .current_dir(root)
        .args(["build", "--release", "--manifest-path"])
        .arg(package.join("Cargo.toml"))
        .env("CARGO_TARGET_DIR", &target)
        .status()
        .context("run cargo")?;
    if !status.success() {
        bail!(
            "{side}: the harness did not build against {}",
            root.display()
        );
    }
    Ok(target.join("release").join("vm-bench"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_module_is_copied_into_the_generated_package() {
        for line in include_str!("main.rs").lines() {
            if let Some(name) = line.strip_prefix("mod ").and_then(|l| l.strip_suffix(';')) {
                let file = format!("{name}.rs");
                assert!(
                    SOURCES.iter().any(|(source, _)| *source == file),
                    "`compare` would not build: {file} is not in SOURCES"
                );
            }
        }
    }

    #[test]
    fn generated_manifest_names_every_dependency_of_this_package() {
        let own = include_str!("../Cargo.toml");
        let deps = own
            .split("[dependencies]")
            .nth(1)
            .and_then(|s| s.split("[dev-dependencies]").next())
            .expect("dependency table");
        let generated = manifest(Path::new("/x"));
        for line in deps.lines().filter(|l| l.contains('=')) {
            let name = line.split('=').next().unwrap_or_default().trim();
            assert!(
                generated.contains(&format!("\n{name} = ")),
                "`compare` would not build: {name} is missing from the generated manifest"
            );
        }
    }
}
