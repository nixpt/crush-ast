//! Which variable each Go identifier names, for [`BaseWalker`].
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
        "function_declaration" | "method_declaration" | "func_literal" => {
            scopes.open();
            for field in ["receiver", "parameters", "result"] {
                if let Some(list) = node.child_by_field_name(field) {
                    parameters(list, scopes);
                }
            }
            // The parameters and the body are one block.
            if let Some(body) = node.child_by_field_name("body") {
                children(body, scopes);
            }
            scopes.close();
        }
        // `if x := f(); x > 0 {} else {}`: `x` lives until the `else` ends.
        "block"
        | "if_statement"
        | "for_statement"
        | "expression_switch_statement"
        | "type_switch_statement"
        | "expression_case"
        | "type_case"
        | "default_case"
        | "communication_case" => {
            scopes.open();
            children(node, scopes);
            scopes.close();
        }
        // The right side runs before the names exist: `x := x + 1`.
        "short_var_declaration" => bind(node, "right", "left", scopes),
        "range_clause" if node.children(&mut node.walk()).any(|c| c.kind() == ":=") => {
            bind(node, "right", "left", scopes);
        }
        "var_spec" | "const_spec" => bind(node, "value", "name", scopes),
        "identifier" => scopes.reference(node),
        _ => children(node, scopes),
    }
}

fn children(node: Node, scopes: &mut Scopes) {
    for child in node.children(&mut node.walk()) {
        visit(child, scopes);
    }
}

fn bind(node: Node, value: &str, names: &str, scopes: &mut Scopes) {
    if let Some(value) = node.child_by_field_name(value) {
        visit(value, scopes);
    }
    for name in node.children_by_field_name(names, &mut node.walk()) {
        declare(name, scopes);
    }
}

fn parameters(list: Node, scopes: &mut Scopes) {
    for parameter in list.named_children(&mut list.walk()) {
        for name in parameter.children_by_field_name("name", &mut parameter.walk()) {
            declare(name, scopes);
        }
    }
}

/// An identifier, or a list of them. `_` names nothing.
fn declare(names: Node, scopes: &mut Scopes) {
    if names.kind() == "identifier" && !scopes.is(names, "_") {
        scopes.declare(names);
    }
    for name in names.named_children(&mut names.walk()) {
        declare(name, scopes);
    }
}
