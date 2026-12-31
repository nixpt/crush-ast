//! Every container value is made through `Value::new_*` (or wrapped in
//! `crush_vm::cycles::tracked`), so the cycle collector sees it. A container
//! built with a bare `Value::Array(Rc::new(…))` is invisible to the collector:
//! it can keep a dead cycle alive forever. This scans the workspace's Rust
//! sources for that shape.

use std::path::{Path, PathBuf};

const KINDS: [&str; 8] = [
    "Array", "Vector", "Set", "List", "Map", "Cell", "Func", "Record",
];

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if p.is_dir() {
            if name != "target" && !name.starts_with('.') {
                rust_files(&p, out);
            }
        } else if name.ends_with(".rs") {
            out.push(p);
        }
    }
}

/// `Value::Kind(` + `Rc::new(` (or `std::rc::Rc::new(`), where `Value` is
/// not the tail of a longer name such as `RuntimeValue`.
fn bare_constructions(src: &str) -> Vec<usize> {
    let mut hits = Vec::new();
    for kind in KINDS {
        let pat = format!("Value::{kind}(");
        let mut from = 0;
        while let Some(i) = src[from..].find(&pat) {
            let at = from + i;
            from = at + pat.len();
            let before = src[..at].chars().next_back();
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
            let rest = src[from..].trim_start();
            if rest.starts_with("Rc::new(") || rest.starts_with("std::rc::Rc::new(") {
                let line_start = src[..at].rfind('\n').map_or(0, |n| n + 1);
                let line_end = src[at..].find('\n').map_or(src.len(), |n| at + n);
                if !src[line_start..line_end].contains("cycles::tracked(") {
                    hits.push(src[..at].matches('\n').count() + 1);
                }
            }
        }
    }
    hits
}

#[test]
fn containers_are_made_through_the_registered_constructors() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut files = Vec::new();
    rust_files(&crates, &mut files);
    let mut bad = Vec::new();
    for f in &files {
        // The collector's own tests build unregistered containers on purpose.
        if f.ends_with("crush-vm/src/cycles.rs")
            || f.ends_with("crush-vm/tests/registered_containers.rs")
        {
            continue;
        }
        let Ok(src) = std::fs::read_to_string(f) else {
            continue;
        };
        for line in bare_constructions(&src) {
            bad.push(format!("{}:{line}", f.display()));
        }
    }
    assert!(
        bad.is_empty(),
        "use Value::new_array / new_vector / new_set / list_from / map_from / new_cell / new_func / new_record instead of a bare Rc::new:\n{}",
        bad.join("\n")
    );
}

#[test]
fn the_scan_finds_the_bare_shape() {
    assert_eq!(
        bare_constructions("let a = Value::Array(Rc::new(RefCell::new(v)));"),
        vec![1]
    );
    assert_eq!(
        bare_constructions("x\nValue::Map(\n    std::rc::Rc::new(m))"),
        vec![2]
    );
    assert!(bare_constructions("RuntimeValue::Array(Rc::new(RefCell::new(v)))").is_empty());
    assert!(bare_constructions("Value::new_array(v)").is_empty());
    assert!(
        bare_constructions("crate::cycles::tracked(Value::Func(std::rc::Rc::new(f)))").is_empty()
    );
}
