//! Kotlin tree-sitter walker (CRUSH-38): a stated subset of Kotlin to CAST.
//!
//! - [`KotlinWalker`] is the [`Walker`]; the lowering is in `lower.rs`.
//! - [`KotlinAdapter`] (from `impl_both_for_walker!`) registers in both walker
//!   registries, and [`KotlinFrontend`] in the `AdapterRegistry`.
//!
//! The subset is listed in `lower.rs`. Anything outside it is a compile error
//! that names the construct and the line.

mod lower;

use crush_cast::Program;
use crush_walker_core::{impl_both_for_walker, TreeSitterFrontend, Walker};
use tree_sitter::Tree;

/// Kotlin inner walker.
pub struct KotlinWalker {
    pub file_name: String,
}

impl Walker for KotlinWalker {
    fn language(&self) -> tree_sitter::Language {
        tree_sitter_kotlin_ng::LANGUAGE.into()
    }

    fn walk(&self, tree: &Tree, source: &[u8]) -> anyhow::Result<Program> {
        lower::lower(tree, source, &self.file_name)
    }
}

// Registers in both `WalkerRegistry` and `AdapterRegistry`.
impl_both_for_walker!(
    KotlinAdapter,
    "kotlin",                                  // LanguageWalker::language()
    &["kt"],                                   // LanguageWalker::extensions()
    tree_sitter_kotlin_ng::LANGUAGE.into(),    // Walker::language()
    KotlinWalker,                              // inner walker type
    |fname| KotlinWalker { file_name: fname }  // walker ctor
);

/// The `AdapterRegistry` entry for Kotlin.
pub type KotlinFrontend = TreeSitterFrontend<KotlinAdapter>;

// ── Active tests ──────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crush_frontend::language_walkers::{LanguageWalker, WalkerRegistry};
    use crush_walker_core::{AdapterRegistry, Frontend, LanguageAdapter};

    #[test]
    fn kotlin_adapter_dual_coercion_structural_proof() {
        let adapter = KotlinAdapter;

        let walker_box: Box<dyn Walker> = Box::new(adapter);

        let lang_box: Box<dyn LanguageWalker> = Box::new(adapter);

        assert_eq!(lang_box.language(), "kotlin");
        assert_eq!(lang_box.extensions(), &["kt"]);

        let mut registry = WalkerRegistry::new();
        registry.register_walker(lang_box);
        let languages = registry.supported_languages();
        assert!(
            languages.contains(&"kotlin".to_string()),
            "KotlinAdapter must register in WalkerRegistry; got: {:?}",
            languages
        );

        drop(walker_box);
    }

    #[test]
    fn kotlin_adapter_parses_and_walks() {
        let lang: Box<dyn LanguageWalker> = Box::new(KotlinAdapter);
        let ast = lang.parse("fun main() {}", Some("A.kt")).unwrap();
        let program = lang.walk(ast).unwrap();
        assert!(program.functions.contains_key("main"));
    }

    #[test]
    fn can_handle_is_by_extension() {
        let mut registry = AdapterRegistry::new();
        registry.register(Box::new(KotlinFrontend::new(
            KotlinAdapter,
            "kotlin",
            &["kt"],
        )));
        let src = "fun main() {}";
        assert!(registry.walk(src, "foo.kt").is_ok());
        // `.kts` scripts run top-level statements, which the subset refuses.
        assert!(registry.walk(src, "foo.kts").is_err());
        assert!(registry.walk(src, "foo.java").is_err());
        assert!(registry.walk(src, "foo.py").is_err());
    }

    #[test]
    fn kotlin_frontend_registers_in_adapter_registry() {
        // Extensions carry no leading dot: `can_handle` compares without it.
        let frontend = KotlinFrontend::new(KotlinAdapter, "kotlin", &["kt"]);

        let _frontend_ref: &dyn Frontend = &frontend;

        let adapter_ref: &dyn LanguageAdapter = &frontend;

        // Register in AdapterRegistry (the unified registry).
        let mut registry = AdapterRegistry::new();
        registry.register(Box::new(KotlinFrontend::new(
            KotlinAdapter,
            "kotlin",
            &["kt"],
        )));

        let languages = registry.languages();
        assert!(
            languages.contains(&"kotlin"),
            "KotlinFrontend must register; got: {:?}",
            languages
        );

        assert_eq!(adapter_ref.language_name(), "kotlin");
        assert!(adapter_ref.can_handle("kt"));
        assert!(!adapter_ref.can_handle("py"));
    }
}
