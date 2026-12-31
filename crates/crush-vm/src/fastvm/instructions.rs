//! Fast instruction representation and CASM → FastInstr lowering pass.
//!
//! This module converts high-level CASM (string-based, flexible) into
//! a compact, index-based representation optimized for execution speed.

use casm::{Instruction, Program};
use hex;
use std::collections::HashMap;

/// Compact opcode enum - fits in a single byte
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FastOp {
    // Stack operations
    PushInt,   // arg = i64 value
    PushFloat, // arg = f64 bits
    PushBool,  // arg = 0 or 1
    PushNull,  // arg = unused
    PushStr,   // arg = string table index
    Pop,       // arg = unused
    Dup,       // arg = unused

    // Local variable access (index-based)
    LoadLocal,  // arg = local slot index
    StoreLocal, // arg = local slot index

    // Control flow
    Jump,      // arg = target PC
    JumpIf,    // arg = target PC
    JumpIfNot, // arg = target PC
    Call,      // arg = function table index
    Return,    // arg = unused

    // Capability calls (pre-resolved)
    CapCall, // arg = capability table index, arg2 = argc

    // Arithmetic (operate on stack top)
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Neg,

    // Comparison
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,

    // Logical
    And,
    Or,
    Not,

    // Structured data
    MakeList, // arg = element count
    MakeMap,  // arg = pair count
    Index,    // arg = unused (key on stack)

    // VM control
    Yield,
    Halt,
    Nop,
    Gc,
    Spawn,
    Restart,
    Watchdog,

    // Variables
    ExportVar,
    ImportVar,

    // Exception handling
    EnterTry,
    ExitTry,
    Throw,

    // Host interaction
    CallHost,
    CallInterface,
    ExecLang,
    CrossLangCall,
    Await,

    // AI opcodes
    AiQuery,
    AiToolchain,
    AiAgentDelegation,
    AiLearningLoop,
    AiContextAware,
    AiSemanticMatch,
    AiSynthesize,
    AiGoalDeclaration,
    AiProgressUpdate,
    AiKnowledgeSharing,

    // Object/Struct
    NewObj,
    NewStruct,
    GetField,
    SetField,
    NewArray,
    ArrSet, // indexed array write (arr, idx, val on stack)
    ArrayPush,
    ArrayPop,
    ArrayPopValue, // cap_call "pop" (CRUSH-391): pop arr, push only the removed element
    /// `call_member <name> <argc>` for built-in array members (#559):
    /// `arg` = string table index of member name, `arg2` = argc (non-receiver args).
    /// Runs the array operation when the receiver is an array; refuses loudly
    /// on any non-array receiver (maps, ints, etc.).
    CallArrayMember,
    NewTuple,
    TuplePush,
    NewList,
    ListPush,
    NewVector,
    VectorPush,
    NewSet,
    SetPush,
    MapKeys,
    Len,
    MakeRange,

    // Bitwise
    BitAnd,
    BitOr,
    BitXor,
    BitNot,
    Shl,
    Shr,

    // Stack manipulation
    Swap,
    Rot,
    Pick, // arg = n (copy nth item from stack top)
    Roll, // arg = n (move nth item to stack top)

    // Loop control
    Break,    // arg = target PC (loop exit)
    Continue, // arg = target PC (loop start)

    // Type operations
    TypeOf,
    Cast, // arg = string table index (target type name)

    // String
    StrContains,
    StrSplit,
    StrReplace,
    StrJoin,
    StrSim, // arg = unused (two strings on stack), results in similarity float on stack
    StrStartsWith,
    StrEndsWith,
    StrToUpper,
    StrToLower,
    StrTrim,

    MathPow,
    MathSqrt,
    MathAbs,
    MathRound,
    MathFloor,
    MathCeil,

    // A `LoadLocal` that may run before its local is assigned (arg = local
    // slot index): it fails with "load from uninitialised slot N" instead of
    // reading null (CRUSH-zorro-55). Lowering emits it only for the loads
    // `casm::assigned::loads_to_check` can't prove are preceded by a store.
    LoadLocalChecked,
}

/// Compact instruction - 16 bytes total
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct FastInstr {
    pub op: FastOp,
    pub arg: u64,  // Primary argument (index, immediate, or target)
    pub arg2: u32, // Secondary argument (e.g., argc for calls)
}

impl FastInstr {
    #[inline]
    pub fn new(op: FastOp, arg: u64, arg2: u32) -> Self {
        Self { op, arg, arg2 }
    }

    #[inline]
    pub fn simple(op: FastOp) -> Self {
        Self {
            op,
            arg: 0,
            arg2: 0,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct HostCallSite {
    pub capsule_idx: u32,
    pub method_idx: u32,
    pub ic_id: [u8; 32],
    pub argc: u32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct InterfaceCallSite {
    pub handle_var_idx: u32,
    pub method_idx: u32,
    pub argc: u32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExecLangSite {
    pub lang_idx: u32,
    pub code_idx: u32,
    pub var_count: u32,
    pub var_names: Vec<u32>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CrossLangCallSite {
    pub target_lang_idx: u32,
    pub function_name_idx: u32,
    pub argc: u32,
}

/// Symbol tables built during lowering
#[derive(Debug, Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct SymbolTables {
    /// Variable name → local slot index
    pub locals: HashMap<String, u32>,
    /// Function name → (start_pc, end_pc, arity)
    pub functions: HashMap<String, (usize, usize, u32)>,
    /// Capability name → cap table index
    pub capabilities: HashMap<String, u32>,
    /// String literals pool
    pub strings: Vec<String>,
    /// Reverse lookup for strings
    string_index: HashMap<String, u32>,

    // Call sites for complex instructions
    pub host_calls: Vec<HostCallSite>,
    pub interface_calls: Vec<InterfaceCallSite>,
    pub exec_lang_calls: Vec<ExecLangSite>,
    pub cross_lang_calls: Vec<CrossLangCallSite>,
}

impl SymbolTables {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn new_with_config<T>(_config: T) -> Self {
        Self::default()
    }

    /// Intern a string, returning its index
    pub fn intern_string(&mut self, s: &str) -> u32 {
        if let Some(&idx) = self.string_index.get(s) {
            return idx;
        }
        let idx = self.strings.len() as u32;
        self.strings.push(s.to_string());
        self.string_index.insert(s.to_string(), idx);
        idx
    }

    pub fn add_string(&mut self, s: String) -> u32 {
        self.intern_string(&s)
    }

    pub fn get_string(&self, idx: u64) -> Option<&str> {
        let idx = idx as usize;
        if idx < self.strings.len() {
            Some(&self.strings[idx])
        } else {
            None
        }
    }

    /// Get or create local slot for variable
    pub fn get_or_create_local(&mut self, name: &str) -> u32 {
        if let Some(&idx) = self.locals.get(name) {
            return idx;
        }
        let idx = self.locals.len() as u32;
        self.locals.insert(name.to_string(), idx);
        idx
    }

    pub fn register_capability(&mut self, name: &str) -> u32 {
        if let Some(&idx) = self.capabilities.get(name) {
            return idx;
        }
        let idx = self.capabilities.len() as u32;
        self.capabilities.insert(name.to_string(), idx);
        idx
    }

    pub fn register_host_call(&mut self, site: HostCallSite) -> u32 {
        let idx = self.host_calls.len() as u32;
        self.host_calls.push(site);
        idx
    }

    pub fn register_interface_call(&mut self, site: InterfaceCallSite) -> u32 {
        let idx = self.interface_calls.len() as u32;
        self.interface_calls.push(site);
        idx
    }

    pub fn register_exec_lang(&mut self, site: ExecLangSite) -> u32 {
        let idx = self.exec_lang_calls.len() as u32;
        self.exec_lang_calls.push(site);
        idx
    }

    pub fn register_cross_lang_call(&mut self, site: CrossLangCallSite) -> u32 {
        let idx = self.cross_lang_calls.len() as u32;
        self.cross_lang_calls.push(site);
        idx
    }
}

/// Result of lowering a CASM program
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LoweredProgram {
    pub instructions: Vec<FastInstr>,
    pub symbols: SymbolTables,
    /// Entry point PC for "main" function
    pub entry_point: usize,
}

impl LoweredProgram {
    pub fn empty() -> Self {
        Self {
            instructions: Vec::new(),
            symbols: SymbolTables::default(),
            entry_point: 0,
        }
    }
}

/// Errors during lowering
#[derive(Debug, Clone)]
pub enum LowerError {
    UnknownOpcode(String),
    MissingArgument(String),
    InvalidJumpTarget(String),
    FunctionNotFound(String),
    /// The program's kind table declares a Kind that can't run as a plain map
    /// (COSM K1.3, `casm::cosm_unsupported_reason`): FastVM and the JIT,
    /// which both run this lowering's output, don't implement Kinds yet.
    CosmUnsupported(String),
    /// The program uses a green-task construct (`spawn`/`yield`/`await`, issue
    /// #161) that FastVM and the JIT — which both run this lowering's output —
    /// can't service: the `Spawn`/`Await` requests these lower to have no host
    /// loop, so a task would be silently skipped.
    GreenTasksUnsupported(String),
    /// An array built-in called with the wrong argument count (#702), worded
    /// like the CVM1 engines' `VmError::CapArity`.
    ArityMismatch(String),
}

fn array_arity(name: &str, expected: u32, got: u32) -> LowerError {
    LowerError::ArityMismatch(format!("{name} takes {expected} arg(s), got {got}"))
}

/// The engines that run a [`LoweredProgram`], as a COSM refusal names them.
const FASTVM_ENGINES: &str = "FastVM or the JIT";

impl std::fmt::Display for LowerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LowerError::UnknownOpcode(op) => write!(f, "Unknown opcode: {}", op),
            LowerError::MissingArgument(msg) => write!(f, "Missing argument: {}", msg),
            LowerError::InvalidJumpTarget(t) => write!(f, "Invalid jump target: {}", t),
            LowerError::FunctionNotFound(name) => write!(f, "Function not found: {}", name),
            LowerError::CosmUnsupported(msg) => write!(f, "{}", msg),
            LowerError::GreenTasksUnsupported(msg) => write!(f, "{}", msg),
            LowerError::ArityMismatch(msg) => write!(f, "{}", msg),
        }
    }
}

impl std::error::Error for LowerError {}

/// COSM K1.4: on the VMs `type_of` a struct instance is its Kind's name;
/// here a struct is a map. A program with Kinds that asks for a type name is
/// refused rather than answered differently.
fn typeof_of_a_struct() -> LowerError {
    LowerError::CosmUnsupported(format!(
        "`type_of` in a program with Kinds isn't supported on {FASTVM_ENGINES}: a struct instance is a map \
         here, while the scheduler VM and the portable VM name its Kind (CRUSH-zorro-43)"
    ))
}

/// Separates the parts of a sealed struct's class name ([`sealed_class`]).
const SEALED_SEP: char = '\u{1f}';

/// COSM K1.4: the class name a struct map gets when its Kind is sealed —
/// the Kind and its declared fields, which [`check_sealed_write`] reads back
/// (FastVM and the JIT build struct instances as `Object`s; the class name is
/// never printed).
pub fn sealed_class(kind: &str, fields: &[&str]) -> String {
    let mut class = format!("{SEALED_SEP}{kind}");
    for f in fields {
        class.push(SEALED_SEP);
        class.push_str(f);
    }
    class
}

/// A field write to an `Object` of class `class_name`: `Err` with the shared
/// message (`casm::sealed_field_error`) when the object is an instance of a
/// sealed Kind that doesn't declare `field` — what the VMs refuse too.
pub fn check_sealed_write(class_name: &str, field: &str) -> Result<(), String> {
    let Some(rest) = class_name.strip_prefix(SEALED_SEP) else {
        return Ok(());
    };
    let mut parts = rest.split(SEALED_SEP);
    let kind = parts.next().unwrap_or_default();
    let fields: Vec<&str> = parts.collect();
    if fields.contains(&field) {
        Ok(())
    } else {
        Err(casm::sealed_field_error(kind, field, &fields))
    }
}

/// The struct a Kind's instance starts as: `NewStruct` with its
/// [`sealed_class`], or with its name for a Kind that isn't sealed, so an empty
/// one is not an empty map; `None` when `kind` names no Kind (a plain `NewObj`).
fn sealed_new(
    module: Option<&crush_cosm::CosmModule>,
    kind: Option<&str>,
    symbols: &mut SymbolTables,
) -> Option<FastInstr> {
    let (module, kind) = (module?, kind?);
    module.kind(kind)?;
    let class = match casm::sealed_fields(module, kind) {
        Some(fields) => sealed_class(kind, &fields),
        None => kind.to_string(),
    };
    let idx = symbols.intern_string(&class);
    Some(FastInstr::new(FastOp::NewStruct, idx as u64, 0))
}

/// Lower a CASM program to FastInstr representation
pub fn lower_program(program: &Program) -> Result<LoweredProgram, LowerError> {
    program
        .refuse_cosm(FASTVM_ENGINES)
        .map_err(LowerError::CosmUnsupported)?;
    program
        .refuse_green_task(FASTVM_ENGINES)
        .map_err(LowerError::GreenTasksUnsupported)?;
    if program.kind_table().is_some()
        && program
            .functions
            .values()
            .flat_map(|f| &f.body)
            .any(|i| i.op == "type_of")
    {
        return Err(typeof_of_a_struct());
    }
    let mut symbols = SymbolTables::new();
    let mut instructions = Vec::new();
    let mut label_positions: HashMap<String, usize> = HashMap::new();
    let mut pending_jumps: Vec<(usize, String)> = Vec::new();

    // First pass: collect function entry points and labels
    // Use sorted function names for deterministic ordering across runs
    let mut func_names: Vec<&String> = program.functions.keys().collect();
    func_names.sort();

    let mut pc = 0;
    for func_name in &func_names {
        let func = &program.functions[*func_name];
        let start_pc = pc;
        symbols.functions.insert(
            (*func_name).clone(),
            (start_pc, 0, func.params.len() as u32),
        );

        for instr in &func.body {
            if instr.op == "label"
                && let Some(name) = instr.args.get("name").and_then(|v| v.as_str())
            {
                label_positions.insert(format!("{}:{}", func_name, name), pc);
            }
            pc += 1;
        }

        // Update end_pc
        if let Some(entry) = symbols.functions.get_mut(*func_name) {
            entry.1 = pc;
        }
    }

    // Second pass: lower instructions (same sorted order)
    pc = 0;
    for func_name in &func_names {
        let func = &program.functions[*func_name];
        // Reset locals per-function so parameters always start at slot 0.
        // This matches Call's expectation that args are placed at
        // locals_base + 0..argc-1 inside the callee frame.
        symbols.locals.clear();

        // Create local slots for parameters (slot 0..N-1)
        for param in &func.params {
            symbols.get_or_create_local(param);
        }

        // CRUSH-zorro-55: a load that may run before its local is assigned
        // is checked; the rest keep the unchecked fast path.
        let to_check = casm::assigned::loads_to_check(func);

        for (at, instr) in func.body.iter().enumerate() {
            // COSM K1.4: a struct literal of a sealed Kind (`new_obj` tagged
            // with it) remembers its declared fields, so a write of any
            // other field is refused as on the VMs.
            let tag = (instr.op == "new_obj")
                .then(|| instr.args.get("kind").and_then(|v| v.as_str()))
                .flatten();
            let sealed = sealed_new(program.kind_table(), tag, &mut symbols);
            let fast = match sealed {
                Some(fast) => fast,
                None => lower_instruction(
                    instr,
                    func_name,
                    &mut symbols,
                    &label_positions,
                    &mut pending_jumps,
                    pc,
                )?,
            };
            let fast = match fast.op {
                FastOp::LoadLocal if to_check[at] => FastInstr {
                    op: FastOp::LoadLocalChecked,
                    ..fast
                },
                _ => fast,
            };
            instructions.push(fast);
            pc += 1;
        }
    }

    // Third pass: resolve pending jumps
    for (instr_pc, label) in pending_jumps {
        if let Some(&target_pc) = label_positions.get(&label) {
            instructions[instr_pc].arg = target_pc as u64;
        } else {
            return Err(LowerError::InvalidJumpTarget(label));
        }
    }

    // Find entry point
    let entry_point = symbols
        .functions
        .get("main")
        .map(|(pc, _, _)| *pc)
        .unwrap_or(0);

    Ok(LoweredProgram {
        instructions,
        symbols,
        entry_point,
    })
}

/// Lower a CVM1 bytecode program to FastInstr representation.
///
/// This converts a `crush_vm::bytecode::Program` (the CVM1 binary format)
/// directly to `LoweredProgram`, bypassing CASM JSON. Each bytecode instruction
/// maps to one `FastInstr`. Jump targets use absolute byte offsets (which equal
/// the FastInstr PC since every bytecode instruction produces exactly one
/// FastInstr).
///
/// The `manifest.permissions` list is registered as capabilities in the symbol
/// table. Functions from the manifest function table are registered with their
/// entry offsets (arity is set to 0 since the bytecode format doesn't encode
/// param counts per-function).
pub fn lower_bytecode_program(
    program: &crate::bytecode::Program,
) -> Result<LoweredProgram, LowerError> {
    use crate::bytecode::*;
    program
        .refuse_cosm(FASTVM_ENGINES)
        .map_err(LowerError::CosmUnsupported)?;

    let mut symbols = SymbolTables::new();
    let mut instructions: Vec<FastInstr> = Vec::new();

    // Register manifest permissions as capabilities.
    for perm in &program.manifest.permissions {
        symbols.register_capability(perm);
    }

    // Register functions from the manifest function table.
    // Collect and sort function names for deterministic ordering of symbol entries.
    let mut func_names: Vec<&String> = program.manifest.functions.keys().collect();
    func_names.sort();

    // Determine entry point. First check manifest.entry (named entry),
    // then look for "main", else use 0.
    let known_entry_name = program.manifest.entry.as_deref().or_else(|| {
        if program.manifest.functions.contains_key("main") {
            Some("main")
        } else {
            None
        }
    });

    let mut entry_point: usize = 0;

    // Register all function table entries with their start PCs.
    // All functions share the same flat code section (no per-function sub-range
    // tracking), so we record only the start PC. End PC = code.len() for all.
    let code_len = program.code.len();
    for func_name in &func_names {
        let entry_off = program.manifest.functions[*func_name].entry;
        symbols.functions.insert(
            (*func_name).clone(),
            (entry_off, code_len, 0), // arity=0 since bytecode format doesn't encode it
        );
        if known_entry_name == Some(func_name.as_str()) {
            entry_point = entry_off;
        }
    }

    // Walk the flat bytecode and produce one FastInstr per instruction.
    let code = &program.code;
    let mut pc: usize = 0;
    while pc < code.len() {
        let opcode = code[pc];
        let kind = operand_kind(opcode).ok_or_else(|| {
            LowerError::UnknownOpcode(format!("bytecode 0x{:02X} at offset {pc}", opcode))
        })?;

        let fast = match opcode {
            NOP => FastInstr::simple(FastOp::Nop),
            PUSH => {
                let v = i64::from_be_bytes(
                    code[pc + 1..pc + 9]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("PUSH value".into()))?,
                );
                FastInstr::new(FastOp::PushInt, v as u64, 0)
            }
            PUSH_STR => {
                let idx = u16::from_be_bytes(
                    code[pc + 1..pc + 3]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("PUSH_STR index".into()))?,
                ) as usize;
                // Intern the string from the program's const pool.
                if idx < program.consts.len() {
                    let s = &program.consts[idx];
                    let sidx = symbols.intern_string(s);
                    FastInstr::new(FastOp::PushStr, sidx as u64, 0)
                } else {
                    FastInstr::new(FastOp::PushNull, 0, 0)
                }
            }
            POP => FastInstr::simple(FastOp::Pop),
            DUP => FastInstr::simple(FastOp::Dup),
            SWAP => FastInstr::simple(FastOp::Swap),
            ROT => FastInstr::simple(FastOp::Rot),
            PICK => {
                let n = u16::from_be_bytes(
                    code[pc + 1..pc + 3]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("PICK n".into()))?,
                ) as u64;
                FastInstr::new(FastOp::Pick, n, 0)
            }
            ROLL => {
                let n = u16::from_be_bytes(
                    code[pc + 1..pc + 3]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("ROLL n".into()))?,
                ) as u64;
                FastInstr::new(FastOp::Roll, n, 0)
            }
            PUSH_F64 => {
                let bits = f64::from_be_bytes(
                    code[pc + 1..pc + 9]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("PUSH_F64 value".into()))?,
                );
                FastInstr::new(FastOp::PushFloat, bits.to_bits(), 0)
            }
            PUSH_NULL => FastInstr::simple(FastOp::PushNull),
            PUSH_BOOL => {
                let v = i64::from_be_bytes(
                    code[pc + 1..pc + 9]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("PUSH_BOOL value".into()))?,
                );
                FastInstr::new(FastOp::PushBool, v as u64, 0)
            }

            ADD => FastInstr::simple(FastOp::Add),
            SUB => FastInstr::simple(FastOp::Sub),
            MUL => FastInstr::simple(FastOp::Mul),
            DIV => FastInstr::simple(FastOp::Div),
            MOD => FastInstr::simple(FastOp::Mod),
            NEG => FastInstr::simple(FastOp::Neg),

            EQ => FastInstr::simple(FastOp::Eq),
            LT => FastInstr::simple(FastOp::Lt),
            GT => FastInstr::simple(FastOp::Gt),
            NOT => FastInstr::simple(FastOp::Not),
            NE => FastInstr::simple(FastOp::Ne),
            LE => FastInstr::simple(FastOp::Le),
            GE => FastInstr::simple(FastOp::Ge),
            AND => FastInstr::simple(FastOp::And),
            OR => FastInstr::simple(FastOp::Or),

            BITAND => FastInstr::simple(FastOp::BitAnd),
            BITOR => FastInstr::simple(FastOp::BitOr),
            BITXOR => FastInstr::simple(FastOp::BitXor),
            BITNOT => FastInstr::simple(FastOp::BitNot),
            SHL => FastInstr::simple(FastOp::Shl),
            SHR => FastInstr::simple(FastOp::Shr),

            TYPEOF if program.kind_table().is_some() => return Err(typeof_of_a_struct()),
            TYPEOF => FastInstr::simple(FastOp::TypeOf),

            LOAD => {
                let slot = u16::from_be_bytes(
                    code[pc + 1..pc + 3]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("LOAD slot".into()))?,
                ) as u64;
                // No definite-assignment pass over CVM1 bytecode: every load
                // is checked (CRUSH-zorro-55).
                FastInstr::new(FastOp::LoadLocalChecked, slot, 0)
            }
            STORE => {
                let slot = u16::from_be_bytes(
                    code[pc + 1..pc + 3]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("STORE slot".into()))?,
                ) as u64;
                FastInstr::new(FastOp::StoreLocal, slot, 0)
            }

            JMP => {
                let target = u32::from_be_bytes(
                    code[pc + 1..pc + 5]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("JMP target".into()))?,
                ) as u64;
                FastInstr::new(FastOp::Jump, target, 0)
            }
            JZ => {
                let target = u32::from_be_bytes(
                    code[pc + 1..pc + 5]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("JZ target".into()))?,
                ) as u64;
                FastInstr::new(FastOp::JumpIfNot, target, 0)
            }
            JNZ => {
                let target = u32::from_be_bytes(
                    code[pc + 1..pc + 5]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("JNZ target".into()))?,
                ) as u64;
                FastInstr::new(FastOp::JumpIf, target, 0)
            }

            PRINT => {
                // Convert PRINT to CapCall to "io.print" with argc=1.
                // Register "io.print" as a capability if not already registered.
                let cap_idx = symbols.register_capability("io.print");
                FastInstr::new(FastOp::CapCall, cap_idx as u64, 1)
            }

            CAP_CALL => {
                let idx = u16::from_be_bytes(
                    code[pc + 1..pc + 3]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("CAP_CALL cap index".into()))?,
                ) as usize;
                let argc = code[pc + 3] as u32;
                let cap_name = if idx < program.consts.len() {
                    &program.consts[idx]
                } else {
                    return Err(LowerError::MissingArgument("CAP_CALL name".into()));
                };
                let cap_idx = symbols.register_capability(cap_name);
                FastInstr::new(FastOp::CapCall, cap_idx as u64, argc)
            }

            CALL => {
                let idx = u16::from_be_bytes(
                    code[pc + 1..pc + 3]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("CALL func index".into()))?,
                ) as usize;
                let func_name = if idx < program.consts.len() {
                    &program.consts[idx]
                } else {
                    return Err(LowerError::MissingArgument("CALL name".into()));
                };
                let name_idx = symbols.intern_string(func_name);
                FastInstr::new(FastOp::Call, name_idx as u64, 0)
            }

            RET => FastInstr::simple(FastOp::Return),

            ENTER_TRY => {
                let target = u32::from_be_bytes(
                    code[pc + 1..pc + 5]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("ENTER_TRY target".into()))?,
                ) as u64;
                FastInstr::new(FastOp::EnterTry, target, 0)
            }
            EXIT_TRY => FastInstr::simple(FastOp::ExitTry),
            THROW => FastInstr::simple(FastOp::Throw),

            NEW_ARRAY => FastInstr::simple(FastOp::NewArray),
            ARR_GET => FastInstr::simple(FastOp::Index),
            ARR_SET => FastInstr::simple(FastOp::ArrSet),
            ARR_LEN => FastInstr::simple(FastOp::Len),
            ARR_PUSH => FastInstr::simple(FastOp::ArrayPush),
            ARR_POP => FastInstr::simple(FastOp::ArrayPop),

            NEW_TUPLE => FastInstr::simple(FastOp::NewTuple),
            TUPLE_PUSH => FastInstr::simple(FastOp::TuplePush),
            NEW_LIST => FastInstr::simple(FastOp::NewList),
            LIST_PUSH => FastInstr::simple(FastOp::ListPush),
            NEW_VECTOR => FastInstr::simple(FastOp::NewVector),
            VECTOR_PUSH => FastInstr::simple(FastOp::VectorPush),
            NEW_SET => FastInstr::simple(FastOp::NewSet),
            SET_PUSH => FastInstr::simple(FastOp::SetPush),
            MAP_KEYS => FastInstr::simple(FastOp::MapKeys),

            NEW_OBJ => FastInstr::simple(FastOp::NewObj),
            SET_FIELD => {
                let idx = u16::from_be_bytes(
                    code[pc + 1..pc + 3]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("SET_FIELD name index".into()))?,
                ) as usize;
                let name = if idx < program.consts.len() {
                    symbols.intern_string(&program.consts[idx])
                } else {
                    symbols.intern_string("?")
                };
                FastInstr::new(FastOp::SetField, name as u64, 0)
            }
            GET_FIELD => {
                let idx = u16::from_be_bytes(
                    code[pc + 1..pc + 3]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("GET_FIELD name index".into()))?,
                ) as usize;
                let name = if idx < program.consts.len() {
                    symbols.intern_string(&program.consts[idx])
                } else {
                    symbols.intern_string("?")
                };
                FastInstr::new(FastOp::GetField, name as u64, 0)
            }

            STR_CONTAINS => FastInstr::simple(FastOp::StrContains),
            STR_SPLIT => FastInstr::simple(FastOp::StrSplit),
            STR_REPLACE => FastInstr::simple(FastOp::StrReplace),
            STR_JOIN => FastInstr::simple(FastOp::StrJoin),
            STR_STARTS_WITH => FastInstr::simple(FastOp::StrStartsWith),
            STR_ENDS_WITH => FastInstr::simple(FastOp::StrEndsWith),
            STR_TO_UPPER => FastInstr::simple(FastOp::StrToUpper),
            STR_TO_LOWER => FastInstr::simple(FastOp::StrToLower),
            STR_TRIM => FastInstr::simple(FastOp::StrTrim),

            MATH_POW => FastInstr::simple(FastOp::MathPow),
            MATH_SQRT => FastInstr::simple(FastOp::MathSqrt),
            MATH_ABS => FastInstr::simple(FastOp::MathAbs),
            MATH_ROUND => FastInstr::simple(FastOp::MathRound),
            MATH_FLOOR => FastInstr::simple(FastOp::MathFloor),
            MATH_CEIL => FastInstr::simple(FastOp::MathCeil),

            SPAWN => FastInstr::simple(FastOp::Spawn),
            YIELD => FastInstr::simple(FastOp::Yield),
            AWAIT => FastInstr::simple(FastOp::Await),

            HALT => FastInstr::simple(FastOp::Halt),

            // COSM K1.4 (CRUSH-zorro-43): struct instances are maps here. The
            // shared rule (`refuse_cosm` above) already refused every Kind a
            // map can't represent, so `CONSTRUCT k 0` / `NEW_RECORD k` of a
            // remaining one is exactly `NEW_OBJ` (its fields follow as
            // `SET_FIELD`s). Every
            // other member op needs Kinds: refuse it, never drop it.
            CONSTRUCT | NEW_RECORD if opcode == NEW_RECORD || code.get(pc + 3) == Some(&0) => {
                let idx = u16::from_be_bytes([code[pc + 1], code[pc + 2]]) as usize;
                let kind = program.consts.get(idx).map(String::as_str);
                sealed_new(program.kind_table(), kind, &mut symbols)
                    .unwrap_or(FastInstr::simple(FastOp::NewObj))
            }
            CALL_MEMBER => {
                let idx = u16::from_be_bytes(
                    code[pc + 1..pc + 3]
                        .try_into()
                        .map_err(|_| LowerError::MissingArgument("CALL_MEMBER name index".into()))?,
                ) as usize;
                let argc = code[pc + 3] as u32;
                let name = program
                    .consts
                    .get(idx)
                    .ok_or_else(|| LowerError::MissingArgument("CALL_MEMBER name".into()))?;
                if crate::receiver_builtins::is_array_member(name) {
                    let s_idx = symbols.intern_string(name);
                    FastInstr::new(FastOp::CallArrayMember, s_idx as u64, argc)
                } else {
                    return Err(LowerError::UnknownOpcode(format!(
                        "bytecode 0x{opcode:02X} at offset {pc}: COSM member ops need Kinds, \
                         which FastVM and the JIT don't implement (they run on the scheduler VM and the portable VM)"
                    )));
                }
            }
            GET_MEMBER | SET_MEMBER | HAS_MEMBER | DEL_MEMBER | CONSTRUCT
            | GET_SLOT | SET_SLOT | IS_KIND | COPY | LOAD_KIND => {
                return Err(LowerError::UnknownOpcode(format!(
                    "bytecode 0x{opcode:02X} at offset {pc}: COSM member ops need Kinds, \
                     which FastVM and the JIT don't implement (they run on the scheduler VM and the portable VM)"
                )));
            }

            _ => FastInstr::simple(FastOp::Nop),
        };

        instructions.push(fast);
        let isize = 1 + kind.byte_width();
        pc += isize;
    }

    Ok(LoweredProgram {
        instructions,
        symbols,
        entry_point,
    })
}

fn lower_instruction(
    instr: &Instruction,
    current_func: &str,
    symbols: &mut SymbolTables,
    labels: &HashMap<String, usize>,
    pending_jumps: &mut Vec<(usize, String)>,
    pc: usize,
) -> Result<FastInstr, LowerError> {
    match instr.op.as_str() {
        "push_int" => {
            let val = instr
                .args
                .get("value")
                .and_then(|v| v.as_i64())
                .ok_or_else(|| LowerError::MissingArgument("push_int value".into()))?;
            Ok(FastInstr::new(FastOp::PushInt, val as u64, 0))
        }

        "push_float" => {
            let val = instr
                .args
                .get("value")
                .and_then(|v| v.as_f64())
                .ok_or_else(|| LowerError::MissingArgument("push_float value".into()))?;
            Ok(FastInstr::new(FastOp::PushFloat, val.to_bits(), 0))
        }

        "push_bool" => {
            let val = instr
                .args
                .get("value")
                .and_then(|v| v.as_bool())
                .ok_or_else(|| LowerError::MissingArgument("push_bool value".into()))?;
            Ok(FastInstr::new(FastOp::PushBool, val as u64, 0))
        }

        "push_null" | "push_nil" => Ok(FastInstr::simple(FastOp::PushNull)),

        "push_str" | "push_string" => {
            let val = instr
                .args
                .get("value")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("push_str value".into()))?;
            let idx = symbols.intern_string(val);
            Ok(FastInstr::new(FastOp::PushStr, idx as u64, 0))
        }

        "pop" => Ok(FastInstr::simple(FastOp::Pop)),
        "dup" => Ok(FastInstr::simple(FastOp::Dup)),

        "load" | "load_local" | "get_local" => {
            let name = instr
                .args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("load name".into()))?;
            let idx = symbols.get_or_create_local(name);
            Ok(FastInstr::new(FastOp::LoadLocal, idx as u64, 0))
        }

        "store" | "store_local" | "set_local" => {
            let name = instr
                .args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("store name".into()))?;
            let idx = symbols.get_or_create_local(name);
            Ok(FastInstr::new(FastOp::StoreLocal, idx as u64, 0))
        }

        "export_var" => {
            let name = instr
                .args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("export_var name".into()))?;
            let idx = symbols.intern_string(name);
            Ok(FastInstr::new(FastOp::ExportVar, idx as u64, 0))
        }

        "import_var" => {
            let name = instr
                .args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("import_var name".into()))?;
            let idx = symbols.intern_string(name);
            Ok(FastInstr::new(FastOp::ImportVar, idx as u64, 0))
        }

        "jump" | "jmp" => {
            let func_start = symbols.functions.get(current_func).copied().map(|(s,_,_)| s).unwrap_or(0);
            lower_jump(instr, current_func, labels, pending_jumps, pc, FastOp::Jump, func_start)
        }

        "jump_if" | "jmp_if" | "branch_if" => {
            let func_start = symbols.functions.get(current_func).copied().map(|(s,_,_)| s).unwrap_or(0);
            lower_jump(
                instr,
                current_func,
                labels,
                pending_jumps,
                pc,
                FastOp::JumpIf,
                func_start,
            )
        }

        "jump_if_not" | "jmp_if_not" | "branch_if_not" => {
            let func_start = symbols.functions.get(current_func).copied().map(|(s,_,_)| s).unwrap_or(0);
            lower_jump(
                instr,
                current_func,
                labels,
                pending_jumps,
                pc,
                FastOp::JumpIfNot,
                func_start,
            )
        }

        "make_closure" => Err(LowerError::UnknownOpcode(
            "make_closure: function values aren't supported on FastVM or the JIT yet (CRUSH-251)".into(),
        )),
        "call_value" => Err(LowerError::UnknownOpcode(
            "call_value: function values aren't supported on FastVM or the JIT yet (CRUSH-251)".into(),
        )),
        "call_value_apply" => Err(LowerError::UnknownOpcode(
            "call_value_apply: dynamic array-splat calls aren't supported on FastVM or the JIT yet (CRUSH-293 D3)".into(),
        )),

        "call" => {
            let name = instr
                .args
                .get("name")
                .and_then(|v| v.as_str())
                .or_else(|| instr.args.get("function").and_then(|v| v.as_str()))
                .ok_or_else(|| LowerError::MissingArgument("call name/function".into()))?;
            let argc = instr.args.get("argc").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let idx = symbols.intern_string(name);
            Ok(FastInstr::new(FastOp::Call, idx as u64, argc))
        }

        "return" | "ret" => Ok(FastInstr::simple(FastOp::Return)),

        "cap_call" => {
            let name = instr
                .args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("cap_call name".into()))?;
            let argc = instr.args.get("argc").and_then(|v| v.as_u64()).unwrap_or(0) as u32;

            // These are compiler-emitted array primitives, not host calls.
            // Resolve them to native FastOps so method syntax such as
            // `acc.push(item)` works in FastVM without requiring a host cap,
            // matching the portable VM's built-in dispatch.
            match name {
                "push" | "append" if argc == 2 => Ok(FastInstr::simple(FastOp::ArrayPush)),
                // `pop` is the *capability* (CRUSH-391): the method-call
                // form's value is the removed element, so unlike the ARR_POP
                // opcode it leaves only the element — no array underneath.
                "pop" if argc == 1 => Ok(FastInstr::simple(FastOp::ArrayPopValue)),
                "arr_get" | "index" if argc == 2 => Ok(FastInstr::simple(FastOp::Index)),
                "arr_set" if argc == 3 => Ok(FastInstr::simple(FastOp::ArrSet)),
                "arr_len" if argc == 1 => Ok(FastInstr::simple(FastOp::Len)),
                // A built-in with the wrong count must not fall through to a
                // host capability of the same name (#702).
                "push" | "append" | "arr_get" => Err(array_arity(name, 2, argc)),
                "pop" => Err(array_arity(name, 1, argc)),
                "arr_set" => Err(array_arity(name, 3, argc)),
                "arr_slice" if argc != 3 => Err(array_arity(name, 3, argc)),
                _ => {
                    let idx = symbols.register_capability(name);
                    Ok(FastInstr::new(FastOp::CapCall, idx as u64, argc))
                }
            }
        }

        "call_host" => {
            let capsule = instr
                .args
                .get("capsule")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("call_host capsule".into()))?;
            let method = instr
                .args
                .get("method")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("call_host method".into()))?;
            let ic_id_hex = instr
                .args
                .get("ic_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("call_host ic_id".into()))?;
            let argc = instr.args.get("argc").and_then(|v| v.as_u64()).unwrap_or(0) as u32;

            let mut ic_id = [0u8; 32];
            hex::decode_to_slice(ic_id_hex, &mut ic_id)
                .map_err(|_| LowerError::MissingArgument("Invalid hex in ic_id".into()))?;

            let site = HostCallSite {
                capsule_idx: symbols.intern_string(capsule),
                method_idx: symbols.intern_string(method),
                ic_id,
                argc,
            };
            let idx = symbols.register_host_call(site);
            Ok(FastInstr::new(FastOp::CallHost, idx as u64, 0))
        }

        "call_interface" => {
            let handle = instr
                .args
                .get("handle")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("call_interface handle".into()))?;
            let method = instr
                .args
                .get("method")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("call_interface method".into()))?;
            let argc = instr.args.get("argc").and_then(|v| v.as_u64()).unwrap_or(0) as u32;

            let site = InterfaceCallSite {
                handle_var_idx: symbols.get_or_create_local(handle),
                method_idx: symbols.intern_string(method),
                argc,
            };
            let idx = symbols.register_interface_call(site);
            Ok(FastInstr::new(FastOp::CallInterface, idx as u64, 0))
        }

        "exec_lang" => {
            let lang = instr
                .args
                .get("lang")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("exec_lang lang".into()))?;
            let code = instr
                .args
                .get("code")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("exec_lang code".into()))?;
            let var_count = instr
                .args
                .get("var_count")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;

            // The compiler names the block's inputs `var_0`..`var_{n-1}` (and
            // loads their values onto the stack just before this op). A
            // `var_names` array is accepted too. Reading only `var_names`
            // left every request's variables empty (CRUSH-140).
            let var_names_indices: Vec<u32> =
                if let Some(arr) = instr.args.get("var_names").and_then(|v| v.as_array()) {
                    arr.iter()
                        .filter_map(|v| v.as_str())
                        .map(|s| symbols.intern_string(s))
                        .collect()
                } else {
                    (0..var_count)
                        .map(|i| {
                            instr
                                .args
                                .get(format!("var_{i}"))
                                .and_then(|v| v.as_str())
                                .map(|s| symbols.intern_string(s))
                                .ok_or_else(|| {
                                    LowerError::MissingArgument(format!("exec_lang var_{i}"))
                                })
                        })
                        .collect::<Result<_, _>>()?
                };

            let site = ExecLangSite {
                lang_idx: symbols.intern_string(lang),
                code_idx: symbols.intern_string(code),
                var_count,
                var_names: var_names_indices,
            };
            let idx = symbols.register_exec_lang(site);
            Ok(FastInstr::new(FastOp::ExecLang, idx as u64, 0))
        }

        "ai_query" => {
            let json_str = serde_json::to_string(&instr.args).unwrap();
            let idx = symbols.intern_string(&json_str);
            Ok(FastInstr::new(FastOp::AiQuery, idx as u64, 0))
        }
        "ai_toolchain" => {
            let json_str = serde_json::to_string(&instr.args).unwrap();
            let idx = symbols.intern_string(&json_str);
            Ok(FastInstr::new(FastOp::AiToolchain, idx as u64, 0))
        }
        "ai_agent_delegation" => {
            let json_str = serde_json::to_string(&instr.args).unwrap();
            let idx = symbols.intern_string(&json_str);
            Ok(FastInstr::new(FastOp::AiAgentDelegation, idx as u64, 0))
        }
        "ai_learning_loop" => {
            let json_str = serde_json::to_string(&instr.args).unwrap();
            let idx = symbols.intern_string(&json_str);
            Ok(FastInstr::new(FastOp::AiLearningLoop, idx as u64, 0))
        }
        "ai_context_aware" => {
            let json_str = serde_json::to_string(&instr.args).unwrap();
            let idx = symbols.intern_string(&json_str);
            Ok(FastInstr::new(FastOp::AiContextAware, idx as u64, 0))
        }
        "ai_semantic_match" => {
            let json_str = serde_json::to_string(&instr.args).unwrap();
            let idx = symbols.intern_string(&json_str);
            Ok(FastInstr::new(FastOp::AiSemanticMatch, idx as u64, 0))
        }
        "ai_synthesize" => {
            let json_str = serde_json::to_string(&instr.args).unwrap();
            let idx = symbols.intern_string(&json_str);
            Ok(FastInstr::new(FastOp::AiSynthesize, idx as u64, 0))
        }
        "ai_goal_declaration" => {
            let json_str = serde_json::to_string(&instr.args).unwrap();
            let idx = symbols.intern_string(&json_str);
            Ok(FastInstr::new(FastOp::AiGoalDeclaration, idx as u64, 0))
        }
        "ai_progress_update" => {
            let json_str = serde_json::to_string(&instr.args).unwrap();
            let idx = symbols.intern_string(&json_str);
            Ok(FastInstr::new(FastOp::AiProgressUpdate, idx as u64, 0))
        }
        "ai_knowledge_sharing" => {
            let json_str = serde_json::to_string(&instr.args).unwrap();
            let idx = symbols.intern_string(&json_str);
            Ok(FastInstr::new(FastOp::AiKnowledgeSharing, idx as u64, 0))
        }

        "cross_lang_call" => {
            let target_lang = instr
                .args
                .get("target_lang")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("cross_lang_call target_lang".into()))?;
            let function_name = instr
                .args
                .get("function")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("cross_lang_call function".into()))?;
            let argc = instr.args.get("argc").and_then(|v| v.as_u64()).unwrap_or(0) as u32;

            let site = CrossLangCallSite {
                target_lang_idx: symbols.intern_string(target_lang),
                function_name_idx: symbols.intern_string(function_name),
                argc,
            };
            let idx = symbols.register_cross_lang_call(site);
            Ok(FastInstr::new(FastOp::CrossLangCall, idx as u64, 0))
        }

        // Bitwise
        "bit_and" => Ok(FastInstr::simple(FastOp::BitAnd)),
        "bit_or" => Ok(FastInstr::simple(FastOp::BitOr)),
        "bit_xor" => Ok(FastInstr::simple(FastOp::BitXor)),
        "bit_not" => Ok(FastInstr::simple(FastOp::BitNot)),
        "shl" => Ok(FastInstr::simple(FastOp::Shl)),
        "shr" => Ok(FastInstr::simple(FastOp::Shr)),

        // Stack manipulation
        "swap" => Ok(FastInstr::simple(FastOp::Swap)),
        "rot" => Ok(FastInstr::simple(FastOp::Rot)),
        "pick" => {
            let n = instr
                .args
                .get("n")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| LowerError::MissingArgument("pick n".into()))?;
            Ok(FastInstr::new(FastOp::Pick, n, 0))
        }
        "roll" => {
            let n = instr
                .args
                .get("n")
                .and_then(|v| v.as_u64())
                .ok_or_else(|| LowerError::MissingArgument("roll n".into()))?;
            Ok(FastInstr::new(FastOp::Roll, n, 0))
        }

        // Loop control — patched by the compiler with function-relative integer targets.
        // Convert to absolute PC (same as jump handling) so Break/Continue execution
        // can use instr.arg directly.
        "break" => {
            let func_start = symbols.functions.get(current_func).copied().map(|(s,_,_)| s).unwrap_or(0);
            let target = instr.args.get("target").and_then(|v| v.as_u64()).unwrap_or(0);
            let absolute_pc = func_start + target as usize;
            Ok(FastInstr::new(FastOp::Break, absolute_pc as u64, 0))
        }
        "continue" => {
            let func_start = symbols.functions.get(current_func).copied().map(|(s,_,_)| s).unwrap_or(0);
            let target = instr.args.get("target").and_then(|v| v.as_u64()).unwrap_or(0);
            let absolute_pc = func_start + target as usize;
            Ok(FastInstr::new(FastOp::Continue, absolute_pc as u64, 0))
        }

        // Type operations
        "type_of" => Ok(FastInstr::simple(FastOp::TypeOf)),
        "cast" => {
            let type_name = instr
                .args
                .get("type")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("cast type".into()))?;
            let idx = symbols.intern_string(type_name);
            Ok(FastInstr::new(FastOp::Cast, idx as u64, 0))
        }

        // Array aliases (map to existing ops)
        "arr_get" => Ok(FastInstr::simple(FastOp::Index)),
        "arr_set" => {
            // ArrSet: array, index, value -> array (handled as special in VM)
            // For now, we don't have a dedicated SetIndex; this needs VM support
            Ok(FastInstr::simple(FastOp::ArrSet))
        }
        "arr_len" => Ok(FastInstr::simple(FastOp::Len)),
        "arr_push" => Ok(FastInstr::simple(FastOp::ArrayPush)),
        "arr_pop" => Ok(FastInstr::simple(FastOp::ArrayPop)),

        // Arithmetic
        "add" => Ok(FastInstr::simple(FastOp::Add)),
        "sub" => Ok(FastInstr::simple(FastOp::Sub)),
        "mul" => Ok(FastInstr::simple(FastOp::Mul)),
        "div" => Ok(FastInstr::simple(FastOp::Div)),
        "mod" => Ok(FastInstr::simple(FastOp::Mod)),
        "neg" => Ok(FastInstr::simple(FastOp::Neg)),

        // Comparison
        "eq" => Ok(FastInstr::simple(FastOp::Eq)),
        "ne" => Ok(FastInstr::simple(FastOp::Ne)),
        "lt" => Ok(FastInstr::simple(FastOp::Lt)),
        "le" => Ok(FastInstr::simple(FastOp::Le)),
        "gt" => Ok(FastInstr::simple(FastOp::Gt)),
        "ge" => Ok(FastInstr::simple(FastOp::Ge)),

        // Logical
        "and" => Ok(FastInstr::simple(FastOp::And)),
        "or" => Ok(FastInstr::simple(FastOp::Or)),
        "not" => Ok(FastInstr::simple(FastOp::Not)),

        // Structured data
        "make_list" | "list" => {
            let count = instr
                .args
                .get("count")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            Ok(FastInstr::new(FastOp::MakeList, count, 0))
        }

        "make_map" | "map" => {
            let count = instr
                .args
                .get("count")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            Ok(FastInstr::new(FastOp::MakeMap, count, 0))
        }

        "new_array" => {
            let size = instr
                .args
                .get("size")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            Ok(FastInstr::new(FastOp::NewArray, size, 0))
        }
        "new_tuple" => {
            let size = instr.args.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            Ok(FastInstr::new(FastOp::NewTuple, size, 0))
        }
        "new_list" => {
            let size = instr.args.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            Ok(FastInstr::new(FastOp::NewList, size, 0))
        }
        "new_vector" => {
            let size = instr.args.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            Ok(FastInstr::new(FastOp::NewVector, size, 0))
        }
        "new_set" => {
            let size = instr.args.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            Ok(FastInstr::new(FastOp::NewSet, size, 0))
        }

        "index" | "get_index" => Ok(FastInstr::simple(FastOp::Index)),
        "len" => Ok(FastInstr::simple(FastOp::Len)),
        "make_range" => Ok(FastInstr::simple(FastOp::MakeRange)),
        "array_pop" => Ok(FastInstr::simple(FastOp::ArrayPop)),
        "array_push" => Ok(FastInstr::simple(FastOp::ArrayPush)),
        "tuple_push" => Ok(FastInstr::simple(FastOp::TuplePush)),
        "list_push" => Ok(FastInstr::simple(FastOp::ListPush)),
        "vector_push" => Ok(FastInstr::simple(FastOp::VectorPush)),
        "set_push" => Ok(FastInstr::simple(FastOp::SetPush)),
        "map_keys" => Ok(FastInstr::simple(FastOp::MapKeys)),

        "new_obj" => Ok(FastInstr::simple(FastOp::NewObj)),
        "new_struct" => {
            let name = instr
                .args
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("Anonymous");
            let idx = symbols.intern_string(name);
            Ok(FastInstr::new(FastOp::NewStruct, idx as u64, 0))
        }
        "get_field" => {
            let name = instr
                .args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("get_field name".into()))?;
            let idx = symbols.intern_string(name);
            Ok(FastInstr::new(FastOp::GetField, idx as u64, 0))
        }
        "set_field" => {
            let name = instr
                .args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("set_field name".into()))?;
            let idx = symbols.intern_string(name);
            Ok(FastInstr::new(FastOp::SetField, idx as u64, 0))
        }

        // VM control
        // issue #161: `yield` without a `spawn` is a cooperative-yield no-op
        // (no other task to hand control to), so it lowers to nothing rather
        // than a refusal — matching the scheduler and portable VM, where a lone
        // `yield` continues immediately. `spawn` is refused up front.
        "yield" => Ok(FastInstr::simple(FastOp::Nop)),
        "halt" => Ok(FastInstr::simple(FastOp::Halt)),
        "nop" | "label" => Ok(FastInstr::simple(FastOp::Nop)),
        "gc" => Ok(FastInstr::simple(FastOp::Gc)),
        "spawn" => Ok(FastInstr::simple(FastOp::Spawn)),
        "restart" => Ok(FastInstr::simple(FastOp::Restart)),
        "watchdog" => Ok(FastInstr::simple(FastOp::Watchdog)),

        // Exception
        "throw" => Ok(FastInstr::simple(FastOp::Throw)),
        "exit_try" => Ok(FastInstr::simple(FastOp::ExitTry)),
        "enter_try" => {
            let target = instr
                .args
                .get("target")
                .and_then(|v| v.as_u64())
                .map(|v| v as usize);

            if let Some(t) = target {
                // Integer target: relative to function body start (same as jump).
                let func_start = symbols.functions.get(current_func).copied().map(|(s,_,_)| s).unwrap_or(0);
                let absolute_pc = func_start + t;
                Ok(FastInstr::new(FastOp::EnterTry, absolute_pc as u64, 0))
            } else {
                // Try as string label
                let target_str = instr
                    .args
                    .get("target")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| LowerError::MissingArgument("enter_try target".into()))?;
                let label = format!("{}:{}", current_func, target_str);
                if let Some(&target_pc) = labels.get(&label) {
                    Ok(FastInstr::new(FastOp::EnterTry, target_pc as u64, 0))
                } else {
                    pending_jumps.push((pc, label));
                    Ok(FastInstr::new(FastOp::EnterTry, 0, 0))
                }
            }
        }

        "await" => Ok(FastInstr::simple(FastOp::Await)),

        // String
        "str_contains" => Ok(FastInstr::simple(FastOp::StrContains)),
        "str_starts_with" => Ok(FastInstr::simple(FastOp::StrStartsWith)),
        "str_ends_with" => Ok(FastInstr::simple(FastOp::StrEndsWith)),
        "str_to_upper" => Ok(FastInstr::simple(FastOp::StrToUpper)),
        "str_to_lower" => Ok(FastInstr::simple(FastOp::StrToLower)),
        "str_trim" => Ok(FastInstr::simple(FastOp::StrTrim)),
        "math_pow" => Ok(FastInstr::simple(FastOp::MathPow)),
        "math_sqrt" => Ok(FastInstr::simple(FastOp::MathSqrt)),
        "math_abs" => Ok(FastInstr::simple(FastOp::MathAbs)),
        "math_round" => Ok(FastInstr::simple(FastOp::MathRound)),
        "math_floor" => Ok(FastInstr::simple(FastOp::MathFloor)),
        "math_ceil" => Ok(FastInstr::simple(FastOp::MathCeil)),
        "str_split" => Ok(FastInstr::simple(FastOp::StrSplit)),
        "str_replace" => Ok(FastInstr::simple(FastOp::StrReplace)),
        "str_join" => Ok(FastInstr::simple(FastOp::StrJoin)),

        "call_member" => {
            let name = instr
                .args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| LowerError::MissingArgument("call_member name".into()))?;
            let argc = instr
                .args
                .get("argc")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            if crate::receiver_builtins::is_array_member(name) {
                let s_idx = symbols.intern_string(name);
                Ok(FastInstr::new(FastOp::CallArrayMember, s_idx as u64, argc))
            } else {
                Err(LowerError::UnknownOpcode("call_member".to_string()))
            }
        }

        other => Err(LowerError::UnknownOpcode(other.to_string())),
    }
}

/// Helper for lowering jump instructions that accept either integer or string label targets
fn lower_jump(
    instr: &Instruction,
    current_func: &str,
    labels: &HashMap<String, usize>,
    pending_jumps: &mut Vec<(usize, String)>,
    pc: usize,
    op: FastOp,
    func_start_pc: usize,
) -> Result<FastInstr, LowerError> {
    let target_val = instr
        .args
        .get("target")
        .ok_or_else(|| LowerError::MissingArgument(format!("{:?} target", op)))?;

    // Integer target: relative to the function body's start PC.
    // The compiler emits instruction indices within the function body (e.g. `loop_end`).
    // We must convert to absolute PC by adding the function's start position.
    if let Some(n) = target_val.as_u64() {
        let absolute_pc = func_start_pc + n as usize;
        return Ok(FastInstr::new(op, absolute_pc as u64, 0));
    }

    // String target: label name to resolve
    let target_str = target_val.as_str().ok_or_else(|| {
        LowerError::MissingArgument(format!("{:?} target (not int or string)", op))
    })?;
    let label = format!("{}:{}", current_func, target_str);
    if let Some(&target_pc) = labels.get(&label) {
        Ok(FastInstr::new(op, target_pc as u64, 0))
    } else {
        pending_jumps.push((pc, label));
        Ok(FastInstr::new(op, 0, 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_symbol_interning() {
        let mut symbols = SymbolTables::new();
        let idx1 = symbols.intern_string("hello");
        let idx2 = symbols.intern_string("world");
        let idx3 = symbols.intern_string("hello"); // duplicate

        assert_eq!(idx1, 0);
        assert_eq!(idx2, 1);
        assert_eq!(idx3, 0); // same as first
        assert_eq!(symbols.strings.len(), 2);
    }

    #[test]
    fn test_local_slots() {
        let mut symbols = SymbolTables::new();
        let idx1 = symbols.get_or_create_local("x");
        let idx2 = symbols.get_or_create_local("y");
        let idx3 = symbols.get_or_create_local("x"); // duplicate

        assert_eq!(idx1, 0);
        assert_eq!(idx2, 1);
        assert_eq!(idx3, 0);
    }

    #[test]
    fn test_lower_bytecode_simple_program() {
        use crate::bytecode::{Manifest, Program};
        // Build a simple bytecode program: PUSH 42; HALT
        let mut code = Vec::new();
        code.push(crate::bytecode::PUSH);
        code.extend_from_slice(&42i64.to_be_bytes());
        code.push(crate::bytecode::HALT);

        let program = Program::new(code, vec![], Manifest::default());
        let lowered = lower_bytecode_program(&program).expect("lower bytecode");
        assert_eq!(lowered.instructions.len(), 2);
        assert_eq!(lowered.instructions[0].op, FastOp::PushInt);
        assert_eq!(lowered.instructions[0].arg, 42);
        assert_eq!(lowered.instructions[1].op, FastOp::Halt);
        assert_eq!(lowered.entry_point, 0);
    }

    #[test]
    fn test_lower_bytecode_basic_ops() {
        use crate::bytecode::{Manifest, Program};
        // PUSH_STR "hello" → CAP_CALL "io.print" 1 → HALT
        let mut code = Vec::new();
        code.push(crate::bytecode::PUSH_STR);
        code.extend_from_slice(&0u16.to_be_bytes()); // consts[0] = "hello"
        code.push(crate::bytecode::CAP_CALL);
        code.extend_from_slice(&1u16.to_be_bytes()); // consts[1] = "io.print"
        code.push(1u8); // argc = 1
        code.push(crate::bytecode::HALT);

        let program = Program::new(
            code,
            vec!["hello".into(), "io.print".into()],
            Manifest::default(),
        );
        let lowered = lower_bytecode_program(&program).expect("lower bytecode");
        assert!(lowered.instructions.len() >= 2);
        assert_eq!(lowered.instructions[0].op, FastOp::PushStr);
        assert_eq!(lowered.instructions[1].op, FastOp::CapCall);
        // "hello" was interned first (PUSH_STR), so strings[0] = "hello"
        assert_eq!(lowered.symbols.get_string(0), Some("hello"));
        // "io.print" is registered as a capability via CAP_CALL
        assert_eq!(lowered.symbols.capabilities.get("io.print"), Some(&0));
    }
}
