//! `break` and `continue` that CAST can't say.
//!
//! CAST's jumps always act on the innermost loop and carry no value, so a
//! jump that means anything else is refused here before lowering.
use syn::visit::{self, Visit};

use crate::diagnostics::unsupported;

pub(crate) fn check(file: &syn::File) -> anyhow::Result<()> {
    let mut jumps = Jumps::default();
    jumps.visit_file(file);
    jumps.error.map_or(Ok(()), Err)
}

#[derive(Default)]
struct Jumps {
    /// The loops and labelled blocks around the current expression, innermost
    /// last: the label, and whether it is a loop.
    targets: Vec<(Option<String>, bool)>,
    error: Option<anyhow::Error>,
}

impl Jumps {
    fn inside(&mut self, label: Option<&syn::Label>, is_loop: bool, visit: impl FnOnce(&mut Self)) {
        let label = label.map(|label| label.name.ident.to_string());
        self.targets.push((label, is_loop));
        visit(self);
        self.targets.pop();
    }

    fn jump(&mut self, label: Option<&syn::Lifetime>) {
        let Some(label) = label else { return };
        let name = label.ident.to_string();
        let innermost = self.targets.iter().rposition(|(_, is_loop)| *is_loop);
        let named = self
            .targets
            .iter()
            .rposition(|(target, _)| target.as_ref() == Some(&name));
        if named != innermost {
            self.refuse(
                label.apostrophe,
                "jump",
                &format!("`'{name}` is not the innermost loop"),
            );
        }
    }

    fn refuse(&mut self, span: proc_macro2::Span, construct: &str, reason: &str) {
        self.error
            .get_or_insert_with(|| unsupported(span, construct, reason));
    }
}

impl<'ast> Visit<'ast> for Jumps {
    fn visit_expr_while(&mut self, e: &'ast syn::ExprWhile) {
        self.inside(e.label.as_ref(), true, |this| {
            visit::visit_expr_while(this, e)
        });
    }

    fn visit_expr_for_loop(&mut self, e: &'ast syn::ExprForLoop) {
        self.inside(e.label.as_ref(), true, |this| {
            visit::visit_expr_for_loop(this, e);
        });
    }

    fn visit_expr_loop(&mut self, e: &'ast syn::ExprLoop) {
        self.inside(e.label.as_ref(), true, |this| {
            visit::visit_expr_loop(this, e)
        });
    }

    fn visit_expr_block(&mut self, e: &'ast syn::ExprBlock) {
        self.inside(e.label.as_ref(), false, |this| {
            visit::visit_expr_block(this, e);
        });
    }

    fn visit_expr_break(&mut self, e: &'ast syn::ExprBreak) {
        self.jump(e.label.as_ref());
        if e.expr.is_some() {
            self.refuse(e.break_token.span, "`break`", "its value would be dropped");
        }
        visit::visit_expr_break(self, e);
    }

    fn visit_expr_continue(&mut self, e: &'ast syn::ExprContinue) {
        self.jump(e.label.as_ref());
    }
}
