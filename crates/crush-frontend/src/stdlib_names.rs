//! Which names the pure standard library actually provides (crush-ast#630).
//!
//! A dotted call the compiler does not recognise lowers to a capability call,
//! so a typo like `str.slice(…)` used to compile and then fail at run time with
//! `not available in this host: str.slice` — and `crush-pkg check` told the
//! author to add `str.slice` to `[capabilities]`, which no host can grant.
//! Names under the pure stdlib's modules are not host authority: the stdlib
//! either has the function or it does not, and that is knowable at compile
//! time. [`unknown_function`] says so, with the nearest real name.
//!
//! Names outside those modules stay capabilities: `fs.`, `time.`, `net.`,
//! `env.`, `tcp.` and plugin exports depend on the host the program runs on, so
//! only the host can answer. `io.` and `sys.` are in the same group even
//! though the 0.13 runtime's own calls there are pure: hosts in the fleet
//! register their own functions under those namespaces (exosphere's capsule
//! runtime treats `sys.*` as capabilities; `sys.hostname`, `sys.cpu_count`,
//! `sys.env`, `io.input`, `io.readline` elsewhere), so a name the runtime lacks
//! may still exist where the program is run. The same goes for a name the
//! program declares itself (`@capabilities [str.mine]`): the checker leaves
//! declared names to the host rather than guessing.
//!
//! [`FUNCTIONS`] mirrors what `crush-lang-sdk`'s stdlib registers (checked
//! against 0.15.1 by listing `HostCaps::names()` after `stdlib::register`) plus the
//! names this crate lowers inline (`str.contains`, `math.power`, …), minus
//! `io.` and `sys.` for the reason above. Keeping it complete matters more than
//! keeping it small: a name missing here would turn a valid call into a compile
//! error.

use std::cmp::Ordering;

/// Modules whose functions only the pure stdlib defines. Anything else is host
/// authority (`fs`, `time`, `net`, `env`, `tcp`, `io`, `sys`, …) or a plugin's
/// namespace, where another host may register names this runtime lacks.
const MODULES: [&str; 5] = ["collections", "conv", "json", "math", "str"];

/// Every function those modules provide, dotted and sorted.
const FUNCTIONS: [&str; 79] = [
    "collections.all",
    "collections.any",
    "collections.chunk",
    "collections.entries",
    "collections.find",
    "collections.flatten",
    "collections.includes",
    "collections.keys",
    "collections.len",
    "collections.merge",
    "collections.pluck",
    "collections.reverse",
    "collections.sort_by",
    "collections.unique",
    "collections.values",
    "collections.zip",
    "conv.chr",
    "conv.ord",
    "conv.parse_float",
    "conv.parse_int",
    "conv.text",
    "conv.to_bool",
    "conv.to_float",
    "conv.to_int",
    "conv.to_str",
    "conv.type_of",
    "json.parse",
    "json.stringify",
    "json.stringify_pretty",
    "math.abs",
    "math.add",
    "math.atan2",
    "math.ceil",
    "math.cos",
    "math.exp",
    "math.floor",
    "math.floordiv",
    "math.floormod",
    "math.is_inf",
    "math.is_nan",
    "math.log",
    "math.log10",
    "math.max",
    "math.min",
    "math.pi",
    "math.pow",
    "math.power",
    "math.random",
    "math.random_int",
    "math.round",
    "math.seed",
    "math.sin",
    "math.sqrt",
    "math.tan",
    "math.truediv",
    "math.trunc",
    "str.byte_len",
    "str.char_at",
    "str.chr",
    "str.concat",
    "str.contains",
    "str.ends_with",
    "str.format",
    "str.index_of",
    "str.join",
    "str.len",
    "str.ord",
    "str.pad_left",
    "str.pad_right",
    "str.repeat",
    "str.replace",
    "str.split",
    "str.starts_with",
    "str.substring",
    "str.to_lower",
    "str.to_upper",
    "str.trim",
    "str.trim_end",
    "str.trim_start",
];

/// Names authors reach for that the stdlib has never had, and the function
/// they mean. Edit distance alone answers `str.slice` with `str.split` (two
/// edits) — closer in letters, but `slice` is the array/`seq` wording for
/// "take part of a value", and the string function it names is
/// `str.substring`. A conventional replacement beats a letter-wise one.
///
/// The map probes are language builtins, outside every module, so no letter-wise
/// neighbour can find them: `collections.has_key` used to suggest
/// `collections.keys` (#626).
const CONVENTIONAL: [(&str, &str); 5] = [
    ("str.slice", "str.substring"),
    ("collections.has", "has_key(map, key)"),
    ("collections.has_key", "has_key(map, key)"),
    ("collections.contains_key", "has_key(map, key)"),
    ("collections.get", "map_get(map, key, default)"),
];

/// How close a name has to be to count as a typo worth suggesting. Below this
/// the "closest" name is just the shortest word in the module and the hint
/// misleads (`math.frobnicate` → `math.trunc` is noise).
const MIN_SIMILARITY: f64 = 0.6;

/// `name` is a call in a pure stdlib module that the stdlib does not define:
/// the compile-error text, with the nearest real name when there is one.
/// `None` for a known function, a name outside those modules (a host
/// capability or a plugin export), and a name without a module.
pub(crate) fn unknown_function(name: &str) -> Option<String> {
    let (module, member) = name.split_once('.')?;
    if member.is_empty() || !MODULES.contains(&module) || FUNCTIONS.contains(&name) {
        return None;
    }
    let suggestion = CONVENTIONAL
        .iter()
        .find(|(misspelt, _)| *misspelt == name)
        .map(|(_, function)| *function)
        .or_else(|| nearest(name));
    Some(match suggestion {
        Some(suggestion) => format!("unknown function `{name}`; did you mean `{suggestion}`?"),
        None => format!("unknown function `{name}`"),
    })
}

/// The closest function in `name`'s own module, if any is close enough.
fn nearest(name: &str) -> Option<&'static str> {
    let module = name.split_once('.')?.0;
    FUNCTIONS
        .iter()
        .copied()
        .filter(|function| function.split_once('.').is_some_and(|(m, _)| m == module))
        .map(|function| {
            (
                function,
                similarity(name, function),
                shared_letters(name, function),
            )
        })
        .filter(|(_, score, _)| *score >= MIN_SIMILARITY)
        // Highest score first; between names as far away as each other, the one
        // keeping more characters in order (`has_key` → `keys`, not `any`),
        // then the shorter, then alphabetical — two runs over the same source
        // always suggest the same name.
        .min_by(
            |(left_name, left, left_shared), (right_name, right, right_shared)| {
                right
                    .partial_cmp(left)
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| right_shared.cmp(left_shared))
                    .then_with(|| left_name.len().cmp(&right_name.len()))
                    .then_with(|| left_name.cmp(right_name))
            },
        )
        .map(|(function, _, _)| function)
}

/// `1.0` for identical names, `0.0` for names with nothing in common.
fn similarity(left: &str, right: &str) -> f64 {
    let longest = left.chars().count().max(right.chars().count());
    if longest == 0 {
        return 1.0;
    }
    1.0 - (edit_distance(left, right) as f64 / longest as f64)
}

/// How many characters the two names share, in the order they appear (their
/// longest common subsequence) — the tie-break between equally distant names.
fn shared_letters(left: &str, right: &str) -> usize {
    let right: Vec<char> = right.chars().collect();
    let mut previous = vec![0; right.len() + 1];
    let mut current = vec![0; right.len() + 1];
    for left_char in left.chars() {
        for (col, right_char) in right.iter().enumerate() {
            current[col + 1] = if left_char == *right_char {
                previous[col] + 1
            } else {
                previous[col + 1].max(current[col])
            };
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()]
}

/// Levenshtein distance over characters (crush-ast#632: a byte offset would
/// count each multi-byte character as several edits).
fn edit_distance(left: &str, right: &str) -> usize {
    let right: Vec<char> = right.chars().collect();
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    let mut current = vec![0; right.len() + 1];
    for (row, left_char) in left.chars().enumerate() {
        current[0] = row + 1;
        for (col, right_char) in right.iter().enumerate() {
            let substitution = previous[col] + usize::from(left_char != *right_char);
            current[col + 1] = substitution
                .min(previous[col + 1] + 1)
                .min(current[col] + 1);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[right.len()]
}

#[cfg(test)]
mod tests {
    use super::unknown_function;

    #[test]
    fn stdlib_functions_are_known() {
        for name in [
            "str.substring",
            "str.starts_with",
            "collections.keys",
            "math.round",
            "conv.to_str",
            "json.stringify_pretty",
        ] {
            assert_eq!(unknown_function(name), None, "{name} is a stdlib function");
        }
    }

    #[test]
    fn host_and_plugin_namespaces_are_left_to_the_host() {
        for name in [
            "fs.cat",
            "time.now",
            "net.fetch",
            "env.get",
            "tcp.ping",
            "message_bus.publish",
            // Registered by the runtime, but other hosts extend these two
            // namespaces with names of their own.
            "io.print",
            "io.input",
            "sys.args",
            "sys.hostname",
            "str",
            "str.",
            "print",
        ] {
            assert_eq!(
                unknown_function(name),
                None,
                "{name} is not a stdlib module call"
            );
        }
    }

    #[test]
    fn a_typo_names_the_nearest_function() {
        assert_eq!(
            unknown_function("str.slice").as_deref(),
            Some("unknown function `str.slice`; did you mean `str.substring`?")
        );
        assert_eq!(
            unknown_function("collections.has_key").as_deref(),
            Some("unknown function `collections.has_key`; did you mean `has_key(map, key)`?")
        );
    }

    #[test]
    fn a_map_probe_names_the_builtin() {
        for (name, builtin) in [
            ("collections.has", "has_key(map, key)"),
            ("collections.contains_key", "has_key(map, key)"),
            ("collections.get", "map_get(map, key, default)"),
        ] {
            assert_eq!(
                unknown_function(name),
                Some(format!(
                    "unknown function `{name}`; did you mean `{builtin}`?"
                ))
            );
        }
    }

    #[test]
    fn a_name_with_no_neighbour_gets_no_suggestion() {
        assert_eq!(
            unknown_function("math.frobnicate").as_deref(),
            Some("unknown function `math.frobnicate`")
        );
        assert_eq!(
            unknown_function("str.zzzz").as_deref(),
            Some("unknown function `str.zzzz`")
        );
    }

    #[test]
    fn a_misspelt_known_function_still_gets_the_letter_wise_neighbour() {
        assert_eq!(
            unknown_function("str.substing").as_deref(),
            Some("unknown function `str.substing`; did you mean `str.substring`?")
        );
    }

    #[test]
    fn equally_distant_names_are_broken_by_the_shared_letters() {
        // Both are five edits away; `keys` keeps "key" in order.
        assert_eq!(
            super::edit_distance("collections.has_key", "collections.keys"),
            super::edit_distance("collections.has_key", "collections.any")
        );
        assert_eq!(
            super::shared_letters("collections.has_key", "collections.keys"),
            15
        );
        assert_eq!(
            super::shared_letters("collections.has_key", "collections.any"),
            14
        );
    }

    #[test]
    fn distance_counts_characters_not_bytes() {
        // `str.über` is one edit away from `str.über`; a byte-wise distance
        // would make every multi-byte character cost two or more.
        assert_eq!(super::edit_distance("str.uber", "str.über"), 1);
        assert_eq!(super::edit_distance("日本語", "日本語"), 0);
        assert_eq!(super::edit_distance("日本", "日"), 1);
    }
}
