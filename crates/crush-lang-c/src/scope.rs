//! Which variable each C identifier names, for [`BaseWalker`].
//!
//! [`BaseWalker`]: crush_walker_core::BaseWalker

use crush_walker_core::scopes::{Renames, Scopes};
use tree_sitter::Node;

pub(crate) fn resolve(root: Node, source: &str) -> Renames {
    let mut scopes = Scopes::new(source);
    visit(root, &mut scopes);
    scopes.finish()
}

fn visit(node: Node, scopes: &mut Scopes) {
    match node.kind() {
        "function_definition" => {
            scopes.open();
            if let Some(declarator) = node.child_by_field_name("declarator") {
                parameters(declarator, scopes);
            }
            // The parameters and the body are one block.
            if let Some(body) = node.child_by_field_name("body") {
                children(body, scopes);
            }
            scopes.close();
        }
        "compound_statement" | "for_statement" => {
            scopes.open();
            children(node, scopes);
            scopes.close();
        }
        // `extern int x;` names the file's `x`.
        "declaration"
            if node
                .children(&mut node.walk())
                .any(|c| c.kind() == "storage_class_specifier" && scopes.is(c, "extern")) => {}
        "declaration" => {
            for declarator in node.children_by_field_name("declarator", &mut node.walk()) {
                declare(declarator, scopes);
            }
        }
        "identifier" => scopes.reference(node),
        _ => children(node, scopes),
    }
}

fn children(node: Node, scopes: &mut Scopes) {
    for child in node.children(&mut node.walk()) {
        visit(child, scopes);
    }
}

/// `x`, `*x`, `x[n]` or `x = value`. In C, unlike Go, `x` is in scope in its
/// own `value`. A function prototype declares no variable.
fn declare(declarator: Node, scopes: &mut Scopes) {
    match declarator.kind() {
        "identifier" => scopes.declare(declarator),
        "function_declarator" => {}
        _ => {
            let inner = declarator.child_by_field_name("declarator");
            if let Some(inner) = inner {
                declare(inner, scopes);
            }
            for child in declarator.named_children(&mut declarator.walk()) {
                if Some(child) != inner {
                    visit(child, scopes);
                }
            }
        }
    }
}

fn parameters(declarator: Node, scopes: &mut Scopes) {
    if let Some(list) = declarator.child_by_field_name("parameters") {
        for parameter in list.named_children(&mut list.walk()) {
            if let Some(name) = parameter.child_by_field_name("declarator") {
                declare(name, scopes);
            }
        }
    } else if let Some(inner) = declarator.child_by_field_name("declarator") {
        parameters(inner, scopes);
    }
}
