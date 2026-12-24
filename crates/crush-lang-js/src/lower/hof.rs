//! Callback array methods: `map`, `filter`, `reduce`, `forEach`, `find`,
//! `some`, `every`, `sort(cmp)` … (CRUSH-zorro-20).
//!
//! Each method lowers to a call of a synthesized module function
//! (`__js_map` …) that loops over the array and calls the callback as an
//! ordinary function value, like the Map/Set helpers ([`super::host`]). A
//! capability can't do this: it would have to call back into the running
//! program. A plain call keeps the callback on the VM's own call stack, so
//! `throw`, `try` and closures work inside it as they do anywhere else. A
//! helper is emitted only when the module uses it.
//!
//! JS passes every callback `(element, index, array)` and ignores the
//! arguments it doesn't declare; a crush function value takes exactly its
//! parameters. A callback may be any expression, so its parameter count is
//! read at run time (`js.arity`), once per method call.
//!
//! What JS gives as `undefined` has no crush value yet (CRUSH-zorro-12) and
//! is a loud `throw`: `find` without a match, a callback with more parameters
//! than JS passes, an element that went away during `map` or `find`.

use crush_cast::{Expression as CastExpr, Function, Statement as CastStmt};

use super::Lower;
use super::host::{
    assign, binop, boolean, call, decl, func, idx, if_, inc, int, meta, null, push, ret, set_index,
    stmt, var, while_,
};
use crate::lower_common::{js_cap, length_of};

/// A callback method.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Hof {
    Map,
    FlatMap,
    Filter,
    ForEach,
    Find,
    FindIndex,
    Some,
    Every,
    Reduce,
    ReduceRight,
    Sort,
}

impl Hof {
    pub(super) fn js_name(self) -> &'static str {
        match self {
            Hof::Map => "map",
            Hof::FlatMap => "flatMap",
            Hof::Filter => "filter",
            Hof::ForEach => "forEach",
            Hof::Find => "find",
            Hof::FindIndex => "findIndex",
            Hof::Some => "some",
            Hof::Every => "every",
            Hof::Reduce => "reduce",
            Hof::ReduceRight => "reduceRight",
            Hof::Sort => "sort",
        }
    }

    fn is_reduce(self) -> bool {
        matches!(self, Hof::Reduce | Hof::ReduceRight)
    }

    /// Whether the call's value is always an array.
    pub(super) fn gives_array(self) -> bool {
        matches!(self, Hof::Map | Hof::FlatMap | Hof::Filter | Hof::Sort)
    }
}

/// The helper functions a module uses, by hidden name.
#[derive(Clone, Debug, Default)]
pub(super) struct HofFns {
    fns: std::collections::BTreeMap<Hof, String>,
    /// `sort`'s two inner functions: "does `x` sort before `y`", and the
    /// in-place sort of one short stretch.
    sort_less: String,
    sort_run: String,
}

impl Lower<'_> {
    /// `recv.m(callback)` (or `reduce(callback, initial)`), with the receiver
    /// already lowered: evaluated once, first, as in JS.
    pub(super) fn hof_call(
        &mut self,
        hof: Hof,
        recv: CastExpr,
        mut args: Vec<CastExpr>,
        m: super::Meta,
    ) -> CastExpr {
        let function = self.hof_fn(hof);
        let mut call_args = vec![recv];
        if hof.is_reduce() {
            // The initial value, and how many elements it stands in for: 0
            // when given, 1 when the first element is the initial value.
            let skip = if args.len() == 2 {
                0
            } else {
                args.push(null());
                1
            };
            call_args.extend(args);
            call_args.push(int(skip));
        } else {
            call_args.extend(args);
        }
        CastExpr::Call {
            function,
            args: call_args,
            meta: m,
        }
    }

    fn hof_fn(&mut self, hof: Hof) -> String {
        if let Some(name) = self.hof_fns.fns.get(&hof) {
            return name.clone();
        }
        let name = self.hidden(&format!("__js_{}", hof.js_name()));
        if hof == Hof::Sort {
            self.hof_fns.sort_less = self.hidden("__js_sort_less");
            self.hof_fns.sort_run = self.hidden("__js_sort_run");
        }
        self.hof_fns.fns.insert(hof, name.clone());
        name
    }
}

// ── Helper bodies ───────────────────────────────────────────────────────
//
// Parameters: `a` the array, `f` the callback. Hidden locals: `__n` the
// callback's parameter count, `__len` the length when the method started (JS
// never visits an element added later), `__i` the index, `__v` a callback's
// result.

fn text(value: String) -> CastExpr {
    CastExpr::StringLiteral {
        value,
        meta: meta(),
    }
}

fn throw(message: String) -> CastStmt {
    CastStmt::Throw {
        value: text(message),
        meta: meta(),
    }
}

fn if_else(condition: CastExpr, then_body: Vec<CastStmt>, else_body: Vec<CastStmt>) -> CastStmt {
    CastStmt::If {
        condition,
        then_body,
        else_body: Some(else_body),
        meta: meta(),
    }
}

fn empty() -> CastExpr {
    CastExpr::ArrayLiteral {
        elements: vec![],
        meta: meta(),
    }
}

fn type_is(value: CastExpr, ty: &str) -> CastExpr {
    binop(
        "==",
        js_cap("type_of", vec![value], meta()),
        text(ty.to_string()),
    )
}

fn truthy(value: CastExpr) -> CastExpr {
    js_cap("js.truthy", vec![value], meta())
}

fn undefined_error(what: String) -> CastStmt {
    throw(format!(
        "{what} is `undefined`, which is not supported by the JS walker yet (CRUSH-zorro-12)"
    ))
}

/// `__v = f(args…)` with the leading `__n` of `args`. The common counts come
/// first; `prologue` has refused anything above `args.len()`.
fn call_back(args: &[CastExpr]) -> CastStmt {
    let call_with = |n: usize| assign("__v", call("f", args[..n].to_vec()));
    // `reduce` and `sort` callbacks usually take 2 arguments, the others 1.
    let mut order: Vec<usize> = (0..=args.len()).collect();
    let usual = if args.len() == 3 { 1 } else { 2 };
    order.sort_by_key(|n| (*n != usual, *n == 0));
    let last = order.pop().expect("at least one count");
    order.into_iter().rev().fold(call_with(last), |rest, n| {
        if_else(
            binop("==", var("__n"), int(n as i64)),
            vec![call_with(n)],
            vec![rest],
        )
    })
}

/// Checks the receiver and the callback, then declares the shared locals.
fn prologue(hof: Hof, max_args: usize) -> Vec<CastStmt> {
    let name = hof.js_name();
    vec![
        if_else(
            type_is(var("a"), "array"),
            vec![],
            vec![throw(format!(
                "TypeError: `.{name}()` on a value that is not an array"
            ))],
        ),
        decl("__n", js_cap("js.arity", vec![var("f")], meta())),
        if_(
            binop(">", var("__n"), int(max_args as i64)),
            vec![undefined_error(format!(
                "a parameter past the {max_args} that `.{name}()` passes its callback"
            ))],
        ),
        decl("__len", length_of(var("a"), meta())),
        decl("__v", null()),
    ]
}

/// `(a[i], i, a)`, what every callback but `reduce`'s and `sort`'s gets.
fn element_args() -> [CastExpr; 3] {
    [var("__x"), var("__i"), var("a")]
}

/// Is `a[__i]` still there? The callback may have shortened the array.
fn present() -> CastExpr {
    binop("<", var("__i"), length_of(var("a"), meta()))
}

/// `for (__i = 0; __i < __len; __i++) { __x = a[__i]; __v = f(…); after }`.
/// An element the callback removed is skipped, or refused when JS would show
/// its place as `undefined` or a hole.
fn each(hof: Hof, after: Vec<CastStmt>) -> Vec<CastStmt> {
    let mut visit = vec![
        decl("__x", idx(var("a"), var("__i"))),
        call_back(&element_args()),
    ];
    visit.extend(after);
    let step = if matches!(hof, Hof::Map | Hof::Find | Hof::FindIndex) {
        if_else(
            present(),
            visit,
            vec![undefined_error(format!(
                "an element that `.{}()`'s callback removed from the array",
                hof.js_name()
            ))],
        )
    } else {
        if_(present(), visit)
    };
    vec![
        decl("__i", int(0)),
        while_(binop("<", var("__i"), var("__len")), vec![step, inc("__i")]),
    ]
}

fn element_method(
    hof: Hof,
    before: Vec<CastStmt>,
    after: Vec<CastStmt>,
    end: CastStmt,
) -> Function {
    let mut body = prologue(hof, 3);
    body.extend(before);
    body.extend(each(hof, after));
    body.push(end);
    func(&["a", "f"], body)
}

fn reduce(hof: Hof) -> Function {
    let right = hof == Hof::ReduceRight;
    let last = || binop("-", var("__len"), int(1));
    let mut body = prologue(hof, 4);
    body.push(if_(
        binop("==", var("__skip"), int(1)),
        vec![
            if_(
                binop("==", var("__len"), int(0)),
                vec![throw(
                    "TypeError: Reduce of empty array with no initial value".to_string(),
                )],
            ),
            assign("acc", idx(var("a"), if right { last() } else { int(0) })),
        ],
    ));
    let visit = if_(
        present(),
        vec![
            call_back(&[var("acc"), idx(var("a"), var("__i")), var("__i"), var("a")]),
            assign("acc", var("__v")),
        ],
    );
    if right {
        body.push(decl("__i", binop("-", last(), var("__skip"))));
        body.push(while_(
            binop(">=", var("__i"), int(0)),
            vec![visit, assign("__i", binop("-", var("__i"), int(1)))],
        ));
    } else {
        body.push(decl("__i", var("__skip")));
        body.push(while_(
            binop("<", var("__i"), var("__len")),
            vec![visit, inc("__i")],
        ));
    }
    body.push(ret(var("acc")));
    func(&["a", "f", "acc", "__skip"], body)
}

/// Arrays shorter than this sort in one stretch, as in V8's TimSort, so a
/// comparator sees the same pairs in the same order as in node.
const SORT_STRETCH: i64 = 64;
/// The stretches of a longer array, merged pairwise.
const SORT_CHUNK: i64 = 32;

/// `f(x, y) < 0`, the only question a sort asks. The result converts to a
/// number as in JS (`true` is 1); NaN and null are not below 0.
fn sort_less() -> Function {
    func(
        &["f", "__n", "x", "y"],
        vec![
            decl("__v", null()),
            call_back(&[var("x"), var("y")]),
            ret(binop(
                "<",
                js_cap("js.add", vec![var("__v"), int(0)], meta()),
                int(0),
            )),
        ],
    )
}

/// Sort `t[lo..hi]` in place: find the run it starts with (reversing a
/// strictly descending one), then insert the rest by binary search.
fn sort_run(less: &str) -> Function {
    let at = |i: CastExpr| idx(var("t"), i);
    let plus1 = |name: &str| binop("+", var(name), int(1));
    let minus1 = |name: &str| binop("-", var(name), int(1));
    let before = |x: CastExpr, y: CastExpr| call(less, vec![var("f"), var("__n"), x, y]);
    func(
        &["t", "lo", "hi", "f", "__n"],
        vec![
            if_(
                binop("<", binop("-", var("hi"), var("lo")), int(2)),
                vec![ret(null())],
            ),
            // The run: [lo, __end).
            decl("__end", plus1("lo")),
            decl("__desc", before(at(var("__end")), at(var("lo")))),
            assign("__end", plus1("__end")),
            decl("__more", boolean(true)),
            while_(
                var("__more"),
                vec![if_else(
                    binop("<", var("__end"), var("hi")),
                    vec![if_else(
                        binop(
                            "==",
                            before(at(var("__end")), at(minus1("__end"))),
                            var("__desc"),
                        ),
                        vec![assign("__end", plus1("__end"))],
                        vec![assign("__more", boolean(false))],
                    )],
                    vec![assign("__more", boolean(false))],
                )],
            ),
            if_(
                var("__desc"),
                vec![
                    decl("__l", var("lo")),
                    decl("__r", minus1("__end")),
                    while_(
                        binop("<", var("__l"), var("__r")),
                        vec![
                            decl("__x", at(var("__l"))),
                            set_index("t", var("__l"), at(var("__r"))),
                            set_index("t", var("__r"), var("__x")),
                            inc("__l"),
                            assign("__r", minus1("__r")),
                        ],
                    ),
                ],
            ),
            // Insert the rest.
            while_(
                binop("<", var("__end"), var("hi")),
                vec![
                    decl("__p", at(var("__end"))),
                    decl("__left", var("lo")),
                    decl("__right", var("__end")),
                    while_(
                        binop("<", var("__left"), var("__right")),
                        vec![
                            decl(
                                "__mid",
                                binop(
                                    "+",
                                    var("__left"),
                                    binop("/", binop("-", var("__right"), var("__left")), int(2)),
                                ),
                            ),
                            if_else(
                                before(var("__p"), at(var("__mid"))),
                                vec![assign("__right", var("__mid"))],
                                vec![assign("__left", plus1("__mid"))],
                            ),
                        ],
                    ),
                    decl("__k", var("__end")),
                    while_(
                        binop(">", var("__k"), var("__left")),
                        vec![
                            set_index("t", var("__k"), at(minus1("__k"))),
                            assign("__k", minus1("__k")),
                        ],
                    ),
                    set_index("t", var("__left"), var("__p")),
                    inc("__end"),
                ],
            ),
            ret(null()),
        ],
    )
}

/// `a.sort(f)`: sorts a copy and writes it back, stable, in place.
fn sort(less: &str, run: &str) -> Function {
    let at = |i: &str| idx(var("__t"), var(i));
    let min_len = |name: &str, value: CastExpr| {
        vec![
            decl(name, value),
            if_(
                binop(">", var(name), var("__len")),
                vec![assign(name, var("__len"))],
            ),
        ]
    };
    let mut body = prologue(Hof::Sort, 2);
    body.extend([
        decl("__t", empty()),
        decl("__i", int(0)),
        while_(
            binop("<", var("__i"), var("__len")),
            vec![push("__t", idx(var("a"), var("__i"))), inc("__i")],
        ),
        decl("__w", var("__len")),
        if_(
            binop(">=", var("__len"), int(SORT_STRETCH)),
            vec![assign("__w", int(SORT_CHUNK))],
        ),
        decl("__lo", int(0)),
        while_(
            binop("<", var("__lo"), var("__len")),
            min_len("__hi", binop("+", var("__lo"), var("__w")))
                .into_iter()
                .chain([
                    stmt(call(
                        run,
                        vec![var("__t"), var("__lo"), var("__hi"), var("f"), var("__n")],
                    )),
                    assign("__lo", var("__hi")),
                ])
                .collect(),
        ),
    ]);
    let take = |i: &str| vec![push("__out", at(i)), inc(i)];
    let merge = min_len("__mid", binop("+", var("__lo"), var("__w")))
        .into_iter()
        .chain(min_len("__hi", binop("+", var("__mid"), var("__w"))))
        .chain([
            decl("__l", var("__lo")),
            decl("__r", var("__mid")),
            while_(
                binop("<", var("__l"), var("__mid")),
                vec![if_else(
                    binop("<", var("__r"), var("__hi")),
                    vec![if_else(
                        // The right one only when it sorts strictly before:
                        // equal elements keep their order.
                        call(less, vec![var("f"), var("__n"), at("__r"), at("__l")]),
                        take("__r"),
                        take("__l"),
                    )],
                    take("__l"),
                )],
            ),
            while_(binop("<", var("__r"), var("__hi")), take("__r")),
            assign("__lo", var("__hi")),
        ])
        .collect();
    body.extend([
        while_(
            binop("<", var("__w"), var("__len")),
            vec![
                decl("__out", empty()),
                assign("__lo", int(0)),
                while_(binop("<", var("__lo"), var("__len")), merge),
                assign("__t", var("__out")),
                assign("__w", binop("+", var("__w"), var("__w"))),
            ],
        ),
        assign("__i", int(0)),
        while_(
            binop("<", var("__i"), var("__len")),
            vec![set_index("a", var("__i"), at("__i")), inc("__i")],
        ),
        ret(var("a")),
    ]);
    func(&["a", "f"], body)
}

/// The helpers a module uses.
pub(super) fn helpers(used: &HofFns) -> Vec<(String, Function)> {
    let out = || vec![decl("__out", empty())];
    let mut all = Vec::new();
    for (hof, name) in &used.fns {
        let f = match hof {
            Hof::Map => element_method(
                *hof,
                out(),
                vec![push("__out", var("__v"))],
                ret(var("__out")),
            ),
            // One level of the callback's arrays is spliced in.
            Hof::FlatMap => element_method(
                *hof,
                out(),
                vec![if_else(
                    type_is(var("__v"), "array"),
                    vec![
                        decl("__k", int(0)),
                        while_(
                            binop("<", var("__k"), length_of(var("__v"), meta())),
                            vec![push("__out", idx(var("__v"), var("__k"))), inc("__k")],
                        ),
                    ],
                    vec![push("__out", var("__v"))],
                )],
                ret(var("__out")),
            ),
            Hof::Filter => element_method(
                *hof,
                out(),
                vec![if_(truthy(var("__v")), vec![push("__out", var("__x"))])],
                ret(var("__out")),
            ),
            Hof::ForEach => element_method(*hof, vec![], vec![], ret(null())),
            Hof::Find => element_method(
                *hof,
                vec![],
                vec![if_(truthy(var("__v")), vec![ret(var("__x"))])],
                undefined_error("the result of `.find()` without a match".to_string()),
            ),
            Hof::FindIndex => element_method(
                *hof,
                vec![],
                vec![if_(truthy(var("__v")), vec![ret(var("__i"))])],
                ret(int(-1)),
            ),
            Hof::Some => element_method(
                *hof,
                vec![],
                vec![if_(truthy(var("__v")), vec![ret(boolean(true))])],
                ret(boolean(false)),
            ),
            Hof::Every => element_method(
                *hof,
                vec![],
                vec![if_else(
                    truthy(var("__v")),
                    vec![],
                    vec![ret(boolean(false))],
                )],
                ret(boolean(true)),
            ),
            Hof::Reduce | Hof::ReduceRight => reduce(*hof),
            Hof::Sort => {
                all.push((used.sort_less.clone(), sort_less()));
                all.push((used.sort_run.clone(), sort_run(&used.sort_less)));
                sort(&used.sort_less, &used.sort_run)
            }
        };
        all.push((name.clone(), f));
    }
    all
}
