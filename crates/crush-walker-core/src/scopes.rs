//! Block scope for tree-sitter walkers.
//!
//! Every engine keys a function's locals by name, so `x := 1; { x := 2 }`
//! lowered as written would store both in one slot. A walker runs over its
//! tree once with [`Scopes`] before it lowers, and [`BaseWalker::text`] then
//! gives an inner binding a storage name of its own. A name is changed only
//! when it hides an outer one, so other programs lower exactly as before.
//!
//! [`BaseWalker::text`]: crate::BaseWalker::text

use std::collections::HashMap;
use std::ops::Range;

use tree_sitter::Node;

/// The storage names of the identifiers that need one, by position.
#[derive(Debug, Default, Clone)]
pub struct Renames(HashMap<Range<usize>, String>);

impl Renames {
    pub(crate) fn get(&self, node: Node) -> Option<&str> {
        self.0.get(&node.byte_range()).map(String::as_str)
    }
}

/// The scopes open at one point of a program, innermost last.
pub struct Scopes<'s> {
    source: &'s str,
    /// Source name to storage name.
    open: Vec<HashMap<String, String>>,
    count: usize,
    renames: Renames,
}

impl<'s> Scopes<'s> {
    /// Starts with the file's own scope open.
    pub fn new(source: &'s str) -> Self {
        Self {
            source,
            open: vec![HashMap::new()],
            count: 0,
            renames: Renames::default(),
        }
    }

    pub fn open(&mut self) {
        self.open.push(HashMap::new());
    }

    pub fn close(&mut self) {
        self.open.pop();
    }

    /// `node` is an identifier bound in the innermost scope. Binding a name
    /// twice in one scope keeps its first storage.
    pub fn declare(&mut self, node: Node) {
        let name = &self.source[node.byte_range()];
        let hides = self.open.iter().any(|scope| scope.contains_key(name));
        let bound_here = self.open.last().is_some_and(|s| s.contains_key(name));
        if !bound_here {
            let storage = if hides {
                self.fresh(name)
            } else {
                name.to_string()
            };
            if let Some(scope) = self.open.last_mut() {
                scope.insert(name.to_string(), storage);
            }
        }
        self.reference(node);
    }

    /// `node` is an identifier that reads or writes a variable.
    pub fn reference(&mut self, node: Node) {
        let name = &self.source[node.byte_range()];
        let storage = self.open.iter().rev().find_map(|scope| scope.get(name));
        if let Some(storage) = storage.filter(|storage| *storage != name) {
            self.renames.0.insert(node.byte_range(), storage.clone());
        }
    }

    /// Whether the source text of `node` is `name`.
    pub fn is(&self, node: Node, name: &str) -> bool {
        &self.source[node.byte_range()] == name
    }

    pub fn finish(self) -> Renames {
        self.renames
    }

    fn fresh(&mut self, name: &str) -> String {
        loop {
            self.count += 1;
            let storage = format!("{name}__{}", self.count);
            if !self.source.contains(&storage) {
                return storage;
            }
        }
    }
}
