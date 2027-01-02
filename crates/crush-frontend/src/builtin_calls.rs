//! A bare call of a builtin whose name the same Crush file gives to a function
//! of its own (CRUSH-191).
//!
//! `Compiler::compile_call` takes `len(…)`, `print(…)` and a few more names
//! before it looks at the program's functions, so with `fn len(x)` in the file
//! `len(xs)` ran the builtin and the function was ignored without a word. The
//! call is refused here instead, as part of parsing Crush source: the other
//! languages' walkers decide for themselves what a name means, and an imported
//! file's functions get names of their own (`import_system`), so neither is
//! affected.

use std::collections::{HashMap, HashSet};

use crush_cast::Function;
use serde_json::Value;

use crate::parser::ParseError;

/// Whether `compile_call` lowers a bare call `name(…)` to the builtin even in a
/// program with a function of that name. The builtins added later
/// (`parallel_map`, `has_key`, `map_get`) give way to it.
fn always_builtin(name: &str) -> bool {
    matches!(
        name,
        "len"
            | "print"
            | "range"
            | "make_range"
            | "arr_get"
            | "arr_set"
            | "ai_synthesize"
            | "ai_semantic_match"
    )
}

/// The calls in one Crush file that would run a builtin although the file
/// defines a function of that name, in source order. `functions` is the parsed
/// file, its top-level statements already in `main`.
pub(crate) fn shadowed_builtin_calls(functions: &HashMap<String, Function>) -> Vec<ParseError> {
    let defined: HashMap<&str, usize> = functions
        .iter()
        .filter(|(name, _)| always_builtin(name))
        .map(|(name, f)| (name.as_str(), number(f.meta.get("line"))))
        .collect();
    if defined.is_empty() {
        return Vec::new();
    }
    let mut calls = Calls {
        defined,
        found: Vec::new(),
    };
    for func in functions.values() {
        let mut locals = func.params.iter().map(|(name, _)| name.clone()).collect();
        for stmt in &func.body {
            if let Ok(stmt) = serde_json::to_value(stmt) {
                calls.visit(&stmt, &mut locals);
            }
        }
    }
    calls.found.sort_unstable();
    calls
        .found
        .into_iter()
        .map(|(line, col, name)| ParseError::UnexpectedToken {
            line,
            col,
            msg: format!(
                "`{name}` is a builtin, so this call would run the builtin and not the \
                 `fn {name}` defined at line {}; rename the function",
                calls.defined[name.as_str()]
            ),
        })
        .collect()
}

fn number(v: Option<&Value>) -> usize {
    v.and_then(Value::as_u64).unwrap_or(0) as usize
}

struct Calls<'a> {
    /// Functions of the file with a builtin's name, and the line of each.
    defined: HashMap<&'a str, usize>,
    /// Line, column and name of each refused call.
    found: Vec<(usize, usize, String)>,
}

/// The children to visit first, in this order, where the order decides which
/// names are bound: a node's other children come after them.
const FIRST: [&str; 5] = ["condition", "iterable", "expression", "value", "then_body"];

impl Calls<'_> {
    /// `locals` are the names bound so far. A call of one is a call of the
    /// variable's value, as in `Compiler::compile_call`, and as there a name
    /// stays bound to the end of its function, except those of a `match` arm,
    /// a `catch` and a lambda.
    fn visit(&mut self, node: &Value, locals: &mut HashSet<String>) {
        let obj = match node {
            Value::Object(obj) => obj,
            Value::Array(items) => {
                return items.iter().for_each(|item| self.visit(item, locals));
            }
            _ => return,
        };
        let field = |key: &str| obj.get(key).and_then(Value::as_str).map(str::to_string);
        let ty = obj.get("type").and_then(Value::as_str);
        match ty {
            Some("VarDecl") | Some("Identifier") => locals.extend(field("name")),
            Some("Assign") => locals.extend(field("target")),
            Some("For") => {
                // The iterable is evaluated before the variable exists.
                self.visit(&obj["iterable"], locals);
                locals.extend(field("variable"));
                self.visit(&obj["body"], locals);
                return;
            }
            Some("TryCatch") => {
                self.visit(&obj["body"], locals);
                let added = field("error_var").filter(|name| locals.insert(name.clone()));
                self.visit(&obj["handler"], locals);
                if let Some(name) = added {
                    locals.remove(&name);
                }
                return;
            }
            Some("Call") => {
                if let Some(name) = field("function")
                    && self.defined.contains_key(name.as_str())
                    && !locals.contains(&name)
                {
                    let at = |key: &str| number(obj.get("meta").and_then(|m| m.get(key)));
                    self.found.push((at("line"), at("col"), name));
                }
            }
            _ => {}
        }
        // A lambda or a method: its parameters and locals are its own. A
        // lambda also sees the variables around it, a method does not.
        if let Some(params) = obj.get("params").and_then(Value::as_array) {
            let mut inner = if ty == Some("Lambda") {
                locals.clone()
            } else {
                HashSet::new()
            };
            inner.extend(
                params
                    .iter()
                    .filter_map(|p| p.get(0).and_then(Value::as_str).map(str::to_string)),
            );
            if let Some(body) = obj.get("body") {
                self.visit(body, &mut inner);
            }
            return;
        }
        // A `match` arm.
        if let (Some(pattern), Some(body)) = (obj.get("pattern"), obj.get("body")) {
            let before = locals.clone();
            self.visit(pattern, locals);
            let bound: Vec<String> = locals.difference(&before).cloned().collect();
            self.visit(body, locals);
            for name in bound {
                locals.remove(&name);
            }
            return;
        }
        for key in FIRST {
            if let Some(child) = obj.get(key) {
                self.visit(child, locals);
            }
        }
        for (key, child) in obj {
            if key != "meta" && !FIRST.contains(&key.as_str()) {
                self.visit(child, locals);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::always_builtin;
    use crate::parser::Parser;
    use crate::walker_intrinsics::BUILTINS;

    /// [`always_builtin`] says what `compile_call` does, for every builtin
    /// name a function can have.
    #[test]
    fn always_builtin_agrees_with_the_compiler() {
        for (name, argc) in BUILTINS.iter().map(|b| (b.name, b.min_args)) {
            if name.contains('.') {
                continue;
            }
            let params = ["a", "b", "c"][..argc].join(", ");
            let args = ["\"a\"", "\"b\"", "2"][..argc].join(", ");
            // `parse_module` does not refuse the call, so it gets compiled.
            let (program, _) = Parser::parse_module(&format!(
                "fn {name}({params}) {{ return 1 }}\nfn main() {{ return {name}({args}) }}\n"
            ))
            .unwrap_or_else(|e| panic!("{name}: {e:?}"));
            let casm = crate::compile_cast(&program).unwrap_or_else(|e| panic!("{name}: {e}"));
            let calls_function = casm.functions["main"]
                .body
                .iter()
                .any(|i| i.op == "call" && i.args["function"] == name);
            assert_eq!(always_builtin(name), !calls_function, "{name}");
        }
    }
}
