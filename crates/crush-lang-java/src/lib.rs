//! Java tree-sitter walker (CRUSH-37): a stated subset of Java to CAST.
//!
//! - [`JavaWalker`] is the [`Walker`]; the lowering is in `lower.rs`.
//! - [`JavaAdapter`] (from `impl_both_for_walker!`) registers in both walker
//!   registries, and [`JavaFrontend`] in the `AdapterRegistry`.
//!
//! The subset is listed in `lower.rs`. Anything outside it is a compile error
//! that names the construct and the line.

mod lower;

use crush_cast::Program;
use crush_walker_core::{impl_both_for_walker, TreeSitterFrontend, Walker};
use tree_sitter::Tree;

/// Java inner walker.
pub struct JavaWalker {
    pub file_name: String,
}

impl Walker for JavaWalker {
    fn language(&self) -> tree_sitter::Language {
        tree_sitter_java::LANGUAGE.into()
    }

    fn walk(&self, tree: &Tree, source: &[u8]) -> anyhow::Result<Program> {
        lower::lower(tree, source, &self.file_name)
    }
}

// JavaAdapter: the macro-generated ZST that registers in BOTH
// `WalkerRegistry` (via `impl LanguageWalker`) AND can be wrapped
// in `TreeSitterFrontend<JavaAdapter>` for `AdapterRegistry`
// (via the Sub-Commit 1 blanket auto-derive for `LanguageAdapter`).
//
// Per the Sub-Commit 2 macro's cascade-closure pattern: the
// macro generates CONCRETE impls on a ZST (no supertrait tie, no
// blanket impl in THIS crate). The Sub-Commit 1 blanket is in
// walker-core (per the cascade-closure-up-front Sub-Commit 1
// Lesson 4 pattern) and auto-derives `LanguageAdapter` for
// `TreeSitterFrontend<JavaAdapter>` when it is registered.
//
// Notably: there is NO per-type `impl LanguageAdapter for
// JavaAdapter` here -- per the user's explicit instruction
// ("do NOT write per-type `impl LanguageAdapter for
// FrontendType`"). The blanket does the work.
impl_both_for_walker!(
    JavaAdapter,
    "java",                                  // LanguageWalker::language()
    &["java"],                               // LanguageWalker::extensions()
    tree_sitter_java::LANGUAGE.into(),       // Walker::language()
    JavaWalker,                              // inner walker type
    |fname| JavaWalker { file_name: fname }  // walker ctor
);

/// JavaFrontend: the Sub-Commit 1 pattern for `AdapterRegistry`.
///
/// `TreeSitterFrontend<JavaAdapter>` is a `Frontend` (via the
/// existing `impl<W: Walker + Send + Sync> Frontend for
/// TreeSitterFrontend<W>` in walker-core), and the Sub-Commit 1
/// blanket auto-derives `LanguageAdapter` for it. This is the
/// `AdapterRegistry` integration path for Java.
pub type JavaFrontend = TreeSitterFrontend<JavaAdapter>;

// ── Active tests ──────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crush_frontend::language_walkers::{LanguageWalker, WalkerRegistry};
    use crush_walker_core::{AdapterRegistry, Frontend, LanguageAdapter};

    // ── Test 1: Sub-Commit 2 macro-generated dual-coercion ──────────
    //
    // The macro-generated `JavaAdapter` (ZST) must coerce to
    // BOTH `Box<dyn Walker>` AND `Box<dyn LanguageWalker>` from a
    // single value. This is the cascade-closure-up-front proof
    // for the new walker (per Sub-Commit 1 Lesson 4 + Sub-Commit 2
    // macro design).

    #[test]
    fn java_adapter_dual_coercion_structural_proof() {
        // The SAME macro-generated ZST instance.
        let adapter = JavaAdapter;

        // Compile-time + runtime proof: Box<dyn Walker> coerces.
        let walker_box: Box<dyn Walker> = Box::new(adapter);

        // Compile-time + runtime proof: Box<dyn LanguageWalker> coerces.
        let lang_box: Box<dyn LanguageWalker> = Box::new(adapter);

        assert_eq!(lang_box.language(), "java");
        assert_eq!(lang_box.extensions(), &["java"]);

        // Walk registration in WalkerRegistry (Sub-Commit 2 macro surface).
        let mut registry = WalkerRegistry::new();
        registry.register_walker(lang_box);
        let languages = registry.supported_languages();
        assert!(
            languages.contains(&"java".to_string()),
            "JavaAdapter must register in WalkerRegistry; got: {:?}",
            languages
        );

        // Box<dyn Walker> coercion already proven via walker_box;
        // drop for completeness.
        drop(walker_box);
    }

    #[test]
    fn java_adapter_parses_and_walks() {
        let lang: Box<dyn LanguageWalker> = Box::new(JavaAdapter);
        let ast = lang
            .parse(
                "class A { static void main(String[] args) {} }",
                Some("A.java"),
            )
            .unwrap();
        let program = lang.walk(ast).unwrap();
        assert!(program.functions.contains_key("main"));
    }

    #[test]
    fn can_handle_is_by_extension() {
        let mut registry = AdapterRegistry::new();
        registry.register(Box::new(JavaFrontend::new(JavaAdapter, "java", &["java"])));
        let src = "class A { static void main(String[] args) {} }";
        assert!(registry.walk(src, "foo.java").is_ok());
        assert!(registry.walk(src, "foo.py").is_err());
        assert!(registry.walk(src, "foo.kt").is_err());
    }

    // ── Test 4: Sub-Commit 1 blanket auto-derives LanguageAdapter ───
    //
    // `TreeSitterFrontend<JavaAdapter>` is a `Frontend` (via the
    // existing impl), and the Sub-Commit 1 blanket auto-derives
    // `LanguageAdapter` for it. This is the `AdapterRegistry`
    // integration path -- the blanket does the work, NOT a per-type
    // `impl LanguageAdapter for JavaAdapter` (per the user's
    // explicit instruction).

    #[test]
    fn java_frontend_via_subcommit1_blanket_registers_in_adapter_registry() {
        // Construct TreeSitterFrontend<JavaAdapter>.
        // NOTE: extensions MUST be WITHOUT the leading dot (e.g.,
        // `&["java"]` not `&[".java"]`). The `LanguageAdapter::can_handle`
        // default impl is `self.file_extensions().contains(&ext)`,
        // and `AdapterRegistry::walk` extracts the extension via
        // `Path::extension()` which strips the dot. Using `&[".java"]`
        // would mismatch `can_handle("java")` and the test would
        // fail. The existing Go walker crate uses `&[".go"]` (with
        // dot) in its TreeSitterFrontend::new call but doesn't call
        // `can_handle` in its tests -- this is a latent inconsistency
        // that the Java test exposes.
        let frontend = JavaFrontend::new(JavaAdapter, "java", &["java"]);

        // Compile-time check: TreeSitterFrontend<JavaAdapter> is a Frontend.
        // NOTE: do NOT call `frontend_ref.language_name()` -- both
        // `Frontend` and `LanguageAdapter` (via the Sub-Commit 1
        // supertrait tie `Frontend: LanguageAdapter`) define a
        // `language_name()` method, so the call would be ambiguous
        // (E0034). Use `adapter_ref` (typed as `&dyn LanguageAdapter`)
        // for compiler-disambiguated calls.
        let _frontend_ref: &dyn Frontend = &frontend;

        // Compile-time check: Sub-Commit 1 blanket auto-derives
        // LanguageAdapter for Frontend. No per-type impl was written.
        let adapter_ref: &dyn LanguageAdapter = &frontend;

        // Register in AdapterRegistry (the unified registry).
        let mut registry = AdapterRegistry::new();
        registry.register(Box::new(JavaFrontend::new(JavaAdapter, "java", &["java"])));

        let languages = registry.languages();
        assert!(
            languages.contains(&"java"),
            "JavaFrontend must register in AdapterRegistry via Sub-Commit 1 blanket; got: {:?}",
            languages
        );

        // Sanity refs via `adapter_ref` (compiler-disambiguated).
        assert_eq!(adapter_ref.language_name(), "java");
        assert!(adapter_ref.can_handle("java"));
        assert!(!adapter_ref.can_handle("py"));
    }
}
