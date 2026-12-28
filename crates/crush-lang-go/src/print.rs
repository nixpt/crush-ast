//! Operand spacing of `fmt.Println` and `fmt.Print`.

use std::collections::HashMap;

use anyhow::Result;
use crush_cast::Expression;

/// `fmt.Println` puts a space between all its operands; `io.print` puts
/// nothing there.
pub(crate) fn spaced(args: Vec<Expression>, meta: &HashMap<String, serde_json::Value>) -> Vec<Expression> {
    let mut out = Vec::with_capacity(args.len() * 2);
    for arg in args {
        if !out.is_empty() {
            out.push(space(meta));
        }
        out.push(arg);
    }
    out
}

fn space(meta: &HashMap<String, serde_json::Value>) -> Expression {
    Expression::StringLiteral {
        value: " ".to_string(),
        meta: meta.clone(),
    }
}

/// `fmt.Print` writes no newline, and puts a space between two operands only
/// when neither is a string.
pub(crate) fn print_operands(
    args: Vec<Expression>,
    meta: HashMap<String, serde_json::Value>,
) -> Result<Expression> {
    let mut parts: Vec<Expression> = Vec::with_capacity(args.len() * 2);
    for arg in args {
        let strings = parts.last().map(|left| (is_string(left), is_string(&arg)));
        match strings {
            None | Some((Some(true), _) | (_, Some(true))) => {}
            Some((Some(false), Some(false))) => parts.push(space(&meta)),
            Some(_) => anyhow::bail!(
                "go: `fmt.Print` needs to know which operands are strings to space them; \
                 use `fmt.Println` or join the strings with `+`"
            ),
        }
        parts.push(arg);
    }
    // `io.write` takes one argument.
    let empty = Expression::StringLiteral {
        value: String::new(),
        meta: meta.clone(),
    };
    let text = parts
        .into_iter()
        .fold(empty, |left, right| Expression::BinaryOp {
            operator: "+".to_string(),
            left: Box::new(left),
            right: Box::new(right),
            meta: meta.clone(),
        });
    Ok(Expression::CapabilityCall {
        name: "io.write".to_string(),
        args: vec![text],
        meta,
    })
}

/// Whether an operand is a string, when its form says so.
fn is_string(e: &Expression) -> Option<bool> {
    match e {
        Expression::StringLiteral { .. } => Some(true),
        Expression::IntLiteral { .. }
        | Expression::FloatLiteral { .. }
        | Expression::BoolLiteral { .. }
        | Expression::NullLiteral { .. } => Some(false),
        Expression::BinaryOp {
            operator,
            left,
            right,
            ..
        } if operator == "+" => is_string(left).or_else(|| is_string(right)),
        // Every other Go operator yields a number or a bool.
        Expression::BinaryOp { .. } => Some(false),
        _ => None,
    }
}
