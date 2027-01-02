use anyhow::{Result, bail};
use casm::debug_info::{DebugInfo, SourceLocation};
use casm::{Function as CasmFunction, Instruction, Manifest, OpCode, Program as CasmProgram};
use crush_cast::*;
use std::collections::{HashMap, HashSet};

/// Device-side GPU intrinsics lowered to `ptx_*` CASM ops (CRUSH-zorro-3). Host-side
/// `gpu.launch` is deliberately NOT here: it stays an ordinary capability call.
const GPU_INTRINSICS: &[&str] = &[
    "gpu.thread_idx",
    "gpu.block_idx",
    "gpu.block_dim",
    "gpu.global_id",
    "gpu.load_f32",
    "gpu.store_f32",
    "gpu.f32",
];

/// Host capabilities that are invoked in *method form* on a declared receiver
/// (`xs.arr_slice(1, 3)`, `zs.arr_set(1, 7)`, `xs.push(x)`): every dot-less
/// name in the VM's capability registry (`crush-vm/src/caps.rs`), which the
/// runtime applies as `(receiver, arg1, …)`. Dotted names (`fs.read`,
/// `io.print`, …) are namespaced and never appear as a member of a declared
/// variable, so they are not here.
///
/// CRUSH-362: any *other* dotted call on a declared variable is a member call
/// whose receiver's type isn't statically known (a local can hold a struct
/// instance or a map), so it lowers to `call_member` and resolves at run time
/// — never to a host capability named after the field (that is what made
/// `h.add(41)` refuse with "not available in this host: add"). The
/// `method_call_receiver_capabilities_agree` test in crush-lang-sdk fails
/// when this list and the VM registry drift apart.
const RECEIVER_CAPABILITIES: &[&str] = &[
    "parallel_map",
    "append",
    "push",
    "arr_set",
    "arr_get",
    "arr_slice",
    "make_range",
    // CRUSH-391's method form `xs.pop()` (cap_call "pop", lowered to the
    // element-only POP op).
    "pop",
    // CRUSH-347's method forms `m.has_key(k)` / `m.map_get(k, d)` — same
    // cap_call lowering as the call forms, receiver as the first argument.
    "has_key",
    "map_get",
];

pub type CompileError = anyhow::Error;

pub struct Compiler {
    all_permissions: HashSet<String>,
    temp_counter: usize,
    loop_stack: Vec<LoopInfo>,
    last_debug_info: Option<DebugInfo>,
    local_functions: HashSet<String>,
    /// Variable names declared in the current function scope (from VarDecl / Assign).
    declared_vars: HashSet<String>,
    /// Local variables in the current function scope that are provably bound
    /// only to primitive values (int/float/bool/str/null/array literals and
    /// array-returning ops on such locals, never maps, structs, parameters,
    /// loop/catch/pattern bindings, or boxed closure cells). Only these
    /// qualify for the §9.1 rule-5 `RECEIVER_CAPABILITIES` fast path; every
    /// other receiver lowers unconditionally to `call_member` (#559).
    provably_primitive: HashSet<String>,
    /// When true, every function whose name appears in an `Invariant`'s
    /// `applies_to` list AND that has a non-empty `check_source` gets a
    /// `cap_call "invariant.evaluate"` instruction prepended, AFTER the
    /// parameter stores (so the call may read function arguments). Off by
    /// default; toggle via [`Compiler::with_invariant_runtime`].
    invariant_runtime: bool,
    lambdas: HashMap<String, CasmFunction>,
    /// While compiling a lambda body: the enclosing scopes' variables. Lambdas are
    /// lifted to plain functions with no environment, so touching one of these
    /// from inside a lambda is a capture we can't honour yet (CRUSH-251) — it is
    /// reported at compile time instead of faulting at run time.
    lambda_outer_vars: Vec<HashSet<String>>,
    /// CRUSH-251 step 1: `let f = |x| ..` binds `f` to a uniquely lifted
    /// `__lambda_N_f` in the current scope (one map per function / lambda
    /// body, innermost last). Lambdas used to be lifted *as* `f`, so two
    /// functions' `let h = ..` lambdas overwrote each other and a `let f`
    /// lambda replaced a top-level `fn f` program-wide. `None` is a tombstone:
    /// `f` is bound to something else in that scope (`let f = 5`, a parameter
    /// named `f`), so an outer alias must not be found through it.
    lambda_aliases: Vec<HashMap<String, Option<String>>>,
    /// Program-wide counter for unique lambda names.
    lambda_counter: usize,
    /// Every CASM function (or lambda) created while compiling the current
    /// top-level function, itself included: what inherits its owner package
    /// (V3b, #522).
    created_fns: Vec<String>,
    /// Names bound more than once in the top-level function being compiled
    /// (see `rebound_names_json`): a lambda bound to one gets no alias.
    rebound: HashSet<String>,
    /// Arity of every program function (top-level and nested defs), for
    /// `make_closure` when a function's name is used as a value.
    function_arity: HashMap<String, usize>,
    /// CRUSH-251 step 3: variables of the function being compiled that some
    /// closure captures by reference (see `boxed_names`). Their slots hold a
    /// cell; loads and stores go through it (`load_cell` / `store_cell`).
    boxed: HashSet<String>,
    /// Names each enclosing scope binds (function, then lambda bodies,
    /// innermost last) — what a lambda can capture.
    scopes: Vec<HashSet<String>>,
    /// COSM K1.2 (CRUSH-zorro-41): the module the last compiled program's
    /// `struct` / `impl` / `trait` declarations lowered to.
    cosm: Option<crush_cosm::CosmModule>,
    /// Names of methods (with `self`) defined in the program's `impl`s. A
    /// `x.m(…)` call naming one compiles to `call_member` (COSM K1.4): the
    /// method resolves on the receiver's Kind, never as the global
    /// capability `m`.
    receiver_methods: std::collections::BTreeSet<String>,
    /// Stack of active `enter_try` guards lexically enclosing the code being
    /// compiled — both ordinary `try`/`catch` blocks and structured-concurrency
    /// `scope { ... }` frames (issue #176, #725). Keeping them in one ordered
    /// stack lets `return`/`break`/`continue` unwind guards in exact LIFO
    /// order, popping every `try` guard and draining every `scope` frame with
    /// its own guard already removed. Reset to empty while compiling a lambda
    /// body: the lambda is a separate function, and its `return` must not
    /// unwind or drain the enclosing function's guards.
    try_stack: Vec<TryKind>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TryKind {
    Try,
    Scope,
}

struct LoopInfo {
    continue_target: usize,
    continue_indices: Vec<usize>,
    break_indices: Vec<usize>,
    try_depth: usize,
}

impl Default for Compiler {
    fn default() -> Self {
        Self::new()
    }
}

impl Compiler {
    pub fn new() -> Self {
        Self {
            all_permissions: HashSet::new(),
            temp_counter: 0,
            loop_stack: Vec::new(),
            last_debug_info: None,
            local_functions: HashSet::new(),
            declared_vars: HashSet::new(),
            provably_primitive: HashSet::new(),
            invariant_runtime: false,
            lambdas: HashMap::new(),
            lambda_outer_vars: Vec::new(),
            lambda_aliases: Vec::new(),
            lambda_counter: 0,
            created_fns: Vec::new(),
            rebound: HashSet::new(),
            function_arity: HashMap::new(),
            boxed: HashSet::new(),
            scopes: Vec::new(),
            cosm: None,
            receiver_methods: Default::default(),
            try_stack: Vec::new(),
        }
    }

    /// The COSM module of the last compiled program (COSM K1.2): `None` when
    /// it declares no struct, impl or trait.
    pub fn cosm_module(&self) -> Option<&crush_cosm::CosmModule> {
        self.cosm.as_ref()
    }

    /// Emit `exit_try` (and `scope_drain` for `TryKind::Scope`) for every
    /// guard above `from_depth`, innermost first, so `return`/`break`/`continue`
    /// never leak a `try` handler or drain a `scope` while its guard is live.
    fn emit_unwind(
        &mut self,
        from_depth: usize,
        instrs: &mut Vec<Instruction>,
        meta: &HashMap<String, serde_json::Value>,
    ) {
        let kinds: Vec<TryKind> = self.try_stack[from_depth..].iter().rev().copied().collect();
        for kind in kinds {
            instrs.push(self.create_instr("exit_try", serde_json::json!({}), meta));
            if kind == TryKind::Scope {
                instrs.push(self.create_instr("scope_drain", serde_json::json!({}), meta));
            }
        }
    }

    /// The program's Kind named `name` (COSM K1.4).
    fn kind(&self, name: &str) -> Option<&crush_cosm::KindDecl> {
        self.cosm.as_ref().and_then(|m| m.kind(name))
    }

    /// Whether the program declares a `value(copy)` / `value(move)` Kind: then
    /// assignment, argument passing and `return` copy the value (`copy` — a
    /// no-op on anything but an instance of such a Kind). The compiler doesn't
    /// know a variable's Kind statically, so with no such Kind in the program
    /// it emits nothing and every other program compiles exactly as before.
    fn copies_values(&self) -> bool {
        self.cosm.as_ref().is_some_and(|m| {
            m.kinds.iter().any(|k| {
                matches!(
                    k.semantics,
                    crush_cosm::Semantics::Value(
                        crush_cosm::ValueMode::Copy | crush_cosm::ValueMode::Move
                    )
                )
            })
        })
    }

    /// `copy` after a value that is assigned, passed or returned (see
    /// [`Compiler::copies_values`]).
    fn emit_value_copy(
        &self,
        instrs: &mut Vec<Instruction>,
        meta: &HashMap<String, serde_json::Value>,
    ) {
        if self.copies_values() {
            instrs.push(self.create_instr("copy", serde_json::json!({}), meta));
        }
    }

    /// An argument: the expression, copied if it is a value-semantics instance.
    fn compile_arg(&mut self, arg: &Expression, instrs: &mut Vec<Instruction>) -> Result<()> {
        self.compile_expr(arg, instrs)?;
        self.emit_value_copy(instrs, &HashMap::new());
        Ok(())
    }

    /// The Kind `C(…)` constructs: a Kind built by a constructor function
    /// (`@kind(construct: ctor(f) | js_new(f) | py_new_init(…))`), when no
    /// function of that name shadows it.
    fn constructed_kind(&self, function: &str) -> Option<String> {
        let k = self.kind(function)?;
        let constructed = !matches!(k.construct, crush_cosm::Construct::Literal);
        (constructed
            && !self.local_functions.contains(function)
            && !self.declared_vars.contains(function))
        .then(|| k.name.clone())
    }

    /// Compile a CAST program whose `impl` / `trait` declarations
    /// [`crate::cosm_lower::lower`] has already lowered to `cosm` (methods
    /// lifted into `program.functions`).
    pub fn compile_lowered(
        &mut self,
        program: Program,
        cosm: Option<crush_cosm::CosmModule>,
    ) -> Result<CasmProgram> {
        if let Some(module) = &cosm {
            crate::cosm_lower::refuse_unimplemented_strategies(module)?;
        }
        self.receiver_methods = cosm
            .as_ref()
            .map(crate::cosm_lower::receiver_methods)
            .unwrap_or_default();
        self.cosm = cosm;
        self.compile_program(program)
    }

    /// #78: a lambda body may not read or assign the enclosing function's
    /// variables — lambdas don't capture yet (CRUSH-251).
    /// CRUSH-251 step 1: a `let`-bound lambda is a compile-time alias, resolved
    /// in source order — so reassigning it (in a loop, a branch, or even
    /// straight-line) would make calls silently use the wrong lambda. Until
    /// function values exist (step 2) that is a loud error.
    fn reject_lambda_alias_reassignment(&self, name: &str) -> Result<()> {
        if self.resolve_lambda_alias(name).is_some() {
            bail!(
                "reassigning `{name}`, which is bound to a lambda, needs function values \
                 (CRUSH-251 step 2); bind the new lambda to a different name"
            );
        }
        Ok(())
    }

    /// Scope entry for boxed variables (CRUSH-251 step 3): a boxed parameter's
    /// incoming value is wrapped in a cell, a boxed local starts as a cell
    /// holding null. These stores are `raw` (they write the cell itself).
    /// In a `scope: "python"` body a name assigned anywhere is a local of the
    /// whole body, so a call written before the assignment calls the local's
    /// value rather than naming a function or capability (#719). A name some
    /// function has is left alone: before the local is bound it means that
    /// function, as a module-level `def` does in Python.
    fn declare_python_locals(
        &mut self,
        meta: &HashMap<String, serde_json::Value>,
        body: &[Statement],
    ) {
        if meta.get("scope").and_then(|s| s.as_str()) != Some("python") {
            return;
        }
        let mut names = Vec::new();
        crate::semantics::assigned_names(body, &mut names);
        for name in names {
            if !self.function_arity.contains_key(name) {
                self.declared_vars.insert(name.to_string());
            }
        }
    }

    fn emit_cell_init(
        &self,
        params: &[String],
        locals: &HashSet<String>,
        instrs: &mut Vec<Instruction>,
        meta: &HashMap<String, serde_json::Value>,
    ) {
        for p in params.iter().filter(|p| self.boxed.contains(*p)) {
            instrs.push(self.create_instr(
                "load",
                serde_json::json!({"name": p, "raw": true}),
                meta,
            ));
            instrs.push(self.create_instr("cell_new", serde_json::json!({}), meta));
            instrs.push(self.create_instr(
                "store",
                serde_json::json!({"name": p, "raw": true}),
                meta,
            ));
        }
        let mut boxed_locals: Vec<&String> = locals
            .iter()
            .filter(|l| self.boxed.contains(*l) && !params.contains(*l))
            .collect();
        boxed_locals.sort();
        for l in boxed_locals {
            self.emit_fresh_cell(l, instrs, meta);
        }
    }

    /// Give `name`, if closures capture it, a new empty cell.
    fn emit_fresh_cell(
        &self,
        name: &str,
        instrs: &mut Vec<Instruction>,
        meta: &HashMap<String, serde_json::Value>,
    ) {
        if self.boxed.contains(name) {
            instrs.push(self.create_instr("push_null", serde_json::json!({}), meta));
            instrs.push(self.create_instr("cell_new", serde_json::json!({}), meta));
            instrs.push(self.create_instr(
                "store",
                serde_json::json!({"name": name, "raw": true}),
                meta,
            ));
        }
    }

    /// Route every load / store of a boxed variable from `from` on through its
    /// cell. Renaming in place keeps instruction indices (jump targets) valid.
    fn rewrite_cells(&self, instrs: &mut [Instruction], from: usize) {
        if self.boxed.is_empty() {
            return;
        }
        for instr in &mut instrs[from..] {
            let raw = instr
                .args
                .get("raw")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let boxed = instr
                .args
                .get("name")
                .and_then(|v| v.as_str())
                .is_some_and(|n| self.boxed.contains(n));
            if raw || !boxed {
                continue;
            }
            match instr.op.as_str() {
                "load" => instr.op = "load_cell".to_string(),
                "store" => instr.op = "store_cell".to_string(),
                _ => {}
            }
        }
    }

    /// Set up a function-level scope (a top-level fn or a nested `def`):
    /// boxed variables, the scope's names, cell init after the param stores.
    /// Returns where the body starts (for `rewrite_cells`).
    fn enter_function_scope(
        &mut self,
        params: &[(String, CastType)],
        body: &[Statement],
        instrs: &mut Vec<Instruction>,
        meta: &HashMap<String, serde_json::Value>,
    ) -> usize {
        let body_json = serde_json::to_value(body).unwrap_or_default();
        self.enter_function_scope_json(params, &body_json, instrs, meta)
    }

    /// [`enter_function_scope`](Self::enter_function_scope) on a body already
    /// serialized to JSON, so a caller that also needs the JSON (for
    /// [`rebound_names_json`]) serializes it once (perf audit: serializing
    /// each function body twice was a large share of compile time).
    fn enter_function_scope_json(
        &mut self,
        params: &[(String, CastType)],
        body_json: &serde_json::Value,
        instrs: &mut Vec<Instruction>,
        meta: &HashMap<String, serde_json::Value>,
    ) -> usize {
        let pnames: Vec<String> = params.iter().map(|(n, _)| n.clone()).collect();
        self.boxed = boxed_names(&pnames, body_json);
        let mut level = Level::default();
        scan_level(body_json, &mut level);
        let locals: HashSet<String> = level.decls.union(&level.assigns).cloned().collect();
        self.scopes = vec![
            pnames
                .iter()
                .cloned()
                .chain(locals.iter().cloned())
                .collect(),
        ];
        self.emit_cell_init(&pnames, &locals, instrs, meta);
        instrs.len()
    }

    /// The lifted name a `let`-bound lambda alias resolves to, innermost scope first.
    fn resolve_lambda_alias(&self, name: &str) -> Option<String> {
        self.lambda_aliases
            .iter()
            .rev()
            .find_map(|scope| scope.get(name))
            .cloned()
            .flatten()
    }

    fn check_lambda_capture(&self, name: &str) -> Result<()> {
        if !self.lambda_outer_vars.is_empty()
            && !self.declared_vars.contains(name)
            && !self.local_functions.contains(name)
            && self.resolve_lambda_alias(name).is_none()
            && self
                .lambda_outer_vars
                .iter()
                .any(|outer| outer.contains(name))
        {
            bail!(
                "lambda uses `{name}` from the enclosing function; lambdas can't capture \
                 variables yet (CRUSH-251) — pass `{name}` in as a parameter"
            );
        }
        Ok(())
    }

    /// Builder: enable (`true`) or disable (`false`) emission of
    /// `cap_call "invariant.evaluate"` instructions for matching
    /// `@invariant` blocks. Default: `false`.
    ///
    /// **Deprecated (CRUSH-370):** no capability named `invariant.evaluate`
    /// exists in any host, and the call is emitted with no arguments, so a
    /// program compiled with this on fails at run time. `crushc
    /// --invariant-runtime` was removed for that reason.
    #[deprecated(
        note = "emits a call to an `invariant.evaluate` capability no host provides (CRUSH-370)"
    )]
    pub fn with_invariant_runtime(mut self, enabled: bool) -> Self {
        self.invariant_runtime = enabled;
        self
    }

    /// Compile a CAST program to CASM. `impl` / `trait` declarations are
    /// lowered to COSM first (see [`Compiler::cosm_module`]).
    pub fn compile(&mut self, mut program: Program) -> Result<CasmProgram> {
        // A walker-supplied COSM module rides on the CAST program
        // (CRUSH-277 S1); merge it with what the surface syntax declares
        // rather than dropping it — the same merge `compile_cast_with_cosm`
        // performs.
        let walker_cosm = program.cosm.take();
        let derived_cosm = crate::cosm_lower::lower(&mut program)?;
        let cosm = crate::cosm_lower::merge_walker_module(walker_cosm, derived_cosm)?;
        self.compile_lowered(program, cosm)
    }

    fn compile_program(&mut self, mut program: Program) -> Result<CasmProgram> {
        // An `async fn` compiles to a wrapper that spawns its body and returns
        // the task handle. Nothing awaits the entry point's handle, and a task
        // never yielded to is abandoned when `main` returns, so an async entry
        // (and the top-level statements merged into it) never ran: no output,
        // exit 0 (#544). Refuse it rather than run nothing.
        //
        // The function checked is `main`, not CAST `entry`: no engine reads
        // `entry` (it is not carried into CASM), every engine runs `main`.
        if let Some(entry) = program.functions.get("main")
            && entry.is_async
        {
            let at = match (
                entry.meta.get("line").and_then(|v| v.as_u64()),
                entry.meta.get("col").and_then(|v| v.as_u64()),
            ) {
                (Some(l), Some(c)) if l > 0 => format!("line {l}, col {c}: "),
                _ => String::new(),
            };
            let crush_source = program.lang.as_deref().is_none_or(|l| l == "crush");
            if crush_source {
                bail!(
                    "{at}`async fn main` cannot be the entry point: nothing awaits it, so its \
                     body would never run. Write `fn main` instead (it can still `spawn` and \
                     `await` tasks)"
                );
            }
            bail!(
                "{at}an async `main` cannot be the entry point: nothing awaits it, so its body \
                 would never run. Make the program's `main` synchronous (it can still start \
                 and await async work)"
            );
        }
        // Locals are keyed by name from here on, so names must already say which
        // binding they mean (#634).
        crate::scoping::resolve(&mut program);
        let declared_capabilities = program
            .manifest
            .as_ref()
            .and_then(|m| m.capabilities.clone());
        self.local_functions.clear();
        self.lambdas.clear();
        self.lambda_aliases.clear();
        self.lambda_counter = 0;
        self.function_arity.clear();
        for (name, func) in &program.functions {
            self.local_functions.insert(name.clone());
            self.function_arity.insert(name.clone(), func.params.len());
        }
        // Pre-pass: track VarDecls and populate LangBlock variables
        for func in program.functions.values_mut() {
            self.declared_vars.clear();
            for stmt in &mut func.body {
                match stmt {
                    Statement::VarDecl { name, .. } => {
                        self.declared_vars.insert(name.clone());
                    }
                    Statement::Assign { target, .. } => {
                        self.declared_vars.insert(target.clone());
                    }
                    Statement::FunctionDef { name, params, .. } => {
                        self.local_functions.insert(name.clone());
                        self.function_arity.insert(name.clone(), params.len());
                    }
                    _ => {}
                }
            }
        }

        let mut debug_info = DebugInfo::new();
        let mut source_files: HashMap<String, usize> = HashMap::new();
        let mut casm_program = CasmProgram::new();
        // The CASM `version` is the CASM schema version, not the CAST one:
        // a CAST `cast_version` (0.x, `crush_cast::CAST_VERSION`), which the CASM
        // load gate (VER-02) would refuse on any round trip (CRUSH-278).
        casm_program.version = casm::CASM_VERSION.to_string();
        casm_program.lang = program.lang;
        // COSM K1.3 (CRUSH-zorro-42): the kind table travels with the program.
        casm_program.cosm = self.cosm.clone();

        // Name order, not `HashMap` order: temporaries and lambdas are numbered
        // by one counter across functions, so the order decides their names, and
        // the same source must compile to the same CASM every time (the AOT
        // build cache is keyed on the code generated from it).
        let mut functions: Vec<_> = program.functions.into_iter().collect();
        functions.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        // V3b (#522): the owning package of every CASM function outside the
        // root package. A function's own CAST meta says (the V1 seam, see
        // `cosm_lower::normalize_package_ids`); what compiling it lifts out
        // (nested `fn`s, lambdas, an async body) belongs to the same package.
        let mut fn_packages: std::collections::BTreeMap<crush_cosm::FnRef, String> =
            Default::default();
        for (name, func) in functions {
            let owner = crate::cosm_lower::package_of(&func.meta);
            self.created_fns.clear();
            let mut instrs = Vec::new();
            self.lambda_aliases.push(HashMap::new());
            // Serialized once: `rebound_names_json` and the function scope
            // below both walk it.
            let body_json = serde_json::to_value(&func.body).unwrap_or_default();
            self.rebound =
                rebound_names_json(func.params.iter().map(|(n, _)| n.as_str()), &body_json);

            // First pass: Handle nested FunctionDef nodes
            for stmt in &func.body {
                if let Statement::FunctionDef {
                    name,
                    params,
                    body,
                    meta,
                } = stmt
                {
                    let mut func_instrs = Vec::new();
                    for (param_name, _) in params {
                        func_instrs.push(self.create_instr(
                            "store",
                            serde_json::json!({"name": param_name}),
                            meta,
                        ));
                    }
                    self.lambda_aliases
                        .push(params.iter().map(|(n, _)| (n.clone(), None)).collect());
                    let outer_prim = std::mem::take(&mut self.provably_primitive);
                    let body_start =
                        self.enter_function_scope(params, body, &mut func_instrs, meta);
                    self.provably_primitive = provably_primitive_vars(params, body, &self.boxed, &[]);
                    let nested: Result<()> = body
                        .iter()
                        .try_for_each(|inner_stmt| self.compile_stmt(inner_stmt, &mut func_instrs));
                    self.provably_primitive = outer_prim;
                    self.lambda_aliases.pop();
                    nested?;
                    self.rewrite_cells(&mut func_instrs, body_start);
                    self.ensure_return(&mut func_instrs, Some(meta));
                    self.record_debug_info_for_function(
                        name,
                        &func_instrs,
                        &mut debug_info,
                        &mut source_files,
                    );

                    let hints = extract_type_hints(params, body);
                    self.created_fns.push(name.clone());
                    casm_program.functions.insert(
                        name.clone(),
                        CasmFunction {
                            params: params.iter().map(|(n, _)| n.clone()).collect(),
                            locals: vec![],
                            type_hints: if hints.is_empty() { None } else { Some(hints) },
                            body: func_instrs,
                        },
                    );
                }
            }

            // Second pass: Compile main function instructions
            self.declared_vars.clear();
            // Add function params to declared vars (before store instructions)
            for (param_name, _) in &func.params {
                self.declared_vars.insert(param_name.clone());
            }
            self.declare_python_locals(&func.meta, &func.body);
            for (param_name, _) in &func.params {
                instrs.push(self.create_instr(
                    "store",
                    serde_json::json!({"name": param_name}),
                    &func.meta,
                ));
            }
            let body_start = if func.is_async {
                self.provably_primitive =
                    provably_primitive_vars(&func.params, &func.body, &HashSet::new(), &[]);
                0
            } else {
                let start = self.enter_function_scope_json(
                    &func.params,
                    &body_json,
                    &mut instrs,
                    &func.meta,
                );
                self.provably_primitive =
                    provably_primitive_vars(&func.params, &func.body, &self.boxed, &[]);
                start
            };
            // Not needed past here; free it before the body is compiled so a
            // large function's JSON doesn't raise peak memory.
            drop(body_json);

            // Optionally emit `cap_call "invariant.evaluate"` for every
            // `@invariant` that targets this function name AND carries a
            // non-empty `check_source`. Toggle on via
            // `Compiler::with_invariant_runtime(true)`. Emitted *after* the
            // param-store loop so the runtime evaluator may read function
            // arguments from the operand stack if the check expression
            // references them.
            if self.invariant_runtime
                && let Some(manifest) = &program.manifest
            {
                for inv in &manifest.invariants {
                    if !inv.applies_to.contains(&name) {
                        continue;
                    }
                    let Some(src) = inv.check_source.as_deref() else {
                        continue;
                    };
                    // Empty `check_source` is a doc stub — no evaluator
                    // can run an empty expression. Asking the runtime to
                    // fetch a cap for it would just produce an unhelpful
                    // cap_error, so skip silently (same policy as the
                    // missing-source case immediately above).
                    if src.is_empty() {
                        continue;
                    }
                    self.all_permissions
                        .insert("invariant.evaluate".to_string());

                    let args = serde_json::json!({
                        "name": "invariant.evaluate",
                        "argc": 0,
                        "invariant_name": inv.name.clone(),
                        "function_name": name.clone(),
                        "check_source": src,
                    });
                    instrs.push(self.create_instr("cap_call", args, &func.meta));
                }
            }
            if func.is_async {
                let inner_name = format!("{}_async_inner", name);
                let mut inner_instrs = Vec::new();

                for (param_name, _) in &func.params {
                    inner_instrs.push(self.create_instr(
                        "store",
                        serde_json::json!({"name": param_name}),
                        &func.meta,
                    ));
                }
                let inner_start = self.enter_function_scope(
                    &func.params,
                    &func.body,
                    &mut inner_instrs,
                    &func.meta,
                );

                for stmt in &func.body {
                    if !matches!(stmt, Statement::FunctionDef { .. }) {
                        self.compile_stmt(stmt, &mut inner_instrs)?;
                    }
                }
                self.rewrite_cells(&mut inner_instrs, inner_start);

                self.ensure_return(&mut inner_instrs, Some(&func.meta));
                self.record_debug_info_for_function(
                    &inner_name,
                    &inner_instrs,
                    &mut debug_info,
                    &mut source_files,
                );

                let hints = extract_type_hints(&func.params, &func.body);
                self.created_fns.push(inner_name.clone());
                casm_program.functions.insert(
                    inner_name.clone(),
                    CasmFunction {
                        params: func.params.iter().map(|(n, _)| n.clone()).collect(),
                        locals: vec![],
                        type_hints: if hints.is_empty() { None } else { Some(hints) },
                        body: inner_instrs,
                    },
                );

                // Last-first, as for a call (see `Expression::Spawn`).
                for (param_name, _) in func.params.iter().rev() {
                    instrs.push(self.create_instr(
                        "load",
                        serde_json::json!({"name": param_name}),
                        &func.meta,
                    ));
                }

                instrs.push(self.create_instr(
                    "push_str",
                    serde_json::json!({"value": inner_name}),
                    &func.meta,
                ));

                instrs.push(self.create_instr(
                    "spawn",
                    serde_json::json!({"argc": func.params.len()}),
                    &func.meta,
                ));

                instrs.push(self.create_instr("ret", serde_json::json!({}), &func.meta));

                self.record_debug_info_for_function(
                    &name,
                    &instrs,
                    &mut debug_info,
                    &mut source_files,
                );

                self.created_fns.push(name.clone());
                casm_program.functions.insert(
                    name.clone(),
                    CasmFunction {
                        params: func.params.iter().map(|(n, _)| n.clone()).collect(),
                        locals: vec![],
                        type_hints: None, // The outer async wrapper doesn't need type hints
                        body: instrs,
                    },
                );
            } else {
                for stmt in &func.body {
                    if !matches!(stmt, Statement::FunctionDef { .. }) {
                        self.compile_stmt(stmt, &mut instrs)?;
                    }
                }
                self.rewrite_cells(&mut instrs, body_start);

                self.ensure_return(&mut instrs, Some(&func.meta));
                self.record_debug_info_for_function(
                    &name,
                    &instrs,
                    &mut debug_info,
                    &mut source_files,
                );

                let hints = extract_type_hints(&func.params, &func.body);
                self.created_fns.push(name.clone());
                casm_program.functions.insert(
                    name.clone(),
                    CasmFunction {
                        params: func.params.iter().map(|(n, _)| n.clone()).collect(),
                        locals: vec![],
                        type_hints: if hints.is_empty() { None } else { Some(hints) },
                        body: instrs,
                    },
                );
            }
            self.lambda_aliases.pop();
            if let Some(owner) = owner {
                for f in self.created_fns.drain(..) {
                    fn_packages.insert(crush_cosm::FnRef::new(f), owner.clone());
                }
            }
        }

        // Merge lambdas
        for (name, func) in self.lambdas.drain() {
            casm_program.functions.insert(name, func);
        }
        if !fn_packages.is_empty() {
            casm_program
                .cosm
                .get_or_insert_with(Default::default)
                .fn_packages
                .extend(fn_packages);
        }
        // The owner-id rule (`crush_cosm::owner_id_problem`), here too: a
        // walker's module or CAST meta that slipped past normalization is a
        // compile error, not an artifact every reader refuses.
        if let Some(module) = &casm_program.cosm
            && let Some((path, problem)) = module.owner_id_problems().into_iter().next()
        {
            anyhow::bail!("invalid COSM owner id at `{path}`: {problem}");
        }

        // Every capability the emitted code calls is declared, builtins such
        // as `arr_set` and `make_range` included: engines that check the
        // manifest (the AOT backends, #473) refuse an undeclared one.
        for f in casm_program.functions.values() {
            for instr in f.body.iter().filter(|i| i.op == "cap_call") {
                if let Some(name) = instr.args.get("name").and_then(|v| v.as_str()) {
                    self.all_permissions.insert(name.to_string());
                }
            }
        }

        if !self.all_permissions.is_empty() {
            // Sorted, so the same source writes the same CASM JSON (#365).
            let mut permissions: Vec<String> = self.all_permissions.iter().cloned().collect();
            permissions.sort_unstable();
            casm_program.manifest = Manifest {
                permissions,
                declared: None,
            };
        }
        // #258: the `@capabilities` declaration travels with the artifact.
        casm_program.manifest.declared = declared_capabilities;

        self.last_debug_info = Some(debug_info);

        Ok(casm_program)
    }

    pub fn debug_info(&self) -> Option<&DebugInfo> {
        self.last_debug_info.as_ref()
    }

    fn record_debug_info_for_function(
        &self,
        function_name: &str,
        instrs: &[Instruction],
        debug_info: &mut DebugInfo,
        source_files: &mut HashMap<String, usize>,
    ) {
        let fn_start = debug_info.source_map.len();

        for (pc, instr) in instrs.iter().enumerate() {
            let loc = instr
                .meta
                .as_ref()
                .and_then(casm::debug_info::extract_source_location)
                .unwrap_or_else(|| SourceLocation::new(1, 1, None));

            debug_info.push_source_location(loc.clone());

            let file_idx = if let Some(file) = &loc.file {
                if let Some(idx) = source_files.get(file) {
                    *idx
                } else {
                    let idx = debug_info.add_source(file.clone(), Some("crush".to_string()));
                    source_files.insert(file.clone(), idx);
                    idx
                }
            } else if let Some(idx) = source_files.get("<unknown>") {
                *idx
            } else {
                let idx = debug_info.add_source("<unknown>", Some("crush".to_string()));
                source_files.insert("<unknown>".to_string(), idx);
                idx
            };

            debug_info.map_instruction(function_name, pc, file_idx, loc.line, loc.col);
        }

        // Record function range for correct multi-function pc→location lookup (CRUSH-79).
        let fn_end = debug_info.source_map.len();
        debug_info.record_function_range(function_name, fn_start, fn_end);
    }

    fn ensure_return(
        &self,
        instrs: &mut Vec<Instruction>,
        meta: Option<&HashMap<String, serde_json::Value>>,
    ) {
        // The end of the body is reachable unless the last instruction never
        // falls through and nothing jumps past it. Checking for "any `ret`"
        // missed `fn f(c) { if c { return } ... }`, which then ran off the end
        // of the function (CRUSH-187, GitHub #37 / #92).
        let len = instrs.len() as u64;
        let ends_in_terminator = instrs
            .last()
            .is_some_and(|i| matches!(i.op.as_str(), "ret" | "throw" | "jmp" | "halt"));
        let jumps_past_end = instrs.iter().any(|i| {
            i.args
                .get("target")
                .and_then(|t| t.as_u64())
                .is_some_and(|t| t >= len)
        });
        if !ends_in_terminator || jumps_past_end {
            let meta_json = meta
                .map(|m| serde_json::to_value(m).unwrap())
                .unwrap_or(serde_json::json!({}));
            let lang = meta
                .and_then(|m| m.get("lang"))
                .and_then(|l| l.as_str())
                .map(|s| s.to_string());

            instrs.push(Instruction {
                op: "push_null".to_string(),
                args: serde_json::json!({}),
                lang: lang.clone(),
                meta: Some(meta_json.clone()),
            });
            instrs.push(Instruction {
                op: "ret".to_string(),
                args: serde_json::json!({}),
                lang,
                meta: Some(meta_json),
            });
        }
    }

    /// Make the names a `match` arm's pattern binds locals for the arm, so a
    /// function of the same name, maybe another file's, never takes them
    /// (#807). Returns the names to remove after the arm.
    #[inline(never)]
    fn declare_pattern_bindings(&mut self, pattern: &Pattern) -> Vec<String> {
        match pattern {
            Pattern::Identifier { name } if self.declared_vars.insert(name.clone()) => {
                vec![name.clone()]
            }
            Pattern::Struct { fields, .. } => fields
                .iter()
                .flat_map(|(_, sub)| self.declare_pattern_bindings(sub))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn compile_pattern(
        &mut self,
        pattern: &Pattern,
        matched_val: &str,
        instrs: &mut Vec<Instruction>,
        fail_jumps: &mut Vec<usize>,
    ) -> Result<()> {
        match pattern {
            Pattern::Wildcard => {}
            Pattern::Literal { value } => {
                self.compile_expr(value, instrs)?;
                instrs.push(self.create_instr(
                    "load",
                    serde_json::json!({"name": matched_val}),
                    &HashMap::new(),
                ));
                instrs.push(self.create_instr("eq", serde_json::json!({}), &HashMap::new()));
                fail_jumps.push(instrs.len());
                instrs.push(self.create_instr(
                    "jmp_if_not",
                    serde_json::json!({"target": 0}),
                    &HashMap::new(),
                ));
            }
            Pattern::Identifier { name } => {
                instrs.push(self.create_instr(
                    "load",
                    serde_json::json!({"name": matched_val}),
                    &HashMap::new(),
                ));
                instrs.push(self.create_instr(
                    "store",
                    serde_json::json!({"name": name}),
                    &HashMap::new(),
                ));
            }
            Pattern::Struct { name, fields } => {
                // COSM K1.4 (closes CRUSH-zorro-37): a struct pattern tests the
                // value's Kind first — fields alone used to decide, so the first
                // arm with the same field names won, whatever the struct.
                if self.kind(name).is_none() {
                    bail!(
                        "struct pattern `{name} {{ … }}`: no struct `{name}` is declared, so no value \
                         can match it (a struct pattern tests the value's Kind)"
                    );
                }
                instrs.push(self.create_instr(
                    "load",
                    serde_json::json!({"name": matched_val}),
                    &HashMap::new(),
                ));
                instrs.push(self.create_instr(
                    "is_kind",
                    serde_json::json!({"kind": name}),
                    &HashMap::new(),
                ));
                fail_jumps.push(instrs.len());
                instrs.push(self.create_instr(
                    "jmp_if_not",
                    serde_json::json!({"target": 0}),
                    &HashMap::new(),
                ));
                for (field_name, sub_pattern) in fields {
                    instrs.push(self.create_instr(
                        "load",
                        serde_json::json!({"name": matched_val}),
                        &HashMap::new(),
                    ));
                    instrs.push(self.create_instr(
                        "get_field",
                        serde_json::json!({"field": field_name}),
                        &HashMap::new(),
                    ));
                    let sub_temp = format!("__match_sub_{}_{}", field_name, self.temp_counter);
                    self.temp_counter += 1;
                    instrs.push(self.create_instr(
                        "store",
                        serde_json::json!({"name": sub_temp}),
                        &HashMap::new(),
                    ));
                    self.compile_pattern(sub_pattern, &sub_temp, instrs, fail_jumps)?;
                }
            }
        }
        Ok(())
    }

    fn compile_stmt(&mut self, stmt: &Statement, instrs: &mut Vec<Instruction>) -> Result<()> {
        // `for i in a..b` — a numeric range.
        //
        // Lowered directly rather than through the array path below: the loop variable IS the
        // counter, so no array/index temporaries are needed. Critically, a range must NEVER be
        // materialised as an array — `for i in 0..1_000_000` would allocate a million elements
        // to iterate integers.
        //
        //     i = start
        //     while __end > i { body; i = i + 1 }
        if let Statement::For {
            variable,
            iterable,
            body,
            meta,
        } = stmt
            && let Expression::Range { start, end, .. } = iterable.as_ref()
        {
            let end_var = format!("__end_{}", self.temp_counter);
            self.temp_counter += 1;

            self.compile_expr(start, instrs)?;
            instrs.push(self.create_instr("store", serde_json::json!({"name": variable}), meta));
            self.compile_expr(end, instrs)?;
            instrs.push(self.create_instr("store", serde_json::json!({"name": &end_var}), meta));
            // A local, as in the array path below: a function of that name
            // must not take it.
            self.declared_vars.insert(variable.clone());

            self.loop_stack.push(LoopInfo {
                continue_target: 0,
                continue_indices: Vec::new(),
                break_indices: Vec::new(),
                try_depth: self.try_stack.len(),
            });

            let loop_start = instrs.len();
            instrs.push(self.create_instr("load", serde_json::json!({"name": &end_var}), meta));
            instrs.push(self.create_instr("load", serde_json::json!({"name": variable}), meta));
            instrs.push(self.create_instr("gt", serde_json::json!({}), meta));
            let jmp_if_not_idx = instrs.len();
            instrs.push(self.create_instr("jmp_if_not", serde_json::json!({"target": 0}), meta));

            for st in body {
                self.compile_stmt(st, instrs)?;
            }

            let continue_idx = instrs.len();
            let loop_info = self.loop_stack.last_mut().unwrap();
            for idx in loop_info.continue_indices.drain(..) {
                instrs[idx].args = serde_json::json!({"target": continue_idx});
            }
            loop_info.continue_target = continue_idx;

            instrs.push(self.create_instr("load", serde_json::json!({"name": variable}), meta));
            instrs.push(self.create_instr("push_int", serde_json::json!({"value": 1}), meta));
            instrs.push(self.create_instr("add", serde_json::json!({}), meta));
            instrs.push(self.create_instr("store", serde_json::json!({"name": variable}), meta));

            instrs.push(self.create_instr("jmp", serde_json::json!({"target": loop_start}), meta));

            let loop_end = instrs.len();
            instrs[jmp_if_not_idx].args = serde_json::json!({"target": loop_end});
            let loop_info = self.loop_stack.pop().unwrap();
            for idx in loop_info.continue_indices {
                instrs[idx].args = serde_json::json!({"target": loop_start});
            }
            for idx in loop_info.break_indices {
                instrs[idx].args = serde_json::json!({"target": loop_end});
            }
            return Ok(());
        }

        match stmt {
            Statement::VarDecl {
                name, value, meta, ..
            } => {
                self.declared_vars.insert(name.clone());
                // `let f = 5` after `let f = |x| ..`: `f` is no longer the lambda,
                // so a later `f(..)` must not call it (a new lambda re-adds it).
                if !matches!(value, Expression::Lambda { .. })
                    && let Some(scope) = self.lambda_aliases.last_mut()
                {
                    scope.insert(name.clone(), None);
                }
                // A Crush `let` — or a walker declaration marked as a block
                // binding (JS `let` / `const`) — is a fresh binding each time
                // it runs (in a loop body: one per iteration), so closures
                // made in different iterations don't share it. The cell is
                // made before the initializer, so a lambda that refers to its
                // own name captures this binding. Any other Crush initializer
                // still reads the previous one (`let x = x + 1`), so there the
                // cell comes after it. Other walker declarations keep one
                // binding: Python variables and JS `var` are function-scoped.
                let crush = !meta.contains_key("lang");
                let block_binding =
                    crush || meta.get("binding").and_then(|b| b.as_str()) == Some("block");
                let reads_previous = crush && !matches!(value, Expression::Lambda { .. });
                if block_binding && !reads_previous {
                    self.emit_fresh_cell(name, instrs, meta);
                }
                self.compile_expr_with_name_hint(value, instrs, Some(name))?;
                if reads_previous {
                    self.emit_fresh_cell(name, instrs, meta);
                }
                self.emit_value_copy(instrs, meta);
                instrs.push(self.create_typed_instr(OpCode::Store(name.clone()), meta)?);
            }
            Statement::Assign {
                target,
                value,
                meta,
            } => {
                self.reject_lambda_alias_reassignment(target)?;
                self.check_lambda_capture(target)?;
                self.declared_vars.insert(target.clone());
                self.compile_expr_with_name_hint(value, instrs, Some(target))?;
                self.emit_value_copy(instrs, meta);
                instrs.push(self.create_typed_instr(OpCode::Store(target.clone()), meta)?);
            }
            Statement::Export { name, value, meta } => {
                self.compile_expr(value, instrs)?;
                instrs.push(self.create_instr(
                    "export_var",
                    serde_json::json!({"name": name}),
                    meta,
                ));
            }
            Statement::ExprStmt { expr, meta } => {
                self.compile_expr(expr, instrs)?;
                // `yield` is modelled as an Expression in the CAST but produces NO value —
                // its instruction pushes nothing. Popping after it underflows the stack.
                // Every other expression leaves exactly one value behind.
                if !matches!(expr, Expression::Yield { .. }) {
                    instrs.push(self.create_typed_instr(OpCode::Pop, meta)?);
                }
            }
            Statement::Return { value, meta } => {
                if !self.try_stack.contains(&TryKind::Scope) {
                    if let Some(val) = value {
                        self.compile_expr(val, instrs)?;
                        self.emit_value_copy(instrs, meta);
                    } else {
                        instrs.push(self.create_instr("push_null", serde_json::json!({}), meta));
                    }
                    instrs.push(self.create_instr("ret", serde_json::json!({}), meta));
                } else {
                    let ret_var = format!("__scope_ret_{}", self.temp_counter);
                    self.temp_counter += 1;
                    if let Some(val) = value {
                        self.compile_expr(val, instrs)?;
                        self.emit_value_copy(instrs, meta);
                    } else {
                        instrs.push(self.create_instr("push_null", serde_json::json!({}), meta));
                    }
                    instrs.push(self.create_instr(
                        "store",
                        serde_json::json!({"name": &ret_var}),
                        meta,
                    ));
                    // Unwind every enclosing try/scope guard in LIFO order:
                    // pop each guard, draining scope frames once their own
                    // try guard is removed.
                    self.emit_unwind(0, instrs, meta);
                    instrs.push(self.create_instr(
                        "load",
                        serde_json::json!({"name": &ret_var}),
                        meta,
                    ));
                    instrs.push(self.create_instr("ret", serde_json::json!({}), meta));
                }
            }
            Statement::If {
                condition,
                then_body,
                else_body,
                meta,
            } => {
                self.compile_expr(condition, instrs)?;
                let jmp_if_not_idx = instrs.len();
                instrs.push(self.create_instr(
                    "jmp_if_not",
                    serde_json::json!({"target": 0}),
                    meta,
                ));

                for s in then_body {
                    self.compile_stmt(s, instrs)?;
                }

                let jmp_end_idx = if else_body.is_some() {
                    let idx = instrs.len();
                    instrs.push(self.create_instr("jmp", serde_json::json!({"target": 0}), meta));
                    Some(idx)
                } else {
                    None
                };

                let else_start = instrs.len();
                instrs[jmp_if_not_idx].args = serde_json::json!({"target": else_start});

                if let Some(eb) = else_body {
                    for s in eb {
                        self.compile_stmt(s, instrs)?;
                    }
                }

                if let Some(idx) = jmp_end_idx {
                    let end_label = instrs.len();
                    instrs[idx].args = serde_json::json!({"target": end_label});
                }
            }
            Statement::While {
                condition,
                body,
                meta,
            } => {
                let loop_start = instrs.len();
                self.loop_stack.push(LoopInfo {
                    continue_target: loop_start,
                    continue_indices: Vec::new(),
                    break_indices: Vec::new(),
                    try_depth: self.try_stack.len(),
                });

                self.compile_expr(condition, instrs)?;
                let jmp_if_not_idx = instrs.len();
                instrs.push(self.create_instr(
                    "jmp_if_not",
                    serde_json::json!({"target": 0}),
                    meta,
                ));

                for s in body {
                    self.compile_stmt(s, instrs)?;
                }

                instrs.push(self.create_instr(
                    "jmp",
                    serde_json::json!({"target": loop_start}),
                    meta,
                ));
                let loop_end = instrs.len();
                instrs[jmp_if_not_idx].args = serde_json::json!({"target": loop_end});

                // Patch continue/break jumps
                let loop_info = self.loop_stack.pop().unwrap();
                for idx in loop_info.continue_indices {
                    instrs[idx].args = serde_json::json!({"target": loop_start});
                }
                for idx in loop_info.break_indices {
                    instrs[idx].args = serde_json::json!({"target": loop_end});
                }
            }
            Statement::For {
                variable,
                iterable,
                body,
                meta,
            } => {
                // Minimal implementation: desugar to while loop with index
                // for item in array { body }
                // becomes:
                // let __arr = array
                // let __i = 0
                // while __i < len(__arr) {
                //     let item = __arr[__i]
                //     body
                //     __i = __i + 1
                // }

                let arr_var = format!("__arr_{}", self.temp_counter);
                let idx_var = format!("__i_{}", self.temp_counter);
                self.temp_counter += 1;

                // Compile iterable and store in temp var
                self.compile_expr(iterable, instrs)?;
                // Convert maps to key arrays (arrays/strings pass through unchanged)
                instrs.push(self.create_instr("map_keys", serde_json::json!({}), meta));
                instrs.push(self.create_instr("store", serde_json::json!({"name": arr_var}), meta));

                // Initialize index to 0
                instrs.push(self.create_instr("push_int", serde_json::json!({"value": 0}), meta));
                instrs.push(self.create_instr(
                    "store",
                    serde_json::json!({"name": &idx_var}),
                    meta,
                ));

                // Loop start
                let loop_start = instrs.len();

                // Track continue jumps (same patching pattern as break_indices)
                // because we don't know the final increment position yet.
                self.loop_stack.push(LoopInfo {
                    continue_target: 0,
                    continue_indices: Vec::new(),
                    break_indices: Vec::new(),
                    try_depth: self.try_stack.len(),
                });

                // Load array and get length (push array, call len)
                instrs.push(self.create_instr("load", serde_json::json!({"name": &arr_var}), meta));
                instrs.push(self.create_instr("len", serde_json::json!({}), meta));

                // Load index
                instrs.push(self.create_instr("load", serde_json::json!({"name": &idx_var}), meta));

                // Compare: length > index (since we pushed length first)
                instrs.push(self.create_instr("gt", serde_json::json!({}), meta));

                // Jump if not (exit loop)
                let jmp_if_not_idx = instrs.len();
                instrs.push(self.create_instr(
                    "jmp_if_not",
                    serde_json::json!({"target": 0}),
                    meta,
                ));

                // Get array[index] and store in loop variable
                instrs.push(self.create_instr("load", serde_json::json!({"name": &arr_var}), meta));
                instrs.push(self.create_instr("load", serde_json::json!({"name": &idx_var}), meta));
                instrs.push(self.create_instr("index", serde_json::json!({}), meta));
                instrs.push(self.create_instr(
                    "store",
                    serde_json::json!({"name": variable}),
                    meta,
                ));
                // The loop variable is a local like a `let` (#256): without
                // this, `s.area()` in the body was classified as a capability
                // named `s.area` ("not available in this host").
                self.declared_vars.insert(variable.clone());

                // Compile body
                for s in body {
                    self.compile_stmt(s, instrs)?;
                }

                // Continue target is here (before increment)
                let continue_idx = instrs.len();
                // Patch all continue jumps that were emitted during body compilation
                let loop_info = self.loop_stack.last_mut().unwrap();
                for idx in loop_info.continue_indices.drain(..) {
                    instrs[idx].args = serde_json::json!({"target": continue_idx});
                }
                loop_info.continue_target = continue_idx;

                // Increment index: __i = __i + 1
                instrs.push(self.create_instr("load", serde_json::json!({"name": &idx_var}), meta));
                instrs.push(self.create_instr("push_int", serde_json::json!({"value": 1}), meta));
                instrs.push(self.create_instr("add", serde_json::json!({}), meta));
                instrs.push(self.create_instr(
                    "store",
                    serde_json::json!({"name": &idx_var}),
                    meta,
                ));

                // Jump back to loop start
                instrs.push(self.create_instr(
                    "jmp",
                    serde_json::json!({"target": loop_start}),
                    meta,
                ));

                // Loop end
                let loop_end = instrs.len();
                instrs[jmp_if_not_idx].args = serde_json::json!({"target": loop_end});

                // Patch break jumps
                let loop_info = self.loop_stack.pop().unwrap();
                for idx in loop_info.break_indices {
                    instrs[idx].args = serde_json::json!({"target": loop_end});
                }
            }
            Statement::FunctionDef { .. } => {} // Handled in first pass
            Statement::SetField {
                target,
                field,
                value,
                meta,
            } => {
                self.compile_expr(target, instrs)?;
                self.compile_expr(value, instrs)?;
                self.emit_value_copy(instrs, meta);
                instrs.push(self.create_instr(
                    "set_field",
                    serde_json::json!({"name": field}),
                    meta,
                ));
                // SET_FIELD pushes the map back; as a statement, drop it.
                instrs.push(self.create_instr("pop", serde_json::json!({}), meta));
            }
            Statement::Throw { value, meta } => {
                self.compile_expr(value, instrs)?;
                instrs.push(self.create_instr("throw", serde_json::json!({}), meta));
            }
            Statement::TryCatch {
                body,
                error_var,
                handler,
                meta,
            } => {
                let enter_try_idx = instrs.len();
                instrs.push(self.create_instr("enter_try", serde_json::json!({"target": 0}), meta));

                self.try_stack.push(TryKind::Try);
                let body_res: Result<()> =
                    body.iter().try_for_each(|s| self.compile_stmt(s, instrs));
                self.try_stack.pop();
                body_res?;

                instrs.push(self.create_instr("exit_try", serde_json::json!({}), meta));

                let jmp_end_idx = instrs.len();
                instrs.push(self.create_instr("jmp", serde_json::json!({"target": 0}), meta));

                let handler_start = instrs.len();
                instrs[enter_try_idx].args = serde_json::json!({"target": handler_start});

                // Like a `let`: each run of the handler has its own.
                if !is_python(meta) {
                    self.emit_fresh_cell(error_var, instrs, meta);
                }
                instrs.push(self.create_instr(
                    "store",
                    serde_json::json!({"name": error_var}),
                    meta,
                ));

                // The error variable is a local of the handler: a function of
                // that name, maybe another file's, never takes it (#807).
                let added = self.declared_vars.insert(error_var.clone());
                for s in handler {
                    self.compile_stmt(s, instrs)?;
                }
                if added {
                    self.declared_vars.remove(error_var);
                }

                let end_label = instrs.len();
                instrs[jmp_end_idx].args = serde_json::json!({"target": end_label});
            }
            Statement::LangBlock {
                lang,
                code,
                variables,
                imports,
                deps,
                meta,
                ..
            } => {
                // CRUSH-224: each block runs in a fresh interpreter, so the `use @lang`
                // imports that reach it are written into its own source.
                let code = match crate::lang_imports::import_header(lang, imports)
                    .map_err(|e| anyhow::anyhow!(e))?
                {
                    Some(header) => crate::lang_imports::splice_header(lang, code, &header),
                    None => code.clone(),
                };
                // The block names a variable as the source does; the local may
                // be stored under another name (`crate::scoping`).
                let storage = |name| crate::scoping::stored_name(meta, name);
                // Push variables onto stack for injection into the sandbox
                for var_name in variables {
                    instrs.push(self.create_instr(
                        "load",
                        serde_json::json!({"name": storage(var_name)}),
                        meta,
                    ));
                }

                // The declared outputs (CRUSH-270): `meta["polyglot_outputs"]`
                // is an array of names set by the polyglot pass. Each becomes a
                // `store` after `exec_lang`, in declaration order; the VM
                // pushes the values in reverse so the first store sees the
                // first name's value.
                let output_names: Vec<String> = meta
                    .get("polyglot_outputs")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();

                // Build variable name mapping for the exec_lang instruction
                let mut var_args = serde_json::json!({
                    "lang": lang,
                    "code": code,
                    "var_count": variables.len(),
                    "out_count": output_names.len()
                });

                // Add variable names as var_0, var_1, etc.
                if let serde_json::Value::Object(ref mut map) = var_args {
                    for (i, var_name) in variables.iter().enumerate() {
                        map.insert(format!("var_{}", i), serde_json::json!(var_name));
                    }
                    // Outputs as out_0, out_1, etc. — the VM reads these and
                    // pushes each declared value, in reverse order so the
                    // `store`s below line up with declaration order.
                    for (i, out_name) in output_names.iter().enumerate() {
                        map.insert(format!("out_{}", i), serde_json::json!(out_name));
                    }
                    // CRUSH-18: carry the `.crush`-source line of this
                    // `@lang { ... }` block into the compiled spec so a
                    // guest runtime error can be tied back to it (see
                    // `VmError::LangRuntimeError`, `parse_lang_block`).
                    if let Some(line) = meta.get("line").and_then(|v| v.as_u64()) {
                        map.insert("crush_line".to_string(), serde_json::json!(line));
                    }
                    // CRUSH-20: `@lang[dep1, dep2]` bare-runtime buckets
                    // package specs, threaded through to EXEC_LANG's
                    // sandboxed-provisioning path. Omitted entirely (not an
                    // empty array) when there are none, so the unsandboxed
                    // opcode handler's `unwrap_or_default` reads identically
                    // to before this field existed.
                    if !deps.is_empty() {
                        map.insert("deps".to_string(), serde_json::json!(deps));
                    }
                }

                instrs.push(self.create_instr("exec_lang", var_args, meta));

                // Store each declared output. With zero outputs the VM pushes
                // nothing and there is nothing to consume; with one or more,
                // the VM pushes exactly `out_count` values (reverse order) and
                // every one is stored to its name.
                for name in &output_names {
                    // A variable like any other: `xs.push(1)` is a member call.
                    self.declared_vars.insert(storage(name).to_string());
                    instrs.push(self.create_instr(
                        "store",
                        serde_json::json!({"name": storage(name)}),
                        meta,
                    ));
                }
            }
            Statement::Break { meta } => {
                if let Some(try_depth) = self.loop_stack.last().map(|l| l.try_depth) {
                    // Unwind try/scope guards opened inside the loop (deeper
                    // than the loop's own depth) in LIFO order before jumping out.
                    self.emit_unwind(try_depth, instrs, meta);
                    let idx = instrs.len();
                    let instr = self.create_instr("jmp", serde_json::json!({"target": 0}), meta);
                    instrs.push(instr);
                    let loop_info = self.loop_stack.last_mut().unwrap();
                    loop_info.break_indices.push(idx);
                } else {
                    bail!("break outside of loop");
                }
            }
            Statement::Continue { meta } => {
                let Some(try_depth) = self.loop_stack.last().map(|l| l.try_depth) else {
                    bail!("continue outside of loop");
                };
                // Unwind try/scope guards opened inside the loop (deeper than
                // the loop's own depth) in LIFO order before jumping to the
                // loop head.
                self.emit_unwind(try_depth, instrs, meta);
                let idx = instrs.len();
                instrs.push(self.create_instr("jmp", serde_json::json!({"target": 0}), meta));
                self.loop_stack
                    .last_mut()
                    .unwrap()
                    .continue_indices
                    .push(idx);
            }
            Statement::StructDef { .. } => {}
            // Lowered to COSM + lifted functions before code generation
            // (`cosm_lower`); reaching here means an `impl`/`trait` outside
            // the top level of a file.
            Statement::ImplBlock { meta, .. } | Statement::TraitDef { meta, .. } => {
                let at = match (
                    meta.get("line").and_then(|v| v.as_u64()),
                    meta.get("col").and_then(|v| v.as_u64()),
                ) {
                    (Some(l), Some(c)) => format!("line {l}, col {c}: "),
                    _ => String::new(),
                };
                bail!("{at}`impl` / `trait` blocks are only allowed at the top level of a file");
            }
            Statement::Import { import, meta } => {
                // Crush module imports are resolved before compilation
                // (`import_system`, CRUSH-110) and are gone by now; one that
                // is still here, like an external or MCP import, has no
                // lowering and is refused — never compiled to a runtime call
                // no host provides.
                if let Some(why) = crate::import_system::unsupported_import(import) {
                    let at = match (
                        meta.get("line").and_then(|v| v.as_u64()),
                        meta.get("col").and_then(|v| v.as_u64()),
                    ) {
                        (Some(l), Some(c)) if l > 0 => format!("line {l}, col {c}: "),
                        _ => String::new(),
                    };
                    bail!("{at}{why}");
                }
                match import {
                    ImportStatement::Capability {
                        capability_path,
                        permissions: _,
                        alias,
                    } => {
                        // Register capability access — emit a cap_call to acquire a handle
                        instrs.push(self.create_instr(
                            "push_str",
                            serde_json::json!({"value": capability_path}),
                            meta,
                        ));
                        instrs.push(self.create_instr(
                            "cap_call",
                            serde_json::json!({"name": "cap.acquire", "argc": 1}),
                            meta,
                        ));
                        let store_name = alias.as_deref().unwrap_or(capability_path.as_str());
                        instrs.push(self.create_instr(
                            "store",
                            serde_json::json!({"name": store_name}),
                            meta,
                        ));
                        // Track permission in manifest
                        self.all_permissions.insert(capability_path.clone());
                    }
                    ImportStatement::PolyglotModule { language, .. } => {
                        // Emits nothing here: there is no interpreter session to load into.
                        // The import is written into each later `@lang` block instead
                        // (`LangBlock.imports`, filled by crush-lang-sdk's polyglot pass,
                        // see `lang_imports`). CRUSH-224.
                        crate::lang_imports::check_polyglot_use(language)
                            .map_err(|e| anyhow::anyhow!(e))?;
                    }
                    ImportStatement::SecureEnv {
                        keys,
                        alias,
                        db_path: _,
                    } => {
                        // Load secrets via the secrets.read capability
                        self.all_permissions.insert("secrets.read".to_string());
                        if keys.is_empty() {
                            // Import all secrets as a module object
                            instrs.push(self.create_instr(
                                "cap_call",
                                serde_json::json!({"name": "secrets.load_all", "argc": 0}),
                                meta,
                            ));
                            let store_name = alias.as_deref().unwrap_or("secrets");
                            instrs.push(self.create_instr(
                                "store",
                                serde_json::json!({"name": store_name}),
                                meta,
                            ));
                        } else {
                            for key in keys {
                                instrs.push(self.create_instr(
                                    "push_str",
                                    serde_json::json!({"value": key}),
                                    meta,
                                ));
                                instrs.push(self.create_instr(
                                    "cap_call",
                                    serde_json::json!({"name": "secrets.read", "argc": 1}),
                                    meta,
                                ));
                                instrs.push(self.create_instr(
                                    "store",
                                    serde_json::json!({"name": key}),
                                    meta,
                                ));
                            }
                        }
                    }
                    ImportStatement::CrushModule { .. }
                    | ImportStatement::MCPImport { .. }
                    | ImportStatement::External { .. } => unreachable!("refused above"),
                }
            }
            Statement::DomMutate {
                target,
                mutation_type,
                value,
                value2,
                meta,
            } => {
                // Compile target expression
                self.compile_expr(target, instrs)?;

                // Compile value if present
                if let Some(val) = value {
                    self.compile_expr(val, instrs)?;
                }

                // Compile value2 if present
                if let Some(val2) = value2 {
                    self.compile_expr(val2, instrs)?;
                }

                // Emit dom_mutate instruction
                let mutation_str = match mutation_type {
                    DomMutationType::SetTextContent => "setTextContent",
                    DomMutationType::SetAttribute => "setAttribute",
                    DomMutationType::RemoveAttribute => "removeAttribute",
                    DomMutationType::SetStyle => "setStyle",
                    DomMutationType::SetInnerHtml => "setInnerHtml",
                    DomMutationType::AppendHtml => "appendHtml",
                    DomMutationType::Remove => "remove",
                    DomMutationType::AddClass => "addClass",
                    DomMutationType::RemoveClass => "removeClass",
                };

                instrs.push(self.create_instr(
                    "dom_mutate",
                    serde_json::json!({
                        "mutation": mutation_str,
                        "has_value": value.is_some(),
                        "has_value2": value2.is_some()
                    }),
                    meta,
                ));
            }
            Statement::DomEventListener {
                target,
                event,
                callback,
                meta,
            } => {
                self.compile_expr(target, instrs)?;
                self.compile_expr(callback, instrs)?;
                instrs.push(self.create_instr(
                    "dom_event_listener",
                    serde_json::json!({"event": event}),
                    meta,
                ));
            }
            Statement::AI(ai_stmt) => {
                // Compile AI-specific statements
                let ai_meta: HashMap<String, serde_json::Value> = HashMap::new();
                self.compile_ai_statement(ai_stmt, instrs, &ai_meta)?;
            }
        }
        Ok(())
    }

    fn compile_ai_statement(
        &mut self,
        stmt: &crush_cast::ai::AIStatement,
        instrs: &mut Vec<Instruction>,
        meta: &HashMap<String, serde_json::Value>,
    ) -> Result<()> {
        use crush_cast::ai::*;

        match stmt {
            AIStatement::GoalDeclaration {
                goal_id,
                description,
                success_criteria,
                priority,
                deadline,
            } => {
                // Compile goal declaration as a call to AI runtime
                instrs.push(self.create_instr(
                    "ai_goal_decl",
                    serde_json::json!({
                        "goal_id": goal_id,
                        "description": description,
                        "success_criteria": success_criteria,
                        "priority": format!("{:?}", priority),
                        "deadline": deadline
                    }),
                    meta,
                ));
            }
            AIStatement::ProgressUpdate {
                goal_id,
                progress,
                status_message,
                metrics,
            } => {
                instrs.push(self.create_instr(
                    "ai_progress_update",
                    serde_json::json!({
                        "goal_id": goal_id,
                        "progress": progress,
                        "status_message": status_message,
                        "metrics": metrics
                    }),
                    meta,
                ));
            }
            AIStatement::KnowledgeSharing {
                knowledge_type,
                content,
                recipients,
                retention_policy,
            } => {
                instrs.push(self.create_instr(
                    "ai_knowledge_share",
                    serde_json::json!({
                        "knowledge_type": format!("{:?}", knowledge_type),
                        "content": content,
                        "recipients": recipients,
                        "retention_policy": format!("{:?}", retention_policy)
                    }),
                    meta,
                ));
            }
            AIStatement::CapabilityDiscovery { .. } => {
                // CRUSH-265: declined — this would compile to a silent NOP on CVM1.
                // Fail loudly at compile time instead; porting onto `ai_native` is a
                // later ticket.
                bail!(
                    "`capability_discovery` isn't supported yet (CRUSH-265): it would compile to a no-op"
                );
            }
            AIStatement::AdaptationRequest { .. } => {
                // CRUSH-265: declined — this would compile to a silent NOP on CVM1.
                // Fail loudly at compile time instead; porting onto `ai_native` is a
                // later ticket.
                bail!(
                    "`adaptation_request` isn't supported yet (CRUSH-265): it would compile to a no-op"
                );
            }
            AIStatement::SemanticSwitch { .. } => {
                // CRUSH-265: declined — the `ai_semantic_switch` opcode lowers to a
                // silent NOP on CVM1 (the case blocks would run, but the dispatch
                // itself does nothing, so the first case always wins). Fail loudly
                // at compile time instead; porting onto `ai_native` is a later ticket.
                bail!(
                    "`semantic_switch` isn't supported yet (CRUSH-265): it would compile to a no-op"
                );
            }
        }
        Ok(())
    }

    fn compile_expr(&mut self, expr: &Expression, instrs: &mut Vec<Instruction>) -> Result<()> {
        self.compile_expr_with_name_hint(expr, instrs, None)
    }

    /// `a && b` / `a || b` evaluate `b` only when `a` doesn't decide the
    /// result (CRUSH-125). Both still produce a bool, as the eager `and`/`or`
    /// opcodes did. Only `jmp_if_not` / `jmp` are used — the same branches
    /// `if` compiles to, so every backend already supports them:
    ///
    /// ```text
    /// &&:  <a> jmp_if_not F  <b> jmp_if_not F  push true  jmp E  F: push false  E:
    /// ||:  <a> jmp_if_not B  jmp T  B: <b> jmp_if_not F  T: push true  jmp E  F: push false  E:
    /// ```
    fn compile_short_circuit(
        &mut self,
        operator: &str,
        left: &Expression,
        right: &Expression,
        meta: &HashMap<String, serde_json::Value>,
        instrs: &mut Vec<Instruction>,
    ) -> Result<()> {
        let is_and = matches!(operator, "and" | "&&");
        let mut to_false = Vec::new();
        let mut to_true = Vec::new();

        self.compile_expr(left, instrs)?;
        let left_falsy = instrs.len();
        instrs.push(self.create_instr("jmp_if_not", serde_json::json!({"target": 0}), meta));
        if is_and {
            to_false.push(left_falsy);
        } else {
            to_true.push(instrs.len());
            instrs.push(self.create_instr("jmp", serde_json::json!({"target": 0}), meta));
            let eval_right = instrs.len();
            instrs[left_falsy].args = serde_json::json!({"target": eval_right});
        }

        self.compile_expr(right, instrs)?;
        to_false.push(instrs.len());
        instrs.push(self.create_instr("jmp_if_not", serde_json::json!({"target": 0}), meta));

        let true_label = instrs.len();
        instrs.push(self.create_typed_instr(OpCode::PushBool(true), meta)?);
        let to_end = instrs.len();
        instrs.push(self.create_instr("jmp", serde_json::json!({"target": 0}), meta));
        let false_label = instrs.len();
        instrs.push(self.create_typed_instr(OpCode::PushBool(false), meta)?);
        let end_label = instrs.len();

        for idx in to_false {
            instrs[idx].args = serde_json::json!({"target": false_label});
        }
        for idx in to_true {
            instrs[idx].args = serde_json::json!({"target": true_label});
        }
        instrs[to_end].args = serde_json::json!({"target": end_label});
        Ok(())
    }

    fn compile_expr_with_name_hint(
        &mut self,
        expr: &Expression,
        instrs: &mut Vec<Instruction>,
        name_hint: Option<&str>,
    ) -> Result<()> {
        match expr {
            Expression::IntLiteral { value, meta } => {
                instrs.push(self.create_typed_instr(OpCode::PushInt(*value), meta)?);
            }
            Expression::FloatLiteral { value, meta } => {
                instrs.push(self.create_typed_instr(OpCode::PushFloat(*value), meta)?);
            }
            Expression::StringLiteral { value, meta } => {
                instrs.push(self.create_typed_instr(OpCode::PushStr(value.clone()), meta)?);
            }
            Expression::BoolLiteral { value, meta } => {
                instrs.push(self.create_typed_instr(OpCode::PushBool(*value), meta)?);
            }
            Expression::NullLiteral { meta } => {
                instrs.push(self.create_typed_instr(OpCode::PushNull, meta)?);
            }
            Expression::Var { name, meta } => {
                let outer = self
                    .lambda_outer_vars
                    .iter()
                    .any(|o| o.contains(name.as_str()));
                let declared = self.declared_vars.contains(name.as_str());
                match self.function_arity.get(name.as_str()) {
                    // A function's name used as a value (`apply(fib, 3)`).
                    Some(&arity) if !declared && !outer => {
                        instrs.push(self.create_instr(
                            "make_closure",
                            serde_json::json!({"function": name, "arity": arity, "ncap": 0}),
                            meta,
                        ));
                    }
                    // A class name used as a value (CRUSH-277 D8): JS
                    // `const K = Counter`, a class passed to a function,
                    // `Counter` exported. A local of the same name (a
                    // declared var, a capture) shadows it, as in JS.
                    _ if !declared && !outer && self.kind(name).is_some() => {
                        instrs.push(self.create_instr(
                            "load_kind",
                            serde_json::json!({"kind": name}),
                            meta,
                        ));
                    }
                    _ => {
                        self.check_lambda_capture(name)?;
                        instrs.push(self.create_typed_instr(OpCode::Load(name.clone()), meta)?);
                    }
                }
            }
            Expression::BinaryOp {
                operator,
                left,
                right,
                meta,
            } => {
                if matches!(operator.as_str(), "and" | "&&" | "or" | "||") {
                    return self.compile_short_circuit(operator, left, right, meta, instrs);
                }
                // `a ** b`: exact for int ** non-negative int, float otherwise
                // (one shared implementation in every engine; `math_pow` is
                // always float).
                if operator == "**" {
                    self.all_permissions.insert("math.power".to_string());
                    self.compile_expr(left, instrs)?;
                    self.compile_expr(right, instrs)?;
                    instrs.push(self.create_instr(
                        "cap_call",
                        serde_json::json!({"name": "math.power", "argc": 2}),
                        meta,
                    ));
                    return Ok(());
                }
                self.compile_expr(left, instrs)?;
                self.compile_expr(right, instrs)?;
                // Bitwise operators (#425, ruling H1): Int operands only, a
                // shift count outside 0..=63 is ArithmeticOverflow, i64 on
                // every engine. They used to fail here as `Unsupported op`.
                let bitwise = match operator.as_str() {
                    "&" => Some("bit_and"),
                    "|" => Some("bit_or"),
                    "^" => Some("bit_xor"),
                    "<<" => Some("shl"),
                    ">>" => Some("shr"),
                    _ => None,
                };
                if let Some(op) = bitwise {
                    instrs.push(self.create_instr(op, serde_json::json!({}), meta));
                    return Ok(());
                }
                let opcode = match operator.as_str() {
                    "+" => OpCode::Add,
                    "-" => OpCode::Sub,
                    "*" => OpCode::Mul,
                    "/" | "//" => OpCode::Div,
                    "%" => OpCode::Mod,
                    "===" | "==" => OpCode::Eq,
                    "!==" | "!=" => OpCode::Ne,
                    "<" => OpCode::Lt,
                    ">" => OpCode::Gt,
                    "<=" => OpCode::Le,
                    ">=" => OpCode::Ge,
                    _ => bail!("Unsupported op: {}", operator),
                };
                instrs.push(self.create_typed_instr(opcode, meta)?);
            }
            Expression::UnaryOp {
                operator,
                operand,
                meta,
            } => {
                self.compile_expr(operand, instrs)?;
                let opcode = match operator.as_str() {
                    "-" => OpCode::Neg,
                    "not" | "!" => {
                        instrs.push(self.create_instr("not", serde_json::json!({}), meta));
                        return Ok(());
                    }
                    // Bitwise NOT (#425, ruling H1): Int only.
                    "~" => {
                        instrs.push(self.create_instr("bit_not", serde_json::json!({}), meta));
                        return Ok(());
                    }
                    _ => bail!("Unsupported op: {}", operator),
                };
                instrs.push(self.create_typed_instr(opcode, meta)?);
            }
            Expression::Construct { kind, args, meta } => {
                // CRUSH-277 D3: `new C(…)` from a walker. The Kind must be
                // one the program's COSM declares — a walker naming a kind
                // it didn't declare is a compile error, not a runtime one.
                if self.kind(kind).is_none() {
                    bail!(
                        "line {}: `new {kind}(…)` constructs a kind the program doesn't declare",
                        meta.get("line").and_then(|v| v.as_u64()).unwrap_or(0)
                    );
                }
                for arg in args.iter().rev() {
                    self.compile_arg(arg, instrs)?;
                }
                instrs.push(self.create_instr(
                    "construct",
                    serde_json::json!({"kind": kind, "argc": args.len()}),
                    meta,
                ));
            }
            Expression::Call {
                function,
                args,
                meta,
            } => {
                if meta.get("rust_source_call") == Some(&serde_json::Value::Bool(true))
                    && self.local_functions.contains(function)
                {
                    // Numeric summaries describe the Rust function, including
                    // when its name shadows a compiler builtin. Evaluate Rust
                    // arguments left-to-right, then restore the stack ABI order.
                    let mut temporaries = Vec::new();
                    for arg in args {
                        let name = format!("__crush_rust_call_arg_{}", self.temp_counter);
                        self.temp_counter += 1;
                        self.compile_arg(arg, instrs)?;
                        instrs.push(self.create_instr(
                            "store",
                            serde_json::json!({"name": name, "raw": true}),
                            meta,
                        ));
                        temporaries.push(name);
                    }
                    for name in temporaries.iter().rev() {
                        instrs.push(self.create_instr(
                            "load",
                            serde_json::json!({"name": name}),
                            meta,
                        ));
                    }
                    instrs.push(self.create_instr(
                        "call",
                        serde_json::json!({"function": function, "argc": args.len()}),
                        meta,
                    ));
                    return Ok(());
                }
                if let Some(intrinsic) = crate::walker_intrinsics::lookup(function) {
                    intrinsic.validate(function, args)?;
                }
                if function == "__crush_apply__" {
                    self.compile_expr(&args[0], instrs)?;
                    self.compile_expr(&args[1], instrs)?;
                    instrs.push(self.create_typed_instr(OpCode::CallValueApply, meta)?);
                    return Ok(());
                }
                // #78: `f(x)` where `f` is a variable (a lambda passed in as an
                // argument, say) would otherwise compile to a capability call
                // named "f". It holds a function value: call it through the
                // value (CRUSH-251). A `let`-bound lambda alias in scope is
                // called directly.
                let aliased = self.resolve_lambda_alias(function);
                if aliased.is_none() && !function.contains('.') {
                    // `f` from an enclosing function would be a capture (step 3).
                    self.check_lambda_capture(function)?;
                }
                let function: &String = aliased.as_ref().unwrap_or(function);
                if aliased.is_none()
                    && !function.contains('.')
                    && self.declared_vars.contains(function.as_str())
                {
                    // Args last-first (as for `call`), then the callee on top.
                    for arg in args.iter().rev() {
                        self.compile_arg(arg, instrs)?;
                    }
                    instrs.push(self.create_typed_instr(OpCode::Load(function.clone()), meta)?);
                    instrs.push(self.create_instr(
                        "call_value",
                        serde_json::json!({"argc": args.len()}),
                        meta,
                    ));
                } else if function == "len" {
                    if args.len() != 1 {
                        bail!("len() expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr("len", serde_json::json!({}), meta));
                } else if function == "parallel_map"
                    && (meta.contains_key(crate::import_system::BUILTIN_PROBE_META)
                        || !self.local_functions.contains("parallel_map"))
                {
                    // #175: a VM capability (it starts workers); capabilities
                    // take their arguments in order.
                    if args.len() != 2 {
                        bail!("parallel_map(items, f) expects exactly 2 arguments");
                    }
                    for arg in args {
                        self.compile_expr(arg, instrs)?;
                    }
                    self.all_permissions.insert("parallel_map".to_string());
                    instrs.push(self.create_instr(
                        "cap_call",
                        serde_json::json!({"name": "parallel_map", "argc": 2}),
                        meta,
                    ));
                } else if function == "print" {
                    self.all_permissions.insert("io.print".to_string());
                    for arg in args {
                        self.compile_expr(arg, instrs)?;
                    }
                    instrs.push(self.create_instr(
                        "cap_call",
                        serde_json::json!({"name": "io.print", "argc": args.len()}),
                        meta,
                    ));
                } else if function == "str.contains" {
                    if args.len() != 2 {
                        bail!("str.contains() expects exactly 2 arguments");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    self.compile_expr(&args[1], instrs)?;
                    instrs.push(self.create_instr("str_contains", serde_json::json!({}), meta));
                } else if function == "str.starts_with" {
                    if args.len() != 2 {
                        bail!("str.starts_with() expects exactly 2 arguments");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    self.compile_expr(&args[1], instrs)?;
                    instrs.push(self.create_instr("str_starts_with", serde_json::json!({}), meta));
                } else if function == "str.ends_with" {
                    if args.len() != 2 {
                        bail!("str.ends_with() expects exactly 2 arguments");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    self.compile_expr(&args[1], instrs)?;
                    instrs.push(self.create_instr("str_ends_with", serde_json::json!({}), meta));
                } else if function == "str.to_upper" {
                    if args.len() != 1 {
                        bail!("str.to_upper() expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr("str_to_upper", serde_json::json!({}), meta));
                } else if function == "str.to_lower" {
                    if args.len() != 1 {
                        bail!("str.to_lower() expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr("str_to_lower", serde_json::json!({}), meta));
                } else if function == "str.trim" {
                    if args.len() != 1 {
                        bail!("str.trim() expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr("str_trim", serde_json::json!({}), meta));
                } else if function == "math.pow" {
                    if args.len() != 2 {
                        bail!("math.pow() expects exactly 2 arguments");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    self.compile_expr(&args[1], instrs)?;
                    instrs.push(self.create_instr("math_pow", serde_json::json!({}), meta));
                } else if function == "math.sqrt" {
                    if args.len() != 1 {
                        bail!("math.sqrt() expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr("math_sqrt", serde_json::json!({}), meta));
                } else if function == "math.abs" {
                    if args.len() != 1 {
                        bail!("math.abs() expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr("math_abs", serde_json::json!({}), meta));
                } else if function == "math.round" {
                    if args.len() != 1 {
                        bail!("math.round() expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr("math_round", serde_json::json!({}), meta));
                } else if function == "math.floor" {
                    if args.len() != 1 {
                        bail!("math.floor() expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr("math_floor", serde_json::json!({}), meta));
                } else if function == "math.ceil" {
                    if args.len() != 1 {
                        bail!("math.ceil() expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr("math_ceil", serde_json::json!({}), meta));
                } else if function == "str.split" {
                    if args.len() != 2 {
                        bail!("str.split() expects exactly 2 arguments");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    self.compile_expr(&args[1], instrs)?;
                    instrs.push(self.create_instr("str_split", serde_json::json!({}), meta));
                } else if function == "str.replace" {
                    if args.len() != 3 {
                        bail!("str.replace() expects exactly 3 arguments");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    self.compile_expr(&args[1], instrs)?;
                    self.compile_expr(&args[2], instrs)?;
                    instrs.push(self.create_instr("str_replace", serde_json::json!({}), meta));
                } else if function == "str.join" {
                    if args.len() != 2 {
                        bail!("str.join() expects exactly 2 arguments");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    self.compile_expr(&args[1], instrs)?;
                    instrs.push(self.create_instr("str_join", serde_json::json!({}), meta));
                } else if function == "make_range" || function == "range" {
                    // 1–3 args: the capability runtime takes `stop`, `start, stop`
                    // or `start, stop, step` and rejects an empty call
                    // (crush-vm::make_range). Checked here too so the compile
                    // time contract matches the runtime and the checker's
                    // table (CRUSH-111).
                    if args.is_empty() || args.len() > 3 {
                        bail!(
                            "make_range() expects 1 to 3 arguments, found {}",
                            args.len()
                        );
                    }
                    let argc = args.len();
                    for arg in args {
                        self.compile_expr(arg, instrs)?;
                    }
                    instrs.push(self.create_instr(
                        "cap_call",
                        serde_json::json!({"name": "make_range", "argc": argc}),
                        meta,
                    ));
                } else if function == "arr_set" {
                    if args.len() != 3 {
                        bail!("arr_set() expects exactly 3 arguments");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    self.compile_expr(&args[1], instrs)?;
                    self.compile_expr(&args[2], instrs)?;
                    instrs.push(self.create_instr(
                        "cap_call",
                        serde_json::json!({"name": "arr_set", "argc": 3}),
                        meta,
                    ));
                } else if function == "arr_get" {
                    if args.len() != 2 {
                        bail!("arr_get() expects exactly 2 arguments");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    self.compile_expr(&args[1], instrs)?;
                    instrs.push(self.create_instr(
                        "cap_call",
                        serde_json::json!({"name": "arr_get", "argc": 2}),
                        meta,
                    ));
                } else if (function == "has_key" || function == "map_get")
                    && (meta.contains_key(crate::import_system::BUILTIN_PROBE_META)
                        || !self.local_functions.contains(function))
                {
                    // CRUSH-347: has_key(m, k) / map_get(m, k, default),
                    // lowered to cap_call. A function or variable of that
                    // name shadows the builtin in its own file (CRUSH-802; a
                    // variable was taken by `call_value` above): the names
                    // were free before 0.15 and packages define them. An
                    // imported module's builtin call carries a mark, so another
                    // file's function cannot take it. Out of line + #[inline(never)]:
                    // this chain is recursive and its debug-build frame is
                    // close to the deep-nesting test's 16 MiB limit — growing
                    // it overflowed deep-nesting-compile on CI. Keep new
                    // builtin arms out of the chain body the same way.
                    self.compile_map_probe(function, args, instrs, meta)?;
                } else if function == "array.push" {
                    if args.len() != 2 {
                        bail!("array.push() expects exactly 2 arguments");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    self.compile_expr(&args[1], instrs)?;
                    instrs.push(self.create_instr("array_push", serde_json::json!({}), meta));
                } else if function == "array.pop" {
                    if args.len() != 1 {
                        bail!("array.pop() expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    // The `array_pop` op leaves [array, value]; `array.pop(a)` is
                    // an expression whose value is the element, so drop the
                    // array — otherwise it shifts the operands of whatever
                    // encloses the call (`print(len(a), a.pop())` printed the array).
                    instrs.push(self.create_instr("array_pop", serde_json::json!({}), meta));
                    instrs.push(self.create_instr("swap", serde_json::json!({}), meta));
                    instrs.push(self.create_instr("pop", serde_json::json!({}), meta));
                } else if function == "__crush_slice__" {
                    // `t[start:stop:step]` (null bounds = from the edge).
                    if args.len() != 4 {
                        bail!("slice as a value (outside a subscript) is not supported yet");
                    }
                    self.all_permissions.insert("seq.slice".to_string());
                    for a in args {
                        self.compile_expr(a, instrs)?;
                    }
                    instrs.push(self.create_instr(
                        "cap_call",
                        serde_json::json!({"name": "seq.slice", "argc": 4}),
                        meta,
                    ));
                } else if function == "__crush_setindex__" {
                    // Intrinsic: indexed assignment lowered from walker (e.g., `arr[i] = val`)
                    // args[0] = target, args[1] = index, args[2] = value
                    if args.len() != 3 {
                        bail!("__crush_setindex__ expects exactly 3 arguments");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    self.compile_expr(&args[1], instrs)?;
                    self.compile_expr(&args[2], instrs)?;
                    instrs.push(self.create_instr(
                        "cap_call",
                        serde_json::json!({"name": "arr_set", "argc": 3}),
                        meta,
                    ));
                } else if function == "__crush_has__" {
                    // Intrinsic: does the value have the named member
                    // (CASM `has_member`)? The key must be a literal —
                    // the op carries it as an operand. Used by the JS
                    // walker to tell a missing property (which takes a
                    // destructuring default) from one present with
                    // value null (which does not) — CRUSH-284 review.
                    // args[0] = target, args[1] = key literal
                    if args.len() != 2 {
                        bail!("__crush_has__ expects exactly 2 arguments");
                    }
                    let Expression::StringLiteral { value: key, .. } = &args[1] else {
                        bail!("__crush_has__ expects a literal member name");
                    };
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr(
                        "has_member",
                        serde_json::json!({"name": key}),
                        meta,
                    ));
                } else if function == "__crush_deffield__" {
                    // Intrinsic: define an own field on an instance,
                    // bypassing setters (a JS class field initialiser:
                    // [[Define]], not [[Set]]) — CRUSH-285 review #6.
                    // NOTE (re-review): this rides a `cap_call`, so a
                    // host running with an `allowed_caps` list must
                    // grant `define_field` or class fields are denied;
                    // it is VM-internal dispatch (cosm_rt::index_cap),
                    // never a host capability. Promoting it to a real
                    // op is the fix if that ever bites.
                    // args[0] = target, args[1] = name, args[2] = value
                    if args.len() != 3 {
                        bail!("__crush_deffield__ expects exactly 3 arguments");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    self.compile_expr(&args[1], instrs)?;
                    self.compile_expr(&args[2], instrs)?;
                    instrs.push(self.create_instr(
                        "cap_call",
                        serde_json::json!({"name": "define_field", "argc": 3}),
                        meta,
                    ));
                } else if function == "__crush_rebind__" {
                    // A fresh binding holding the variable's current value
                    // (JS `for (let ..)` per-iteration copy, CRUSH-251 step
                    // 4b): closures made so far keep the old binding. Only a
                    // boxed (captured) variable has a binding to renew.
                    let Some(Expression::Var { name, .. }) = args.first() else {
                        bail!("__crush_rebind__ expects a variable");
                    };
                    if self.boxed.contains(name.as_str()) {
                        instrs.push(self.create_instr(
                            "load_cell",
                            serde_json::json!({"name": name}),
                            meta,
                        ));
                        instrs.push(self.create_instr("cell_new", serde_json::json!({}), meta));
                        instrs.push(self.create_instr(
                            "store",
                            serde_json::json!({"name": name, "raw": true}),
                            meta,
                        ));
                    }
                    instrs.push(self.create_instr("push_null", serde_json::json!({}), meta));
                } else if function == "__crush_assign__" {
                    // Intrinsic: assignment lowered from walker (e.g., `x = 42` in JS)
                    // args[0] = target Var, args[1] = value expression
                    if args.len() != 2 {
                        bail!("__crush_assign__ expects exactly 2 arguments");
                    }
                    if let Expression::Var { name, .. } = &args[0] {
                        self.reject_lambda_alias_reassignment(name)?;
                    }
                    self.compile_expr(&args[1], instrs)?;
                    if let Expression::Var { name, meta: _ } = &args[0] {
                        instrs.push(self.create_instr(
                            "store",
                            serde_json::json!({"name": name}),
                            meta,
                        ));
                        // store pops the value; push null so the enclosing ExprStmt pop doesn't underflow
                        instrs.push(self.create_instr("push_null", serde_json::json!({}), meta));
                    } else {
                        bail!("__crush_assign__ target must be a variable");
                    }
                } else if function == "__crush_rust_int_cast__" {
                    // Shared CASM expansion: one source evaluation, no new
                    // runtime opcode, host capability, temporary binding or ABI.
                    self.compile_expr(&args[0], instrs)?;
                    let Expression::IntLiteral { value: width, .. } = args[1] else {
                        unreachable!()
                    };
                    let Expression::BoolLiteral { value: signed, .. } = args[2] else {
                        unreachable!()
                    };
                    if width != 64 {
                        let modulus = 1i64 << width;
                        instrs.push(self.create_typed_instr(OpCode::PushInt(modulus), meta)?);
                        instrs.push(self.create_typed_instr(OpCode::Mod, meta)?);
                        // Rust/Crush remainder has the dividend's sign. Make
                        // the low bits nonnegative before interpreting sign.
                        instrs.push(self.create_typed_instr(OpCode::Dup, meta)?);
                        instrs.push(self.create_typed_instr(OpCode::PushInt(0), meta)?);
                        instrs.push(self.create_typed_instr(OpCode::Lt, meta)?);
                        let skip = instrs.len();
                        instrs.push(self.create_instr(
                            "jmp_if_not",
                            serde_json::json!({"target": 0}),
                            meta,
                        ));
                        instrs.push(self.create_typed_instr(OpCode::PushInt(modulus), meta)?);
                        instrs.push(self.create_typed_instr(OpCode::Add, meta)?);
                        instrs[skip].args = serde_json::json!({"target": instrs.len()});
                        if signed {
                            instrs.push(self.create_typed_instr(OpCode::Dup, meta)?);
                            instrs
                                .push(self.create_typed_instr(OpCode::PushInt(modulus / 2), meta)?);
                            instrs.push(self.create_typed_instr(OpCode::Ge, meta)?);
                            let skip = instrs.len();
                            instrs.push(self.create_instr(
                                "jmp_if_not",
                                serde_json::json!({"target": 0}),
                                meta,
                            ));
                            instrs.push(self.create_typed_instr(OpCode::PushInt(modulus), meta)?);
                            instrs.push(self.create_typed_instr(OpCode::Sub, meta)?);
                            instrs[skip].args = serde_json::json!({"target": instrs.len()});
                        }
                    }
                } else if function == "__crush_not__" {
                    if args.len() != 1 {
                        bail!("__crush_not__ expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr("not", serde_json::json!({}), meta));
                } else if function == "__crush_bit_not__" {
                    if args.len() != 1 {
                        bail!("__crush_bit_not__ expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr("bit_not", serde_json::json!({}), meta));
                } else if function == "__crush_neg__" {
                    if args.len() != 1 {
                        bail!("__crush_neg__ expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr("neg", serde_json::json!({}), meta));
                } else if function == "__crush_pos__" {
                    if args.len() != 1 {
                        bail!("__crush_pos__ expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    // unary plus is identity — result is already on stack
                } else if function == "__crush_subscript__" {
                    if args.len() != 2 {
                        bail!("__crush_subscript__ expects exactly 2 arguments");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    self.compile_expr(&args[1], instrs)?;
                    instrs.push(self.create_instr("arr_get", serde_json::json!({}), meta));
                } else if function == "__crush_ternary__" {
                    if args.len() != 3 {
                        bail!("__crush_ternary__ expects exactly 3 arguments");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    let jmp_if_not_idx = instrs.len();
                    instrs.push(self.create_instr(
                        "jmp_if_not",
                        serde_json::json!({"target": 0}),
                        meta,
                    ));
                    self.compile_expr(&args[1], instrs)?;
                    let jmp_end_idx = instrs.len();
                    instrs.push(self.create_instr("jmp", serde_json::json!({"target": 0}), meta));
                    let else_start = instrs.len();
                    instrs[jmp_if_not_idx].args = serde_json::json!({"target": else_start});
                    self.compile_expr(&args[2], instrs)?;
                    let end_label = instrs.len();
                    instrs[jmp_end_idx].args = serde_json::json!({"target": end_label});
                } else if function == "__crush_js_or__" || function == "__crush_js_and__" {
                    // JS `a || b` / `a && b`: the deciding operand itself, by JS
                    // truthiness (`js.truthy`); `b` runs only when `a` doesn't
                    // decide. Crush's own `||`/`&&` (compile_short_circuit) stay
                    // boolean.
                    //   ||:  <a> dup js.truthy jmp_if_not R  jmp E  R: pop <b>  E:
                    //   &&:  <a> dup js.truthy jmp_if_not E  pop <b>  E:
                    if args.len() != 2 {
                        bail!("{function} expects exactly 2 arguments");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_typed_instr(OpCode::Dup, meta)?);
                    self.all_permissions.insert("js.truthy".to_string());
                    instrs.push(self.create_instr(
                        "cap_call",
                        serde_json::json!({"name": "js.truthy", "argc": 1}),
                        meta,
                    ));
                    let test_idx = instrs.len();
                    instrs.push(self.create_instr(
                        "jmp_if_not",
                        serde_json::json!({"target": 0}),
                        meta,
                    ));
                    let mut to_end = Vec::new();
                    if function == "__crush_js_or__" {
                        to_end.push(instrs.len());
                        instrs.push(self.create_instr(
                            "jmp",
                            serde_json::json!({"target": 0}),
                            meta,
                        ));
                        let rhs = instrs.len();
                        instrs[test_idx].args = serde_json::json!({"target": rhs});
                    } else {
                        to_end.push(test_idx);
                    }
                    instrs.push(self.create_typed_instr(OpCode::Pop, meta)?);
                    self.compile_expr(&args[1], instrs)?;
                    let end_label = instrs.len();
                    for idx in to_end {
                        instrs[idx].args = serde_json::json!({"target": end_label});
                    }
                } else if function == "__crush_pre_inc__"
                    || function == "__crush_post_inc__"
                    || function == "__crush_pre_dec__"
                    || function == "__crush_post_dec__"
                {
                    if args.len() != 1 {
                        bail!("{function} expects exactly 1 argument");
                    }
                    let var_name = if let Expression::Var { name, .. } = &args[0] {
                        name.clone()
                    } else {
                        bail!("{function} target must be a variable");
                    };
                    let is_inc = function.contains("inc");
                    let is_pre = function.contains("pre");
                    self.compile_expr(&args[0], instrs)?; // load var
                    if !is_pre {
                        instrs.push(self.create_typed_instr(OpCode::Dup, meta)?);
                    }
                    instrs.push(self.create_instr(
                        "push_int",
                        serde_json::json!({"value": 1}),
                        meta,
                    ));
                    if is_inc {
                        instrs.push(self.create_instr("add", serde_json::json!({}), meta));
                    } else {
                        instrs.push(self.create_instr("sub", serde_json::json!({}), meta));
                    }
                    if is_pre {
                        instrs.push(self.create_typed_instr(OpCode::Dup, meta)?);
                    }
                    instrs.push(self.create_instr(
                        "store",
                        serde_json::json!({"name": var_name}),
                        meta,
                    ));
                } else if function == "__crush_deref__" {
                    if args.len() != 1 {
                        bail!("__crush_deref__ expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr(
                        "cap_call",
                        serde_json::json!({"name": "__crush_deref__", "argc": 1}),
                        meta,
                    ));
                } else if function == "__crush_addr_of__" {
                    if args.len() != 1 {
                        bail!("__crush_addr_of__ expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr(
                        "cap_call",
                        serde_json::json!({"name": "__crush_addr_of__", "argc": 1}),
                        meta,
                    ));
                } else if function == "__crush_unary__" {
                    if args.len() != 1 {
                        bail!("__crush_unary__ expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr(
                        "cap_call",
                        serde_json::json!({"name": "__crush_unary__", "argc": 1}),
                        meta,
                    ));
                } else if function == "ai_synthesize" {
                    // ai_synthesize(type_str [, constraints=[...]]) — lower to ai_synthesize CASM
                    let type_str = if let Some(Expression::StringLiteral { value, .. }) =
                        args.first()
                    {
                        value.clone()
                    } else {
                        bail!(
                            "ai_synthesize: first argument must be a string literal (output type)"
                        );
                    };
                    let constraints: Vec<String> = if args.len() > 1 {
                        if let Expression::ArrayLiteral { elements, .. } = &args[1] {
                            elements
                                .iter()
                                .filter_map(|e| {
                                    if let Expression::StringLiteral { value, .. } = e {
                                        Some(value.clone())
                                    } else {
                                        None
                                    }
                                })
                                .collect()
                        } else {
                            Vec::new()
                        }
                    } else {
                        Vec::new()
                    };
                    instrs.push(self.create_instr(
                        "ai_synthesize",
                        serde_json::json!({
                            "output_type": type_str,
                            "constraints": constraints
                        }),
                        meta,
                    ));
                } else if function == "ai_semantic_match" {
                    // ai_semantic_match(target, concept_str [, threshold]) — lower to ai_semantic_match CASM
                    if args.len() < 2 {
                        bail!("ai_semantic_match: expects at least 2 arguments (target, concept)");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    let concept = if let Expression::StringLiteral { value, .. } = &args[1] {
                        value.clone()
                    } else {
                        bail!(
                            "ai_semantic_match: second argument must be a string literal (concept)"
                        );
                    };
                    let threshold =
                        if let Some(Expression::FloatLiteral { value, .. }) = args.get(2) {
                            *value
                        } else {
                            0.8
                        };
                    instrs.push(self.create_instr(
                        "ai_semantic_match",
                        serde_json::json!({
                            "concept": concept,
                            "confidence_threshold": threshold,
                            "stack_args": 1
                        }),
                        meta,
                    ));
                } else {
                    // Check for method-call syntax: obj.method(args)
                    if let Some(dot_pos) = function.find('.') {
                        let obj_name = &function[..dot_pos];
                        let method = &function[dot_pos + 1..];
                        instrs.push(self.create_instr(
                            "load",
                            serde_json::json!({"name": obj_name}),
                            meta,
                        ));
                        // Push args in order: the receiver is already on the stack, then each
                        // argument, then cap_call pops them off in the same order the capability
                        // expects (receiver, arg1, arg2, …). Pushes are in order because the
                        // stack is LIFO and cap_call reads params bottom-up (unlike the `call`
                        // user-function path below, where last-to-first is right per CRUSH-138).
                        for arg in args {
                            self.compile_expr(arg, instrs)?;
                        }
                        instrs.push(self.create_instr(
                            "cap_call",
                            serde_json::json!({"name": method, "argc": args.len() + 1}),
                            meta,
                        ));
                    } else if let Some(kind) = self.constructed_kind(function) {
                        // COSM K1.4: `C(…)` of a Kind built by a constructor
                        // function — CONSTRUCT (arguments last-first, as for `call`).
                        for arg in args.iter().rev() {
                            self.compile_arg(arg, instrs)?;
                        }
                        instrs.push(self.create_instr(
                            "construct",
                            serde_json::json!({"kind": kind, "argc": args.len()}),
                            meta,
                        ));
                    } else {
                        // Push args in REVERSE order so the callee's `store param` instructions
                        // pop them in the correct order (stack is LIFO: last pushed = first popped).
                        for arg in args.iter().rev() {
                            self.compile_arg(arg, instrs)?;
                        }
                        instrs.push(self.create_instr(
                            "call",
                            serde_json::json!({"function": function, "argc": args.len()}),
                            meta,
                        ));
                    }
                }
            }
            Expression::VectorMath {
                operator,
                args,
                meta,
            } => {
                for arg in args {
                    self.compile_expr(arg, instrs)?;
                }
                instrs.push(self.create_instr(operator, serde_json::json!({}), meta));
            }
            Expression::MethodCall {
                target,
                method,
                args,
                meta,
            } => {
                // CRUSH-277 S5: a method call on a computed receiver: the
                // member resolves on the receiver's Kind at run time
                // (`call_member`: arguments last-first, the receiver on
                // top) — the same convention the dotted `CapabilityCall`
                // path uses for named variables.
                for arg in args.iter().rev() {
                    self.compile_arg(arg, instrs)?;
                }
                self.compile_expr(target, instrs)?;
                instrs.push(self.create_instr(
                    "call_member",
                    serde_json::json!({"name": method, "argc": args.len()}),
                    meta,
                ));
            }
            Expression::CallValue { callee, args, meta } => {
                // CRUSH-363: a call on a computed callee (`h[k](41)`,
                // `f(x)(y)`, `make_adder()(3)`). The exact instruction shape
                // the declared-variable path above emits for
                // `let f = …; f(args)`: arguments last-first (as for
                // `call`), the callee value on top, then `call_value` — so
                // semantics are identical to the two-step form, and a
                // non-function value still fails at run time
                // ("<type> is not callable").
                for arg in args.iter().rev() {
                    self.compile_arg(arg, instrs)?;
                }
                self.compile_expr(callee, instrs)?;
                instrs.push(self.create_instr(
                    "call_value",
                    serde_json::json!({"argc": args.len()}),
                    meta,
                ));
            }
            Expression::CapabilityCall { name, args, meta } => {
                // Walkers resolve method receivers before emitting named caps.
                // Only unresolved parser calls need the `obj.method` heuristic.
                let resolved_capability = meta
                    .get("resolved_capability")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false);
                if name == "len" {
                    if args.len() != 1 {
                        bail!("len() expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr("len", serde_json::json!({}), meta));
                } else if name == "type_of" {
                    // The CASM `type_of` op (CVM1 `TYPEOF`): the value's runtime
                    // type name. Used by the JS walker's `for-in` guard
                    // (CRUSH-zorro-23). Strings are "str" on the CVM1 VMs and
                    // "string" on FastVM/JIT; an AOT backend without the op
                    // refuses it at compile time.
                    if args.len() != 1 {
                        bail!("type_of() expects exactly 1 argument");
                    }
                    self.compile_expr(&args[0], instrs)?;
                    instrs.push(self.create_instr("type_of", serde_json::json!({}), meta));
                } else if (name == "array.push" || name == "array.pop")
                    && (resolved_capability
                        || (!self.declared_vars.contains("array")
                            && !self.local_functions.contains(name)))
                {
                    // The parser emits `array.push(a, x)` / `array.pop(a)` as a
                    // dotted CapabilityCall, not a `Call`, so the `Call`-branch
                    // intrinsics above never saw them and they fell through to
                    // an unknown `cap_call "array.push"`. Lower them to the same
                    // ARR_PUSH / ARR_POP instructions every backend implements
                    // (nanovm's sbl_core.crush relies on both — CRUSH-122).
                    let (op, argc) = if name == "array.push" {
                        ("array_push", 2)
                    } else {
                        ("array_pop", 1)
                    };
                    if args.len() != argc {
                        bail!("{name}() expects exactly {argc} argument(s)");
                    }
                    for arg in args {
                        self.compile_expr(arg, instrs)?;
                    }
                    instrs.push(self.create_instr(op, serde_json::json!({}), meta));
                    if op == "array_pop" {
                        // ARR_POP leaves the array *and* the value (every
                        // backend); the expression's value is just the
                        // element, so drop the array under it. Without this
                        // `let v = array.pop(a)` leaked the array on the stack
                        // (found by CRUSH-142's strict differential test).
                        instrs.push(self.create_instr("swap", serde_json::json!({}), meta));
                        instrs.push(self.create_instr("pop", serde_json::json!({}), meta));
                    }
                } else if GPU_INTRINSICS.contains(&name.as_str())
                    && !self.declared_vars.contains("gpu")
                    && !self.local_functions.contains(name)
                {
                    self.compile_gpu_intrinsic(name, args, meta, instrs)?;
                } else if !resolved_capability && self.local_functions.contains(name) {
                    // Last-to-first, like every other `call`: the callee's
                    // `store <param1>` pops the first argument (CRUSH-138).
                    for arg in args.iter().rev() {
                        self.compile_arg(arg, instrs)?;
                    }
                    instrs.push(self.create_instr(
                        "call",
                        serde_json::json!({"function": name, "argc": args.len()}),
                        meta,
                    ));
                } else {
                    // A walker-marked member call (CRUSH-285 review #4,
                    // re-review) must never reach a capability grant
                    // below — not even when the receiver isn't in
                    // `declared_vars` here. It resolves only as an exact
                    // member call on a declared receiver; anything else
                    // is a missing method (or a field holding a
                    // function, CRUSH-zorro-44), refused outright.
                    let marked_member_call = meta
                        .get("member_call")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if marked_member_call {
                        let resolves = name.find('.').is_some_and(|pos| {
                            self.declared_vars.contains(&name[..pos])
                                && (self.receiver_methods.contains(&name[pos + 1..])
                                    || (&name[pos + 1..] == "clone"
                                        && self.cosm.as_ref().is_some_and(|m| !m.kinds.is_empty())))
                        });
                        if !resolves {
                            let (obj_name, method) =
                                name.split_once('.').unwrap_or((name.as_str(), ""));
                            bail!(
                                "`{obj_name}.{method}(...)`: no method `{method}` on the receiver's class"
                            );
                        }
                    }
                    // Check for method-call syntax: obj.method(args)
                    // Parser emits CapabilityCall { name: "obj.method", args } for this.
                    // Only split when the receiver (obj) is a declared variable —
                    // dotted names like "net.fetch" are namespaced capabilities.
                    let is_method_call = !resolved_capability
                        && name
                            .find('.')
                            .map(|pos| self.declared_vars.contains(&name[..pos]))
                            .unwrap_or(false);
                    if is_method_call {
                        let dot_pos = name.find('.').unwrap();
                        let obj_name = &name[..dot_pos];
                        let method = &name[dot_pos + 1..];
                        // §9.1 rule 5 / #559: only a provably-primitive
                        // receiver (int/float/bool/str/null/array literal or
                        // array-returning op on such a binding) uses the
                        // `RECEIVER_CAPABILITIES` `cap_call` fast path (args
                        // in order, receiver first). Any other receiver —
                        // maps, structs, parameters, call results, or bindings
                        // that can hold a non-primitive value — lowers
                        // unconditionally to `call_member` so resolution
                        // depends solely on the receiver's runtime value
                        // (§9.4), never on whether an unrelated struct in the
                        // program happens to declare a method of that name.
                        if !marked_member_call
                            && self.provably_primitive.contains(obj_name)
                            && RECEIVER_CAPABILITIES.contains(&method)
                        {
                            self.all_permissions.insert(method.to_string());
                            instrs.push(self.create_instr(
                                "load",
                                serde_json::json!({"name": obj_name}),
                                meta,
                            ));
                            // Push args in order: the receiver is already on the stack, then each
                            // argument, then cap_call pops them top-first and reverses, so the
                            // capability sees (receiver, arg1, arg2, …). (CRUSH-235: the old
                            // last-to-first push reached the capability as (receiver, argN, … arg1).)
                            for arg in args {
                                self.compile_expr(arg, instrs)?;
                            }
                            instrs.push(self.create_instr(
                                "cap_call",
                                serde_json::json!({"name": method, "argc": args.len() + 1}),
                                meta,
                            ));
                            return Ok(());
                        }
                        for arg in args.iter().rev() {
                            self.compile_arg(arg, instrs)?;
                        }
                        instrs.push(self.create_instr(
                            "load",
                            serde_json::json!({"name": obj_name}),
                            meta,
                        ));
                        instrs.push(self.create_instr(
                            "call_member",
                            serde_json::json!({"name": method, "argc": args.len()}),
                            meta,
                        ));
                    } else {
                        self.all_permissions.insert(name.clone());
                        for arg in args {
                            self.compile_expr(arg, instrs)?;
                        }
                        instrs.push(self.create_instr(
                            "cap_call",
                            serde_json::json!({"name": name, "argc": args.len()}),
                            meta,
                        ));
                    }
                }
            }
            Expression::Pipeline { segments, meta } => {
                if segments.is_empty() {
                    instrs.push(self.create_instr("push_null", serde_json::json!({}), meta));
                } else {
                    // Compile first segment normally
                    self.compile_expr(&segments[0], instrs)?;

                    // Subsequent segments take previous result as first arg
                    for segment in &segments[1..] {
                        match segment {
                            Expression::Call {
                                function,
                                args,
                                meta,
                            } => {
                                for arg in args {
                                    self.compile_expr(arg, instrs)?;
                                }
                                instrs.push(self.create_instr("call", serde_json::json!({"function": function, "argc": args.len() + 1}), meta));
                            }
                            Expression::CapabilityCall { name, args, meta } => {
                                if self.local_functions.contains(name) {
                                    for arg in args {
                                        self.compile_expr(arg, instrs)?;
                                    }
                                    instrs.push(self.create_instr(
                                        "call",
                                        serde_json::json!({"function": name, "argc": args.len() + 1}),
                                        meta,
                                    ));
                                } else {
                                    self.all_permissions.insert(name.clone());
                                    for arg in args {
                                        self.compile_expr(arg, instrs)?;
                                    }
                                    instrs.push(self.create_instr(
                                        "cap_call",
                                        serde_json::json!({"name": name, "argc": args.len() + 1}),
                                        meta,
                                    ));
                                }
                            }
                            Expression::Var { name, meta } => {
                                instrs.push(self.create_instr(
                                    "call",
                                    serde_json::json!({"function": name, "argc": 1}),
                                    meta,
                                ));
                            }
                            _ => {
                                // For other expressions, we might just evaluate them and pop the previous result?
                                // Or maybe it's use-less. Let's just evaluate it and it will likely error at runtime if it expects args.
                                // Actually, let's treat it as a call if possible, or just evaluate.
                                self.compile_expr(segment, instrs)?;
                            }
                        }
                    }
                }
            }
            Expression::Spawn {
                function,
                args,
                meta,
            } => {
                // Compile args first — they'll be pushed onto the stack
                // before the function name. The scheduler will pop argc
                // args + fn_name, then create a new thread with args
                // pre-loaded on the stack.
                // Args last-first, as for `call`: the task's first `store` pops
                // the first argument. (They were pushed first-first, so a
                // spawned `w(10, 3)` ran as `w(3, 10)`.)
                for arg in args.iter().rev() {
                    self.compile_expr(arg, instrs)?;
                }
                // The task's function is a function value (CRUSH-251 step 5),
                // so SPAWN checks its arity and passes its captured values as
                // leading parameters: a variable holds one (a `let`-bound
                // lambda's variable too); a named function becomes one.
                if self.declared_vars.contains(function.as_str()) {
                    self.check_lambda_capture(function)?;
                    instrs.push(self.create_typed_instr(OpCode::Load(function.clone()), meta)?);
                } else if meta.contains_key(crate::import_system::BUILTIN_PROBE_META) {
                    // A module's builtin probe: there is no function to run,
                    // and SPAWN resolving the name would find another file's
                    // (CRUSH-802).
                    bail!("`{function}` is a built-in, not a function; it can't be spawned");
                } else if let Some(&arity) = self.function_arity.get(function.as_str()) {
                    instrs.push(self.create_instr(
                        "make_closure",
                        serde_json::json!({"function": function, "arity": arity, "ncap": 0}),
                        meta,
                    ));
                } else {
                    // Unknown here (an async wrapper, a name only the VM has):
                    // SPAWN resolves it at run time.
                    instrs.push(self.create_instr(
                        "push_str",
                        serde_json::json!({"value": function}),
                        meta,
                    ));
                }
                instrs.push(self.create_instr(
                    "spawn",
                    serde_json::json!({"argc": args.len()}),
                    meta,
                ));
                // Issue #176: no lexical registration here — the runtime
                // registers the spawned child in the innermost scope frame
                // (`SPAWN` in the scheduler/PortableVm), so spawns in helper
                // functions or lambdas called from inside a scope join it.
                // The handle stays on top of the stack for the caller.
            }
            Expression::ArrayLiteral { elements, meta } => {
                // Same bug shape (and same fix) as `Expression::ObjectLiteral`
                // just above: ARR_PUSH's contract (crush-vm/src/scheduler.rs)
                // is pop value, pop array, push element, *push the array back*
                // — the re-push already carries the array forward, so the
                // `dup` here was leaving one extra stray array reference on
                // the stack per element (found via the same nested-ArrayLiteral
                // exception `args` field that surfaced the ObjectLiteral bug).
                instrs.push(self.create_instr(
                    "new_array",
                    serde_json::json!({"size": elements.len()}),
                    meta,
                ));
                for element in elements {
                    self.compile_expr(element, instrs)?;
                    instrs.push(self.create_instr("array_push", serde_json::json!({}), meta));
                }
            }
            Expression::TupleLiteral { elements, meta } => {
                instrs.push(self.create_instr(
                    "new_tuple",
                    serde_json::json!({"size": elements.len()}),
                    meta,
                ));
                for element in elements {
                    instrs.push(self.create_typed_instr(OpCode::Dup, meta)?);
                    self.compile_expr(element, instrs)?;
                    instrs.push(self.create_instr("tuple_push", serde_json::json!({}), meta));
                }
            }
            Expression::ListLiteral { elements, meta } => {
                instrs.push(self.create_instr(
                    "new_list",
                    serde_json::json!({"size": elements.len()}),
                    meta,
                ));
                for element in elements {
                    instrs.push(self.create_typed_instr(OpCode::Dup, meta)?);
                    self.compile_expr(element, instrs)?;
                    instrs.push(self.create_instr("list_push", serde_json::json!({}), meta));
                }
            }
            Expression::VectorLiteral { elements, meta } => {
                instrs.push(self.create_instr(
                    "new_vector",
                    serde_json::json!({"size": elements.len()}),
                    meta,
                ));
                for element in elements {
                    instrs.push(self.create_typed_instr(OpCode::Dup, meta)?);
                    self.compile_expr(element, instrs)?;
                    instrs.push(self.create_instr("vector_push", serde_json::json!({}), meta));
                }
            }
            Expression::SetLiteral { elements, meta } => {
                instrs.push(self.create_instr(
                    "new_set",
                    serde_json::json!({"size": elements.len()}),
                    meta,
                ));
                for element in elements {
                    instrs.push(self.create_typed_instr(OpCode::Dup, meta)?);
                    self.compile_expr(element, instrs)?;
                    instrs.push(self.create_instr("set_push", serde_json::json!({}), meta));
                }
            }
            Expression::Yield { meta } => {
                instrs.push(self.create_instr("yield", serde_json::json!({}), meta));
            }
            Expression::NewStruct { name, meta } => {
                instrs.push(self.create_instr(
                    "new_struct",
                    serde_json::json!({"name": name}),
                    meta,
                ));
            }
            Expression::GetField {
                target,
                field,
                meta,
            } => {
                self.compile_expr(target, instrs)?;
                instrs.push(self.create_instr(
                    "get_field",
                    serde_json::json!({"name": field}),
                    meta,
                ));
            }
            Expression::Range { start, end, meta } => {
                // Compile range as array creation: [start..end]
                self.compile_expr(start, instrs)?;
                self.compile_expr(end, instrs)?;
                instrs.push(self.create_instr("make_range", serde_json::json!({}), meta));
            }
            Expression::Await { expression, meta } => {
                // For MVP: just compile the expression
                // In future: this will poll futures
                self.compile_expr(expression, instrs)?;
                instrs.push(self.create_instr("await", serde_json::json!({}), meta));
            }
            Expression::Scope { body, meta } => {
                // Issue #176: structured concurrency scope, lowered to the
                // runtime scope ops. Membership is dynamic: a `spawn`
                // executed while the frame is innermost registers the child
                // in it, so tasks spawned by a helper function or lambda
                // called from inside the scope are joined by that scope.
                // Scope exit blocks until every child finishes; `scope_end`
                // evaluates to the children's results in spawn order and
                // throws the first undelivered child failure after joining
                // all children. No cancellation in v1.
                // 1. `scope_begin` pushes a runtime frame.
                // 2. Guard the body with enter_try so any fault still joins
                //    all already-spawned children (via `scope_drain`)
                //    before propagating the error.
                // 3. On normal exit, `scope_end` joins and leaves the
                //    results array on top of the stack.
                let scope_id = self.temp_counter;
                self.temp_counter += 1;
                let err_var = format!("__scope_err_{scope_id}");

                instrs.push(self.create_instr("scope_begin", serde_json::json!({}), meta));

                let enter_try_idx = instrs.len();
                instrs.push(self.create_instr("enter_try", serde_json::json!({"target": 0}), meta));

                self.try_stack.push(TryKind::Scope);
                let body_res: Result<()> =
                    body.iter().try_for_each(|s| self.compile_stmt(s, instrs));
                self.try_stack.pop();
                body_res?;

                instrs.push(self.create_instr("exit_try", serde_json::json!({}), meta));
                instrs.push(self.create_instr("scope_end", serde_json::json!({}), meta));

                let jmp_end_idx = instrs.len();
                instrs.push(self.create_instr("jmp", serde_json::json!({"target": 0}), meta));

                let handler_start = instrs.len();
                instrs[enter_try_idx].args = serde_json::json!({"target": handler_start});
                instrs.push(self.create_instr(
                    "store",
                    serde_json::json!({"name": &err_var}),
                    meta,
                ));
                instrs.push(self.create_instr("scope_drain", serde_json::json!({}), meta));
                instrs.push(self.create_instr("load", serde_json::json!({"name": &err_var}), meta));
                instrs.push(self.create_instr("throw", serde_json::json!({}), meta));

                let end_label = instrs.len();
                instrs[jmp_end_idx].args = serde_json::json!({"target": end_label});
            }
            Expression::Index {
                target,
                index,
                meta,
            } => {
                self.compile_expr(target, instrs)?;
                self.compile_expr(index, instrs)?;
                instrs.push(self.create_instr("index", serde_json::json!({}), meta));
            }
            Expression::ObjectLiteral { properties, meta } => {
                // Create a new object/map, then set each property in turn.
                //
                // SET_FIELD's contract (crush-vm/src/scheduler.rs) is: pop
                // value, pop map, insert, *push the map back*. That re-push
                // already carries the map forward to the next property —
                // an extra `dup` before each property's value used to be
                // pushed here too, which left one extra stray copy of the
                // map on the stack per property (found while wiring
                // CRUSHAST-PYLOWER-1's `raise`-value object literals: a
                // 3-property object leaked 3 uncollected Map references,
                // invisible for single-property objects/no downstream
                // type-checked pop, but corrupting later type-checked pops
                // — e.g. THROW's `error_var` binding — once anything with
                // >1 property or a nested Array/Object value was built).
                // No `dup` needed: stack stays exactly `[map]` throughout.
                // COSM K1.4: a struct literal (`P { … }`, tagged by the parser)
                // carries its Kind; the VMs build a Record (NEW_RECORD), FastVM,
                // the JIT and AOT a map, as before. A literal builds the
                // instance directly, whatever the Kind's `construct` (a
                // factory constructor is written with one).
                let kind = meta
                    .get("struct")
                    .and_then(|v| v.as_str())
                    .filter(|k| self.kind(k).is_some());
                let args = match kind {
                    Some(k) => serde_json::json!({"kind": k}),
                    None => serde_json::json!({}),
                };
                instrs.push(self.create_instr("new_obj", args, meta));
                for (key, value) in properties {
                    self.compile_expr(value, instrs)?;
                    self.emit_value_copy(instrs, meta);
                    instrs.push(self.create_instr(
                        "set_field",
                        serde_json::json!({"name": key}),
                        meta,
                    ));
                }
            }
            Expression::DomQuery {
                query_type,
                selector,
                meta,
            } => {
                self.compile_expr(selector, instrs)?;
                let query_str = match query_type {
                    DomQueryType::QuerySelector => "querySelector",
                    DomQueryType::QuerySelectorAll => "querySelectorAll",
                    DomQueryType::GetElementById => "getElementById",
                    DomQueryType::GetElementsByClassName => "getElementsByClassName",
                    DomQueryType::GetElementsByTagName => "getElementsByTagName",
                };
                instrs.push(self.create_instr(
                    "dom_query",
                    serde_json::json!({"query_type": query_str}),
                    meta,
                ));
            }
            Expression::Lambda { params, body, meta } => {
                // Always a unique lifted name; the binding name is only a readable
                // suffix and a scoped alias (see `lambda_aliases`).
                let lambda_name = match name_hint {
                    Some(hint) => format!("__lambda_{}_{hint}", self.lambda_counter),
                    None => format!("__lambda_{}", self.lambda_counter),
                };
                self.lambda_counter += 1;
                // CRUSH-251 step 3: the enclosing variables this lambda uses
                // (transitively, through nested lambdas) become hidden leading
                // parameters; `make_closure` carries their values — the cell
                // for a boxed variable, so writes are shared.
                let pnames: Vec<String> = params.iter().map(|(n, _)| n.clone()).collect();
                let body_json = serde_json::to_value(body).unwrap_or_default();
                let enclosing: HashSet<String> = self.scopes.iter().flatten().cloned().collect();
                let nonlocals = python_nonlocals(serde_json::to_value(meta).ok().as_ref());
                let captures: Vec<String> =
                    lambda_captures(&pnames, &body_json, nonlocals.as_ref(), &enclosing)
                        .into_iter()
                        .collect();
                let mut level = Level::default();
                scan_level(&body_json, &mut level);
                let locals: HashSet<String> =
                    lambda_locals(&[], &level, &enclosing, nonlocals.as_ref());
                // Only a capture-free lambda bound to a name bound exactly once
                // keeps the direct-call alias (a direct `call` can't pass
                // captures); otherwise calls go through the value.
                if let Some(hint) = name_hint
                    .filter(|h| !self.rebound.contains(*h))
                    .filter(|_| captures.is_empty())
                {
                    if self.lambda_aliases.is_empty() {
                        self.lambda_aliases.push(HashMap::new());
                    }
                    self.lambda_aliases
                        .last_mut()
                        .expect("scope")
                        .insert(hint.to_string(), Some(lambda_name.clone()));
                }

                // Entry: captures, then parameters, popped in that order. These
                // stores are raw: a boxed capture arrives as its cell.
                let mut func_instrs = Vec::new();
                for name in captures.iter().chain(pnames.iter()) {
                    func_instrs.push(self.create_instr(
                        "store",
                        serde_json::json!({"name": name, "raw": true}),
                        meta,
                    ));
                }
                self.emit_cell_init(&pnames, &locals, &mut func_instrs, meta);
                let body_start = func_instrs.len();
                // The lifted function has its own scope: its parameters and
                // captures, plus what its body declares.
                let outer = std::mem::replace(
                    &mut self.declared_vars,
                    pnames.iter().chain(captures.iter()).cloned().collect(),
                );
                let outer_prim = std::mem::replace(
                    &mut self.provably_primitive,
                    provably_primitive_vars(params, body, &self.boxed, &captures),
                );
                self.declare_python_locals(meta, body);
                self.lambda_outer_vars.push(outer.clone());
                self.lambda_aliases
                    .push(params.iter().map(|(n, _)| (n.clone(), None)).collect());
                self.scopes.push(
                    pnames
                        .iter()
                        .chain(captures.iter())
                        .chain(locals.iter())
                        .cloned()
                        .collect(),
                );
                let outer_try_stack = std::mem::take(&mut self.try_stack);
                let body_result: Result<()> = body
                    .iter()
                    .try_for_each(|inner_stmt| self.compile_stmt(inner_stmt, &mut func_instrs));
                self.try_stack = outer_try_stack;
                self.scopes.pop();
                self.lambda_aliases.pop();
                self.lambda_outer_vars.pop();
                self.declared_vars = outer;
                self.provably_primitive = outer_prim;
                body_result?;
                self.ensure_return(&mut func_instrs, Some(meta));
                self.rewrite_cells(&mut func_instrs, body_start);

                let hints = extract_type_hints(params, body);
                self.created_fns.push(lambda_name.clone());
                self.lambdas.insert(
                    lambda_name.clone(),
                    CasmFunction {
                        params: captures.iter().chain(pnames.iter()).cloned().collect(),
                        locals: vec![],
                        type_hints: if hints.is_empty() { None } else { Some(hints) },
                        body: func_instrs,
                    },
                );

                // The captured values, in order (raw: a boxed variable's cell).
                for name in &captures {
                    instrs.push(self.create_instr(
                        "load",
                        serde_json::json!({"name": name, "raw": true}),
                        meta,
                    ));
                }
                instrs.push(self.create_instr(
                    "make_closure",
                    serde_json::json!({"function": lambda_name, "arity": params.len(), "ncap": captures.len()}),
                    meta,
                ));
            }
            Expression::Match {
                expression,
                arms,
                meta,
            } => {
                self.compile_expr(expression, instrs)?;
                let temp_var = format!("__match_val_{}", self.temp_counter);
                self.temp_counter += 1;
                instrs.push(self.create_instr(
                    "store",
                    serde_json::json!({"name": temp_var}),
                    meta,
                ));

                let mut end_jumps: Vec<usize> = Vec::new();
                let mut prev_fail_jumps: Vec<usize> = Vec::new();

                for (arm_idx, arm) in arms.iter().enumerate() {
                    if arm_idx > 0 {
                        let arm_start = instrs.len();
                        for jmp_idx in prev_fail_jumps {
                            instrs[jmp_idx].args = serde_json::json!({"target": arm_start});
                        }
                    }

                    let mut current_fail_jumps = Vec::new();
                    let bindings = self.declare_pattern_bindings(&arm.pattern);
                    if !is_python(meta) {
                        for name in &bindings {
                            self.emit_fresh_cell(name, instrs, meta);
                        }
                    }
                    self.compile_pattern(&arm.pattern, &temp_var, instrs, &mut current_fail_jumps)?;

                    if arm.body.is_empty() {
                        instrs.push(self.create_instr("push_null", serde_json::json!({}), meta));
                    } else {
                        for stmt in &arm.body[..arm.body.len() - 1] {
                            self.compile_stmt(stmt, instrs)?;
                        }
                        let last_stmt = &arm.body[arm.body.len() - 1];
                        if let Statement::ExprStmt {
                            expr: last_expr, ..
                        } = last_stmt
                        {
                            self.compile_expr(last_expr, instrs)?;
                        } else {
                            self.compile_stmt(last_stmt, instrs)?;
                            instrs.push(self.create_instr(
                                "push_null",
                                serde_json::json!({}),
                                meta,
                            ));
                        }
                    }

                    for name in &bindings {
                        self.declared_vars.remove(name);
                    }

                    end_jumps.push(instrs.len());
                    instrs.push(self.create_instr("jmp", serde_json::json!({"target": 0}), meta));

                    prev_fail_jumps = current_fail_jumps;
                }

                let match_end = instrs.len();
                for jmp_idx in prev_fail_jumps {
                    instrs[jmp_idx].args = serde_json::json!({"target": match_end});
                }

                instrs.push(self.create_instr("push_null", serde_json::json!({}), meta));

                let match_end_final = instrs.len();
                for jmp_idx in end_jumps {
                    instrs[jmp_idx].args = serde_json::json!({"target": match_end_final});
                }
            }
            Expression::AI(ai_expr) => {
                // Compile AI-specific expressions
                let ai_meta: HashMap<String, serde_json::Value> = HashMap::new();
                self.compile_ai_expression(ai_expr, instrs, &ai_meta)?;
            }
        }
        Ok(())
    }

    fn compile_ai_expression(
        &mut self,
        expr: &crush_cast::ai::AIExpression,
        instrs: &mut Vec<Instruction>,
        meta: &HashMap<String, serde_json::Value>,
    ) -> Result<()> {
        use crush_cast::ai::*;

        match expr {
            AIExpression::Query {
                query,
                result_type,
                context,
            } => {
                instrs.push(self.create_instr(
                    "ai_query",
                    serde_json::json!({
                        "query": query,
                        "result_type": result_type,
                        "context": context
                    }),
                    meta,
                ));
            }
            AIExpression::ToolChain {
                tools,
                strategy,
                error_handling,
            } => {
                // Compile tool chain - serialize tools and strategy
                // CRUSH-156: one tool shape for the chain and its fallbacks
                // (`tool_name`, `parameters`, `result_binding`, `condition`,
                // `required_capability`), read back by the toolchain engine.
                let tool_json = |t: &ToolCall| {
                    serde_json::json!({
                        "tool_name": t.tool_name,
                        "parameters": t.parameters,
                        "result_binding": t.result_binding,
                        "condition": t.condition,
                        "required_capability": t.required_capability
                    })
                };
                let tools_json: Vec<serde_json::Value> = tools.iter().map(tool_json).collect();

                let strategy_json = match strategy {
                    ExecutionStrategy::Sequential => serde_json::json!({"type": "sequential"}),
                    ExecutionStrategy::Parallel => serde_json::json!({"type": "parallel"}),
                    ExecutionStrategy::Conditional { conditions } => {
                        serde_json::json!({
                            "type": "conditional",
                            "conditions": conditions
                        })
                    }
                    ExecutionStrategy::Retry {
                        max_attempts,
                        backoff_strategy,
                    } => {
                        serde_json::json!({
                            "type": "retry",
                            "max_attempts": max_attempts,
                            "backoff": format!("{:?}", backoff_strategy)
                        })
                    }
                };

                let error_handling_json = match error_handling {
                    ErrorHandling::FailFast => serde_json::json!({"type": "fail_fast"}),
                    ErrorHandling::ContinueOnError => {
                        serde_json::json!({"type": "continue_on_error"})
                    }
                    ErrorHandling::Retry {
                        max_retries,
                        retry_condition,
                    } => {
                        serde_json::json!({
                            "type": "retry",
                            "max_retries": max_retries,
                            "retry_condition": retry_condition
                        })
                    }
                    ErrorHandling::Fallback { fallback_tools } => {
                        serde_json::json!({
                            "type": "fallback",
                            "fallback_count": fallback_tools.len(),
                            "fallback_tools": fallback_tools.iter().map(tool_json).collect::<Vec<_>>()
                        })
                    }
                };

                instrs.push(self.create_instr(
                    "ai_tool_chain",
                    serde_json::json!({
                        "tools": tools_json,
                        "strategy": strategy_json,
                        "error_handling": error_handling_json
                    }),
                    meta,
                ));
            }
            AIExpression::AgentDelegation {
                task,
                agents,
                delegation_strategy,
                expected_format,
            } => {
                let strategy_json = match delegation_strategy {
                    DelegationStrategy::FirstAvailable => {
                        serde_json::json!({"type": "first_available"})
                    }
                    DelegationStrategy::CapabilityMatch => {
                        serde_json::json!({"type": "capability_match"})
                    }
                    DelegationStrategy::ParallelSplit => {
                        serde_json::json!({"type": "parallel_split"})
                    }
                    DelegationStrategy::Hierarchical => serde_json::json!({"type": "hierarchical"}),
                    DelegationStrategy::Consensus { threshold } => {
                        serde_json::json!({"type": "consensus", "threshold": threshold})
                    }
                    DelegationStrategy::Broadcast => {
                        serde_json::json!({"type": "broadcast"})
                    }
                    DelegationStrategy::Best => {
                        serde_json::json!({"type": "best"})
                    }
                    DelegationStrategy::RoundRobin => {
                        serde_json::json!({"type": "round_robin"})
                    }
                };

                instrs.push(self.create_instr(
                    "ai_agent_delegation",
                    serde_json::json!({
                        "task": task,
                        "agents": agents,
                        "strategy": strategy_json,
                        "expected_format": expected_format
                    }),
                    meta,
                ));
            }
            AIExpression::LearningLoop {
                learning_target,
                strategy,
                adaptations,
            } => {
                let target_json = match learning_target {
                    LearningTarget::UserBehavior => serde_json::json!({"type": "user_behavior"}),
                    LearningTarget::ExecutionPatterns => {
                        serde_json::json!({"type": "execution_patterns"})
                    }
                    LearningTarget::ErrorPatterns => serde_json::json!({"type": "error_patterns"}),
                    LearningTarget::PerformanceMetrics => {
                        serde_json::json!({"type": "performance_metrics"})
                    }
                    LearningTarget::ToolUsage => serde_json::json!({"type": "tool_usage"}),
                };

                let strategy_json = match strategy {
                    LearningStrategy::PatternRecognition => {
                        serde_json::json!({"type": "pattern_recognition"})
                    }
                    LearningStrategy::StatisticalAnalysis => {
                        serde_json::json!({"type": "statistical_analysis"})
                    }
                    LearningStrategy::MachineLearning => {
                        serde_json::json!({"type": "machine_learning"})
                    }
                    LearningStrategy::RuleBased => serde_json::json!({"type": "rule_based"}),
                };

                let adaptations_json: Vec<&str> = adaptations
                    .iter()
                    .map(|a| match a {
                        AdaptationAction::OptimizeToolChain => "optimize_tool_chain",
                        AdaptationAction::ImproveErrorHandling => "improve_error_handling",
                        AdaptationAction::UpdateAgentSelection => "update_agent_selection",
                        AdaptationAction::ModifyExecutionStrategy => "modify_execution_strategy",
                        AdaptationAction::LearnNewPatterns => "learn_new_patterns",
                    })
                    .collect();

                instrs.push(self.create_instr(
                    "ai_learning_loop",
                    serde_json::json!({
                        "learning_target": target_json,
                        "strategy": strategy_json,
                        "adaptations": adaptations_json
                    }),
                    meta,
                ));
            }
            AIExpression::ContextAware {
                expression,
                requires_context,
                provides_context,
            } => {
                // First compile the wrapped expression
                self.compile_expr(expression, instrs)?;

                instrs.push(self.create_instr(
                    "ai_context_aware",
                    serde_json::json!({
                        "requires_context": requires_context,
                        "provides_context": provides_context,
                        "stack_args": 1
                    }),
                    meta,
                ));
            }
            AIExpression::SemanticMatch {
                target,
                concept,
                confidence_threshold,
            } => {
                self.compile_expr(target, instrs)?;
                instrs.push(self.create_instr(
                    "ai_semantic_match",
                    serde_json::json!({
                        "concept": concept,
                        "confidence_threshold": confidence_threshold,
                        "stack_args": 1
                    }),
                    meta,
                ));
            }
            AIExpression::Synthesize {
                output_type,
                constraints,
                context_refs,
                examples,
            } => {
                // Compile context refs
                for expr in context_refs {
                    self.compile_expr(expr, instrs)?;
                }
                if let Some(exs) = examples {
                    for expr in exs {
                        self.compile_expr(expr, instrs)?;
                    }
                }

                instrs.push(self.create_instr(
                    "ai_synthesize",
                    serde_json::json!({
                        "output_type": format!("{:?}", output_type),
                        "constraints": constraints,
                        "context_refs": context_refs.len(),
                        "stack_args": context_refs.len() + examples.as_ref().map_or(0, |e| e.len())
                    }),
                    meta,
                ));
            }
        }
        Ok(())
    }

    /// Lower a device-side `gpu.*` intrinsic (CRUSH-zorro-3) to the `ptx_*` CASM ops that
    /// crush-ptx compiles. A function using any of these is a GPU kernel: crush-ptx turns
    /// it into PTX, and the CVM1 lowering skips it (it cannot run on the host VM).
    ///
    /// Every integer result is widened to s64, the type crush-ptx gives kernel
    /// parameters and integer literals, so `gpu.global_id() < n` type-checks without a
    /// manual `cvt`. Buffers are f32 device pointers; `gpu.load_f32` / `gpu.store_f32`
    /// take an element index and scale it by 4 themselves.
    fn compile_gpu_intrinsic(
        &mut self,
        name: &str,
        args: &[Expression],
        meta: &HashMap<String, serde_json::Value>,
        instrs: &mut Vec<Instruction>,
    ) -> Result<()> {
        let expect = |n: usize| -> Result<()> {
            if args.len() != n {
                bail!(
                    "{name}() expects exactly {n} argument(s), got {}",
                    args.len()
                );
            }
            Ok(())
        };
        let op = |s: &Self, op: &str, args: serde_json::Value| s.create_instr(op, args, meta);
        let s64 = || serde_json::json!({"type": "s64"});
        // `buf + i*4`: the f32 element address, left on the stack.
        let f32_addr = |s: &mut Self, instrs: &mut Vec<Instruction>| -> Result<()> {
            s.compile_expr(&args[0], instrs)?;
            s.compile_expr(&args[1], instrs)?;
            instrs.push(op(s, "push_int", serde_json::json!({"value": 2})));
            instrs.push(op(s, "shl", serde_json::json!({})));
            instrs.push(op(s, "add", serde_json::json!({})));
            Ok(())
        };
        match name {
            "gpu.thread_idx" | "gpu.block_idx" | "gpu.block_dim" => {
                expect(0)?;
                let ptx = match name {
                    "gpu.thread_idx" => "ptx_thread_idx_x",
                    "gpu.block_idx" => "ptx_block_idx_x",
                    _ => "ptx_block_dim_x",
                };
                instrs.push(op(self, ptx, serde_json::json!({})));
                instrs.push(op(self, "cvt", s64()));
            }
            "gpu.global_id" => {
                // block_idx * block_dim + thread_idx (x dimension).
                expect(0)?;
                for ptx in ["ptx_block_idx_x", "ptx_block_dim_x"] {
                    instrs.push(op(self, ptx, serde_json::json!({})));
                    instrs.push(op(self, "cvt", s64()));
                }
                instrs.push(op(self, "mul", serde_json::json!({})));
                instrs.push(op(self, "ptx_thread_idx_x", serde_json::json!({})));
                instrs.push(op(self, "cvt", s64()));
                instrs.push(op(self, "add", serde_json::json!({})));
            }
            "gpu.load_f32" => {
                expect(2)?;
                f32_addr(self, instrs)?;
                instrs.push(op(
                    self,
                    "ptx_ld_global",
                    serde_json::json!({"type": "f32"}),
                ));
            }
            "gpu.store_f32" => {
                expect(3)?;
                f32_addr(self, instrs)?;
                self.compile_expr(&args[2], instrs)?;
                instrs.push(op(self, "cvt", serde_json::json!({"type": "f32"})));
                instrs.push(op(self, "ptx_st_global", serde_json::json!({})));
                // A store is a statement; give the expression its usual null value so
                // the `ExprStmt` pop stays balanced.
                instrs.push(op(self, "push_null", serde_json::json!({})));
            }
            "gpu.f32" => {
                expect(1)?;
                self.compile_expr(&args[0], instrs)?;
                instrs.push(op(self, "cvt", serde_json::json!({"type": "f32"})));
            }
            _ => bail!("unknown GPU intrinsic {name}"),
        }
        Ok(())
    }

    /// CRUSH-347: lower `has_key(m, k)` / `map_get(m, k, default)` to
    /// `cap_call`. `#[inline(never)]` keeps this frame OUT of the recursive
    /// call-lowering chain: growing that chain's debug frame overflowed the
    /// `deep-nesting-compile` test's 16 MiB thread on CI. Keep new builtin
    /// arms out of the chain body the same way when they would grow it.
    #[inline(never)]
    fn compile_map_probe(
        &mut self,
        name: &str,
        args: &[Expression],
        instrs: &mut Vec<Instruction>,
        meta: &HashMap<String, serde_json::Value>,
    ) -> Result<()> {
        let argc = match name {
            "has_key" => 2,
            _ => 3,
        };
        if args.len() != argc {
            bail!("{name}() expects exactly {argc} arguments");
        }
        for arg in args {
            self.compile_expr(arg, instrs)?;
        }
        instrs.push(self.create_instr(
            "cap_call",
            serde_json::json!({"name": name, "argc": argc}),
            meta,
        ));
        Ok(())
    }

    fn create_instr(
        &self,
        op: &str,
        args: serde_json::Value,
        meta: &HashMap<String, serde_json::Value>,
    ) -> Instruction {
        let meta_json = serde_json::to_value(meta).unwrap();
        let lang = meta
            .get("lang")
            .and_then(|l| l.as_str())
            .map(|s| s.to_string());
        Instruction {
            op: op.to_string(),
            args,
            lang,
            meta: Some(meta_json),
        }
    }

    fn create_typed_instr(
        &self,
        opcode: OpCode,
        meta: &HashMap<String, serde_json::Value>,
    ) -> Result<Instruction> {
        let meta_json = serde_json::to_value(meta)?;
        let lang = meta
            .get("lang")
            .and_then(|l| l.as_str())
            .map(|s| s.to_string());
        Ok(Instruction::from_opcode(opcode, lang, Some(meta_json))?)
    }
}

fn extract_type_hints(
    params: &[(String, CastType)],
    body: &[Statement],
) -> HashMap<String, String> {
    let mut hints = HashMap::new();
    for (name, ty) in params {
        if !matches!(ty, CastType::Any) {
            hints.insert(name.clone(), ty.to_string());
        }
    }
    fn scan_stmts(stmts: &[Statement], hints: &mut HashMap<String, String>) {
        for stmt in stmts {
            match stmt {
                Statement::VarDecl {
                    name, type_hint, ..
                } => {
                    if !matches!(type_hint, CastType::Any) {
                        hints.insert(name.clone(), type_hint.to_string());
                    }
                }
                Statement::If {
                    then_body,
                    else_body,
                    ..
                } => {
                    scan_stmts(then_body, hints);
                    if let Some(eb) = else_body {
                        scan_stmts(eb, hints);
                    }
                }
                Statement::While { body, .. } => scan_stmts(body, hints),
                Statement::For { body, .. } => scan_stmts(body, hints),
                Statement::TryCatch { body, handler, .. } => {
                    scan_stmts(body, hints);
                    scan_stmts(handler, hints);
                }
                // FunctionDef acts as a new scope boundary; we don't bleed local types from it
                _ => {}
            }
        }
    }
    scan_stmts(body, &mut hints);
    hints
}

/// CRUSH-251: names bound more than once anywhere in a top-level function —
/// its parameters, `let`s, assignments, loop variables, nested `def` names and
/// parameters, lambda parameters, walker `__crush_assign__` targets. A
/// `let`-bound lambda keeps its direct-call alias only when its name is bound
/// exactly once; otherwise which lambda the name holds depends on control flow
/// (a reassignment in a loop or a branch, a shadowing inner binding), so calls
/// go through the value with `call_value`. Walks the serialized CAST so a new
/// kind of node can't slip past unseen.
///
/// Takes the body already serialized to JSON, so a caller that walks the JSON
/// for other analyses serializes it once (perf audit).
fn rebound_names_json<'p>(
    params: impl IntoIterator<Item = &'p str>,
    body: &serde_json::Value,
) -> HashSet<String> {
    use serde_json::Value as J;
    fn bind(name: Option<&str>, counts: &mut HashMap<String, usize>) {
        if let Some(n) = name {
            *counts.entry(n.to_string()).or_default() += 1;
        }
    }
    fn walk(v: &J, counts: &mut HashMap<String, usize>) {
        match v {
            J::Array(items) => items.iter().for_each(|i| walk(i, counts)),
            J::Object(o) => {
                let field = |k: &str| o.get(k).and_then(J::as_str);
                match field("type") {
                    Some("VarDecl") => bind(field("name"), counts),
                    Some("Assign") => bind(field("target"), counts),
                    Some("LangBlock") => {
                        lang_block_outputs(o).iter().for_each(|n| bind(Some(n), counts));
                    }
                    Some("FunctionDef") | Some("Lambda") => {
                        if o.get("type").and_then(J::as_str) == Some("FunctionDef") {
                            bind(field("name"), counts);
                        }
                        for p in o.get("params").and_then(J::as_array).into_iter().flatten() {
                            bind(p.get(0).and_then(J::as_str), counts);
                        }
                    }
                    Some("Call") if field("function") == Some("__crush_assign__") => bind(
                        o.get("args")
                            .and_then(|a| a.get(0))
                            .and_then(|t| t.get("name"))
                            .and_then(J::as_str),
                        counts,
                    ),
                    _ => {}
                }
                bind(field("variable"), counts);
                bind(field("error_var"), counts);
                o.values().for_each(|c| walk(c, counts));
            }
            _ => {}
        }
    }
    let mut counts = HashMap::new();
    for p in params {
        bind(Some(p), &mut counts);
    }
    walk(body, &mut counts);
    counts
        .into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|(k, _)| k)
        .collect()
}

/// Local variables in one function/lambda scope that are provably bound only
/// to primitive values (int/float/bool/str/null/array literals, or
/// self-returning array operations on such variables). Never includes
/// parameters, captures, boxed closure cells, loop/catch/pattern/lang-block
/// bindings, maps, structs, or call results (#559, §9.1 rule 5).
fn provably_primitive_vars(
    params: &[(String, CastType)],
    body: &[Statement],
    boxed: &HashSet<String>,
    captures: &[String],
) -> HashSet<String> {
    fn disqualify_pattern(pat: &Pattern, disqualified: &mut HashSet<String>) {
        match pat {
            Pattern::Wildcard | Pattern::Literal { .. } => {}
            Pattern::Identifier { name } => {
                disqualified.insert(name.clone());
            }
            Pattern::Struct { fields, .. } => {
                for (_, sub) in fields {
                    disqualify_pattern(sub, disqualified);
                }
            }
        }
    }

    fn scan_expr<'a>(
        expr: &'a Expression,
        bindings: &mut HashMap<String, Vec<&'a Expression>>,
        disqualified: &mut HashSet<String>,
    ) {
        match expr {
            Expression::Lambda { .. } => {}
            Expression::Call { function, args, .. } => {
                if function == "__crush_assign__"
                    && let Some(Expression::Var { name, .. }) = args.first()
                {
                    disqualified.insert(name.clone());
                }
                for a in args {
                    scan_expr(a, bindings, disqualified);
                }
            }
            Expression::Match {
                expression, arms, ..
            } => {
                scan_expr(expression, bindings, disqualified);
                for arm in arms {
                    disqualify_pattern(&arm.pattern, disqualified);
                    scan_stmts(&arm.body, bindings, disqualified);
                }
            }
            Expression::BinaryOp { left, right, .. } => {
                scan_expr(left, bindings, disqualified);
                scan_expr(right, bindings, disqualified);
            }
            Expression::UnaryOp { operand, .. } => scan_expr(operand, bindings, disqualified),
            Expression::ArrayLiteral { elements, .. }
            | Expression::TupleLiteral { elements, .. }
            | Expression::ListLiteral { elements, .. }
            | Expression::VectorLiteral { elements, .. }
            | Expression::SetLiteral { elements, .. } => {
                for e in elements {
                    scan_expr(e, bindings, disqualified);
                }
            }
            Expression::ObjectLiteral { properties, .. } => {
                for (_, v) in properties {
                    scan_expr(v, bindings, disqualified);
                }
            }
            Expression::Index { target, index, .. } => {
                scan_expr(target, bindings, disqualified);
                scan_expr(index, bindings, disqualified);
            }
            Expression::GetField { target, .. } => scan_expr(target, bindings, disqualified),
            Expression::MethodCall { target, args, .. } => {
                scan_expr(target, bindings, disqualified);
                for a in args {
                    scan_expr(a, bindings, disqualified);
                }
            }
            Expression::CallValue { callee, args, .. } => {
                scan_expr(callee, bindings, disqualified);
                for a in args {
                    scan_expr(a, bindings, disqualified);
                }
            }
            Expression::CapabilityCall { args, .. }
            | Expression::VectorMath { args, .. }
            | Expression::Spawn { args, .. }
            | Expression::Construct { args, .. } => {
                for a in args {
                    scan_expr(a, bindings, disqualified);
                }
            }
            Expression::Range { start, end, .. } => {
                scan_expr(start, bindings, disqualified);
                scan_expr(end, bindings, disqualified);
            }
            Expression::Pipeline { segments, .. } => {
                for s in segments {
                    scan_expr(s, bindings, disqualified);
                }
            }
            Expression::Await { expression, .. } => {
                scan_expr(expression, bindings, disqualified);
            }
            Expression::Scope { body, .. } => {
                scan_stmts(body, bindings, disqualified);
            }
            Expression::DomQuery { selector, .. } => {
                scan_expr(selector, bindings, disqualified);
            }
            _ => {}
        }
    }

    fn scan_stmts<'a>(
        stmts: &'a [Statement],
        bindings: &mut HashMap<String, Vec<&'a Expression>>,
        disqualified: &mut HashSet<String>,
    ) {
        for stmt in stmts {
            match stmt {
                Statement::VarDecl { name, value, .. } => {
                    bindings.entry(name.clone()).or_default().push(value);
                    scan_expr(value, bindings, disqualified);
                }
                Statement::Assign { target, value, .. } => {
                    bindings.entry(target.clone()).or_default().push(value);
                    scan_expr(value, bindings, disqualified);
                }
                Statement::Export { value, .. }
                | Statement::ExprStmt { expr: value, .. }
                | Statement::Throw { value, .. } => {
                    scan_expr(value, bindings, disqualified);
                }
                Statement::Return { value: Some(v), .. } => {
                    scan_expr(v, bindings, disqualified);
                }
                Statement::If {
                    condition,
                    then_body,
                    else_body,
                    ..
                } => {
                    scan_expr(condition, bindings, disqualified);
                    scan_stmts(then_body, bindings, disqualified);
                    if let Some(eb) = else_body {
                        scan_stmts(eb, bindings, disqualified);
                    }
                }
                Statement::While {
                    condition, body, ..
                } => {
                    scan_expr(condition, bindings, disqualified);
                    scan_stmts(body, bindings, disqualified);
                }
                Statement::For {
                    variable,
                    iterable,
                    body,
                    ..
                } => {
                    disqualified.insert(variable.clone());
                    scan_expr(iterable, bindings, disqualified);
                    scan_stmts(body, bindings, disqualified);
                }
                Statement::TryCatch {
                    body,
                    error_var,
                    handler,
                    ..
                } => {
                    disqualified.insert(error_var.clone());
                    scan_stmts(body, bindings, disqualified);
                    scan_stmts(handler, bindings, disqualified);
                }
                Statement::FunctionDef { name, .. } => {
                    disqualified.insert(name.clone());
                }
                Statement::SetField { target, value, .. } => {
                    scan_expr(target, bindings, disqualified);
                    scan_expr(value, bindings, disqualified);
                }
                Statement::LangBlock { meta, .. } => {
                    disqualified.extend(crate::scoping::stored_outputs(meta));
                }
                _ => {}
            }
        }
    }

    fn is_primitive_expr(expr: &Expression, prim: &HashSet<String>) -> bool {
        match expr {
            Expression::IntLiteral { .. }
            | Expression::FloatLiteral { .. }
            | Expression::BoolLiteral { .. }
            | Expression::StringLiteral { .. }
            | Expression::NullLiteral { .. }
            | Expression::ArrayLiteral { .. }
            | Expression::Range { .. } => true,
            Expression::CapabilityCall { name, .. } => {
                name == "array.push"
                    || name.split_once('.').is_some_and(|(recv, method)| {
                        prim.contains(recv)
                            && matches!(method, "push" | "append" | "arr_set" | "arr_slice")
                    })
            }
            Expression::Call { function, .. } => {
                matches!(function.as_str(), "array.push" | "make_range" | "range")
            }
            _ => false,
        }
    }

    let mut disqualified: HashSet<String> = boxed.clone();
    for (p, _) in params {
        disqualified.insert(p.clone());
    }
    for c in captures {
        disqualified.insert(c.clone());
    }
    let mut bindings: HashMap<String, Vec<&Expression>> = HashMap::new();
    scan_stmts(body, &mut bindings, &mut disqualified);

    let mut prim: HashSet<String> = bindings
        .keys()
        .filter(|name| !disqualified.contains(*name))
        .cloned()
        .collect();
    loop {
        let next: HashSet<String> = prim
            .iter()
            .filter(|name| {
                bindings
                    .get(*name)
                    .is_some_and(|exprs| exprs.iter().all(|e| is_primitive_expr(e, &prim)))
            })
            .cloned()
            .collect();
        if next.len() == prim.len() {
            break;
        }
        prim = next;
    }
    prim
}

/// The `meta` of a serialized `Statement::LangBlock`.
fn lang_block_meta(
    block: &serde_json::Map<String, serde_json::Value>,
) -> HashMap<String, serde_json::Value> {
    block
        .get("meta")
        .and_then(|m| serde_json::from_value(m.clone()).ok())
        .unwrap_or_default()
}

/// The locals a serialized `Statement::LangBlock` loads: its `variables`,
/// under the storage names the scoping pass gave them.
fn lang_block_inputs(block: &serde_json::Map<String, serde_json::Value>) -> Vec<String> {
    let meta = lang_block_meta(block);
    block
        .get("variables")
        .and_then(|names| names.as_array())
        .into_iter()
        .flatten()
        .filter_map(|n| n.as_str())
        .map(|n| crate::scoping::stored_name(&meta, n).to_string())
        .collect()
}

/// The locals a serialized `Statement::LangBlock` stores into: the
/// `polyglot_outputs` the SDK's polyglot pass recorded, under their storage
/// names.
fn lang_block_outputs(block: &serde_json::Map<String, serde_json::Value>) -> Vec<String> {
    crate::scoping::stored_outputs(&lang_block_meta(block))
}

/// What one scope binds and references at its own level — not inside nested
/// lambdas (collected in `lambdas`) or nested `def`s (their own scopes).
#[derive(Default)]
struct Level<'a> {
    /// `let`s, loop, `catch` and `match` variables: always local to the scope.
    decls: HashSet<String>,
    /// Plain assignment targets and `@lang` outputs: local unless an enclosing
    /// scope has the name (then the assignment writes the enclosing variable).
    assigns: HashSet<String>,
    /// Names read or called.
    refs: HashSet<String>,
    lambdas: Vec<&'a serde_json::Value>,
}

fn scan_level<'a>(v: &'a serde_json::Value, level: &mut Level<'a>) {
    use serde_json::Value as J;
    match v {
        J::Array(items) => items.iter().for_each(|i| scan_level(i, level)),
        J::Object(o) => {
            let field = |k: &str| o.get(k).and_then(J::as_str);
            match field("type") {
                Some("Lambda") => {
                    level.lambdas.push(v);
                    return;
                }
                Some("FunctionDef") => return,
                Some("VarDecl") => {
                    level.decls.extend(field("name").map(str::to_string));
                }
                Some("Assign") => {
                    level.assigns.extend(field("target").map(str::to_string));
                }
                // A polyglot block loads its inputs and stores its outputs, under
                // the names the scoping pass gave them. An output writes the
                // variable in scope or declares one, as an assignment does.
                Some("LangBlock") => {
                    level.refs.extend(lang_block_inputs(o));
                    level.assigns.extend(lang_block_outputs(o));
                    return;
                }
                // A `match` arm's binding.
                Some("Identifier") => {
                    level.decls.extend(field("name").map(str::to_string));
                }
                Some("Var") => {
                    level.refs.extend(field("name").map(str::to_string));
                }
                Some("Spawn") => {
                    level.refs.extend(field("function").map(str::to_string));
                }
                // The parser emits `obj.method(..)` as a CapabilityCall named
                // "obj.method"; it loads `obj` when `obj` is a variable.
                Some("CapabilityCall") => {
                    if let Some((receiver, _)) = field("name").and_then(|n| n.split_once('.')) {
                        level.refs.insert(receiver.to_string());
                    }
                }
                Some("Call") => {
                    if let Some(f) = field("function") {
                        if f == "__crush_assign__" {
                            let target = o
                                .get("args")
                                .and_then(|a| a.get(0))
                                .and_then(|t| t.get("name"))
                                .and_then(J::as_str);
                            level.assigns.extend(target.map(str::to_string));
                        } else {
                            // `obj.method(..)` loads `obj`.
                            level
                                .refs
                                .insert(f.split('.').next().unwrap_or(f).to_string());
                        }
                    }
                }
                _ => {}
            }
            level.decls.extend(field("variable").map(str::to_string));
            level.decls.extend(field("error_var").map(str::to_string));
            o.values().for_each(|c| scan_level(c, level));
        }
        _ => {}
    }
}

fn lambda_params(lambda: &serde_json::Value) -> Vec<String> {
    lambda
        .get("params")
        .and_then(|p| p.as_array())
        .into_iter()
        .flatten()
        .filter_map(|p| p.get(0).and_then(|n| n.as_str()).map(str::to_string))
        .collect()
}

/// Whether the Python walker made this node: Python's `except … as e` and
/// `case x` bind function-wide variables, not ones of their block.
fn is_python(meta: &HashMap<String, serde_json::Value>) -> bool {
    meta.get("lang").and_then(|l| l.as_str()) == Some("python")
}

/// Python scoping (CRUSH-251 step 4): the Python walker marks a lambda it
/// lowered (a `lambda` or a nested `def`) with meta `scope: "python"` and its
/// `nonlocal` names. There, assigning a name makes it local unless it is
/// declared `nonlocal` — unlike Crush / JS, where assigning a name an
/// enclosing scope has writes that variable.
fn python_nonlocals(meta: Option<&serde_json::Value>) -> Option<HashSet<String>> {
    let meta = meta?;
    if meta.get("scope").and_then(|s| s.as_str()) != Some("python") {
        return None;
    }
    Some(
        meta.get("nonlocal")
            .and_then(|n| n.as_array())
            .into_iter()
            .flatten()
            .filter_map(|n| n.as_str().map(str::to_string))
            .collect(),
    )
}

/// The names a lambda's scope binds: parameters, `let`s / loop variables, and
/// assignment targets — those no enclosing scope has, or (Python) those not
/// declared `nonlocal`.
fn lambda_locals(
    params: &[String],
    level: &Level,
    enclosing: &HashSet<String>,
    python_nonlocals: Option<&HashSet<String>>,
) -> HashSet<String> {
    let local_assign = |a: &&String| match python_nonlocals {
        Some(nonlocals) => !nonlocals.contains(*a),
        None => !enclosing.contains(*a),
    };
    // The Python walker lowers every assignment to a `VarDecl`, so a
    // `nonlocal` name must not become local through one either.
    let not_nonlocal = |d: &&String| python_nonlocals.is_none_or(|nl| !nl.contains(*d));
    params
        .iter()
        .chain(level.decls.iter().filter(not_nonlocal))
        .chain(level.assigns.iter().filter(local_assign))
        .cloned()
        .collect()
}

/// CRUSH-251 step 3: the enclosing variables a lambda uses — read, called,
/// assigned, or needed by a nested lambda (transitive capture: a middle lambda
/// captures what an inner one needs so it can pass it down). Sorted: the
/// order of the hidden parameters.
fn lambda_captures(
    params: &[String],
    body: &serde_json::Value,
    own_nonlocals: Option<&HashSet<String>>,
    enclosing: &HashSet<String>,
) -> std::collections::BTreeSet<String> {
    let mut level = Level::default();
    scan_level(body, &mut level);
    let locals = lambda_locals(params, &level, enclosing, own_nonlocals);
    let inner_enclosing: HashSet<String> = enclosing.union(&locals).cloned().collect();
    let mut used: HashSet<String> = level.refs.union(&level.assigns).cloned().collect();
    for nested in &level.lambdas {
        let body = nested.get("body").unwrap_or(&serde_json::Value::Null);
        let nonlocals = python_nonlocals(nested.get("meta"));
        used.extend(lambda_captures(
            &lambda_params(nested),
            body,
            nonlocals.as_ref(),
            &inner_enclosing,
        ));
    }
    used.into_iter()
        .filter(|n| !locals.contains(n) && enclosing.contains(n))
        .collect()
}

/// CRUSH-251 step 3: the variables of a function (and of every lambda inside
/// it) that closures capture by reference, so they live in cells. Capture is
/// by reference — Python and JS closures see later writes and can write the
/// variable — so every captured variable is boxed, except a parameter bound
/// exactly once in the whole function: its value can't change after the
/// closure is made, so the closure gets a copy.
fn boxed_names(params: &[String], body: &serde_json::Value) -> HashSet<String> {
    fn walk(
        lambdas: &[&serde_json::Value],
        enclosing: &HashSet<String>,
        captured: &mut HashSet<String>,
        all_params: &mut HashSet<String>,
    ) {
        for lambda in lambdas {
            let ps = lambda_params(lambda);
            all_params.extend(ps.iter().cloned());
            let body = lambda.get("body").unwrap_or(&serde_json::Value::Null);
            let nonlocals = python_nonlocals(lambda.get("meta"));
            captured.extend(lambda_captures(&ps, body, nonlocals.as_ref(), enclosing));
            let mut level = Level::default();
            scan_level(body, &mut level);
            let inner: HashSet<String> = enclosing
                .union(&lambda_locals(&ps, &level, enclosing, nonlocals.as_ref()))
                .cloned()
                .collect();
            walk(&level.lambdas, &inner, captured, all_params);
        }
    }
    let mut level = Level::default();
    scan_level(body, &mut level);
    let scope: HashSet<String> = params
        .iter()
        .chain(level.decls.iter())
        .chain(level.assigns.iter())
        .cloned()
        .collect();
    let mut captured = HashSet::new();
    let mut all_params: HashSet<String> = params.iter().cloned().collect();
    walk(&level.lambdas, &scope, &mut captured, &mut all_params);
    if captured.is_empty() {
        return captured;
    }
    // The JSON is already here: walk it directly rather than round-tripping
    // it through `Vec<Statement>` and back (perf audit).
    let rebound = rebound_names_json(params.iter().map(String::as_str), body);
    captured
        .into_iter()
        .filter(|n| !all_params.contains(n) || rebound.contains(n))
        .collect()
}
