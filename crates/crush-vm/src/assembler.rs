//! CASM text assembler and disassembler.
//!
//! Text format:
//!   ; or # start line comments
//!   label:              jump target label
//!   .cap NAME [NAME…]   capability the program declares (its manifest
//!                       permissions; the disassembler writes one per
//!                       permission, so a disassembly runs as compiled, #365)
//!   .func NAME          function entry point directive
//!   PUSH 42             integer operand
//!   PUSH_STR "hello"    string operand (double-quoted, Rust `{:?}` escapes)
//!   JMP loop            jump to a label
//!   CAP_CALL "io.print" 1    capability call
//!   HALT
//!
//! Two-pass: pass 1 builds the label/function offset table; pass 2 emits code.

use std::collections::HashMap;

use crate::bytecode::{Manifest, OperandKind, Program, instruction_size, operand_kind};

#[derive(Debug, thiserror::Error)]
#[error("line {line}: {msg}")]
pub struct AssemblyError {
    pub line: usize,
    pub msg: String,
}

impl AssemblyError {
    fn new(line: usize, msg: impl Into<String>) -> Self {
        Self {
            line,
            msg: msg.into(),
        }
    }
}

struct Parsed {
    op: String,
    opcode: u8,
    args: Vec<String>,
    line: usize,
}

pub fn assemble(
    source: &str,
    permissions: Option<&[&str]>,
    name: Option<&str>,
) -> Result<Program, AssemblyError> {
    let mut parsed: Vec<Parsed> = Vec::new();
    let mut labels: HashMap<String, usize> = HashMap::new();
    let mut functions: HashMap<String, usize> = HashMap::new();
    // `.func name arity` (COSM K1.4): the function's recorded arity.
    let mut arities: HashMap<String, u8> = HashMap::new();
    let mut entry_name: Option<String> = None;
    // `.cap NAME` (#365): capabilities declared in the text itself.
    let mut header_caps: Vec<String> = Vec::new();
    let mut consts: Vec<String> = Vec::new();
    let mut const_index: HashMap<String, usize> = HashMap::new();
    let mut offset: usize = 0;

    let intern =
        |s: String, consts: &mut Vec<String>, const_index: &mut HashMap<String, usize>| -> usize {
            if let Some(&i) = const_index.get(&s) {
                return i;
            }
            let i = consts.len();
            const_index.insert(s.clone(), i);
            consts.push(s);
            i
        };

    // COSM K1.3 (CRUSH-zorro-42): `.cosm <json>` carries the kind table
    // (what the disassembler prints), so a disassembly reassembles without
    // losing it.
    let mut cosm: Option<crush_cosm::CosmModule> = None;

    // Pass 1: compute label byte offsets.
    for (raw_line, raw) in source.lines().enumerate() {
        let lineno = raw_line + 1;
        // Before comment stripping: the JSON's strings may hold `;` or `#`.
        if let Some(json) = raw
            .trim_start()
            .strip_prefix(".cosm")
            .filter(|r| r.starts_with(char::is_whitespace))
        {
            if cosm.is_some() {
                return Err(AssemblyError::new(lineno, "duplicate .cosm kind table"));
            }
            let module = crush_cosm::CosmModule::from_json(json.trim()).map_err(|e| {
                AssemblyError::new(lineno, format!("malformed .cosm kind table: {e}"))
            })?;
            cosm = Some(module);
            continue;
        }
        let mut line = strip_comment(raw).trim().to_string();
        if line.is_empty() {
            continue;
        }

        // Strip label prefixes.
        while let Some(rest) = strip_label(&line) {
            let colon = line.find(':').unwrap();
            let label = line[..colon].to_string();
            if labels.contains_key(&label) {
                return Err(AssemblyError::new(
                    lineno,
                    format!("duplicate label {label:?}"),
                ));
            }
            labels.insert(label, offset);
            line = rest.trim().to_string();
        }
        if line.is_empty() {
            continue;
        }

        if line.starts_with('.') {
            let toks = split_tokens(&line);
            match toks[0].as_str() {
                ".cap" => {
                    if toks.len() < 2 {
                        return Err(AssemblyError::new(lineno, ".cap needs a capability name"));
                    }
                    for cap in &toks[1..] {
                        let cap = cap.trim_matches('"');
                        if cap.is_empty() || cap.chars().any(char::is_whitespace) {
                            return Err(AssemblyError::new(
                                lineno,
                                format!("invalid capability name {cap:?}"),
                            ));
                        }
                        if !header_caps.iter().any(|c| c == cap) {
                            header_caps.push(cap.to_string());
                        }
                    }
                }
                ".func" => {
                    if toks.len() != 2 && toks.len() != 3 {
                        return Err(AssemblyError::new(
                            lineno,
                            ".func needs a name (and optionally its arity)",
                        ));
                    }
                    if let Some(a) = toks.get(2) {
                        let n = parse_int(a, lineno)?;
                        let n = u8::try_from(n).map_err(|_| {
                            AssemblyError::new(lineno, format!("arity out of range: {n}"))
                        })?;
                        arities.insert(toks[1].clone(), n);
                    }
                    let fname = toks[1].clone();
                    if !is_valid_ident(&fname) {
                        return Err(AssemblyError::new(
                            lineno,
                            format!("invalid function name {fname:?}"),
                        ));
                    }
                    if functions.contains_key(&fname) {
                        return Err(AssemblyError::new(
                            lineno,
                            format!("duplicate function {fname:?}"),
                        ));
                    }
                    functions.insert(fname.clone(), offset);
                    // Prefer 'main' as entry point, otherwise use first function
                    if entry_name.is_none() || fname == "main" {
                        entry_name = Some(fname);
                    }
                }
                d => {
                    return Err(AssemblyError::new(
                        lineno,
                        format!("unknown directive {d:?}"),
                    ));
                }
            }
            continue;
        }

        let toks = split_tokens(&line);
        let op = toks[0].to_uppercase();
        let opcode = opcode_for(&op)
            .ok_or_else(|| AssemblyError::new(lineno, format!("unknown opcode {:?}", toks[0])))?;
        let isize = instruction_size(opcode).unwrap();
        parsed.push(Parsed {
            op,
            opcode,
            args: toks[1..].to_vec(),
            line: lineno,
        });
        offset += isize;
    }

    // Pass 2: emit code.
    let mut code: Vec<u8> = Vec::new();
    let mut source_map: Vec<(usize, usize)> = Vec::new();
    for p in &parsed {
        source_map.push((p.line, code.len()));
        code.push(p.opcode);
        let kind = operand_kind(p.opcode).unwrap();
        match kind {
            OperandKind::None => {
                if !p.args.is_empty() {
                    return Err(AssemblyError::new(
                        p.line,
                        format!("{} takes no operand", p.op),
                    ));
                }
            }
            OperandKind::I64 => {
                let (v,) = require_args(&p.args, 1, &p.op, p.line)?;
                let i = parse_int(v, p.line)?;
                code.extend_from_slice(&i.to_be_bytes());
            }
            OperandKind::F64 => {
                let (v,) = require_args(&p.args, 1, &p.op, p.line)?;
                let f: f64 = v
                    .parse()
                    .map_err(|_| AssemblyError::new(p.line, format!("invalid float {v:?}")))?;
                code.extend_from_slice(&f.to_be_bytes());
            }
            OperandKind::Str => {
                let (v,) = require_args(&p.args, 1, &p.op, p.line)?;
                let s = parse_string(v, p.line)?;
                let idx = intern(s, &mut consts, &mut const_index);
                code.extend_from_slice(&(idx as u16).to_be_bytes());
            }
            OperandKind::Slot | OperandKind::Count => {
                let (v,) = require_args(&p.args, 1, &p.op, p.line)?;
                let val = parse_int(v, p.line)?;
                if !(0..=0xFFFF).contains(&val) {
                    return Err(AssemblyError::new(
                        p.line,
                        format!("operand out of range: {val}"),
                    ));
                }
                code.extend_from_slice(&(val as u16).to_be_bytes());
            }
            OperandKind::Addr => {
                let (v,) = require_args(&p.args, 1, &p.op, p.line)?;
                let target = labels
                    .get(v)
                    .copied()
                    .ok_or_else(|| AssemblyError::new(p.line, format!("unknown label {v:?}")))?;
                code.extend_from_slice(&(target as u32).to_be_bytes());
            }
            OperandKind::Cap | OperandKind::Member => {
                if p.args.len() != 2 {
                    return Err(AssemblyError::new(
                        p.line,
                        format!("{} needs <\"name\"> <argc>", p.op),
                    ));
                }
                let cap = parse_string(&p.args[0], p.line)?;
                let argc_val = parse_int(&p.args[1], p.line)?;
                if !(0..=255).contains(&argc_val) {
                    return Err(AssemblyError::new(
                        p.line,
                        format!("argc out of range: {argc_val}"),
                    ));
                }
                let idx = intern(cap, &mut consts, &mut const_index);
                code.extend_from_slice(&(idx as u16).to_be_bytes());
                code.push(argc_val as u8);
            }
            OperandKind::Func => {
                let (v,) = require_args(&p.args, 1, &p.op, p.line)?;
                if !functions.contains_key(v) {
                    return Err(AssemblyError::new(
                        p.line,
                        format!("call to unknown function {v:?}"),
                    ));
                }
                let idx = intern(v.to_string(), &mut consts, &mut const_index);
                code.extend_from_slice(&(idx as u16).to_be_bytes());
            }
            OperandKind::Closure => {
                if p.args.len() != 3 {
                    return Err(AssemblyError::new(
                        p.line,
                        "MAKE_CLOSURE needs <function> <arity> <captured>",
                    ));
                }
                let v = p.args[0].as_str();
                if !functions.contains_key(v) {
                    return Err(AssemblyError::new(
                        p.line,
                        format!("closure over unknown function {v:?}"),
                    ));
                }
                let byte = |s: &str, what: &str| -> Result<u8, AssemblyError> {
                    let n = parse_int(s, p.line)?;
                    u8::try_from(n).map_err(|_| {
                        AssemblyError::new(p.line, format!("{what} out of range: {n}"))
                    })
                };
                let (arity, ncap) = (
                    byte(&p.args[1], "arity")?,
                    byte(&p.args[2], "captured count")?,
                );
                let idx = intern(v.to_string(), &mut consts, &mut const_index);
                code.extend_from_slice(&(idx as u16).to_be_bytes());
                code.push(arity);
                code.push(ncap);
            }
        }
    }

    // The text's own `.cap` header, then the caller's grants (`--cap`).
    let mut all_permissions = header_caps;
    for cap in permissions.unwrap_or_default() {
        if !all_permissions.iter().any(|c| c == cap) {
            all_permissions.push(cap.to_string());
        }
    }
    let mut manifest = Manifest {
        runtime: "casm-v0".to_string(),
        permissions: all_permissions,
        name: name.map(str::to_string),
        ..Default::default()
    };
    if !functions.is_empty() {
        manifest.runtime = "casm-v1".to_string();
        manifest.functions = functions
            .iter()
            .map(|(k, &v)| {
                (
                    k.clone(),
                    crate::bytecode::FunctionEntry {
                        entry: v,
                        arity: arities.get(k).copied(),
                    },
                )
            })
            .collect();
        manifest.entry = entry_name;
    }

    let mut program = Program::with_source_map(code, consts, manifest, source_map);
    program.cosm = cosm;
    Ok(program)
}

/// The disassembly's kind-table header: a readable summary as comments, then
/// the `.cosm` directive that [`assemble`] reads back.
fn disassemble_kind_table(module: &crush_cosm::CosmModule, lines: &mut Vec<String>) {
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    lines.push(format!(
        "; kind table (COSM): {}, {}",
        plural(module.kinds.len(), "Kind", "Kinds"),
        plural(module.interfaces.len(), "interface", "interfaces"),
    ));
    for k in &module.kinds {
        let fields: Vec<&str> = k
            .declared_fields()
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        let members: Vec<&str> = k.members.iter().map(|m| m.name.as_str()).collect();
        lines.push(format!(
            ";   kind {} ({}): fields [{}], members [{}]",
            k.name,
            k.home_lang,
            fields.join(", "),
            members.join(", ")
        ));
    }
    for i in &module.interfaces {
        let members: Vec<&str> = i.members.iter().map(|m| m.name.as_str()).collect();
        lines.push(format!(
            ";   interface {} ({}): [{}]",
            i.name,
            i.home_lang,
            members.join(", ")
        ));
    }
    if !module.fn_packages.is_empty() {
        lines.push(format!(
            ";   functions outside the root package: {}",
            module.fn_packages.len()
        ));
    }
    lines.push(format!(".cosm {}", module.to_json()));
}

pub fn disassemble(program: &Program) -> String {
    use crate::bytecode::*;

    let code = &program.code;
    let mut lines: Vec<String> = Vec::new();
    if let Some(module) = program.cosm_section() {
        disassemble_kind_table(module, &mut lines);
    }
    // The manifest's permissions travel with the text as `.cap` lines, which
    // `assemble` reads back, so a disassembly of a program that prints still
    // runs (#365).
    if !program.manifest.permissions.is_empty() {
        lines.push("; capabilities (manifest permissions)".to_string());
        for cap in &program.manifest.permissions {
            lines.push(format!(".cap {cap}"));
        }
    }

    // Collect jump targets and function offsets for label placement.
    let mut jump_targets: std::collections::BTreeSet<usize> = Default::default();
    let func_at: HashMap<usize, (&str, Option<u8>)> = program
        .manifest
        .functions
        .iter()
        .map(|(k, v)| (v.entry, (k.as_str(), v.arity)))
        .collect();
    let mut scan = 0usize;
    while scan < code.len() {
        let op = code[scan];
        if let Some(kind) = operand_kind(op) {
            if kind == OperandKind::Addr {
                let t = u32::from_be_bytes(code[scan + 1..scan + 5].try_into().unwrap()) as usize;
                jump_targets.insert(t);
            }
            scan += 1 + kind.byte_width();
        } else {
            break;
        }
    }

    let name_of: HashMap<u8, &str> = [
        (NOP, "NOP"),
        (PUSH, "PUSH"),
        (PUSH_STR, "PUSH_STR"),
        (POP, "POP"),
        (DUP, "DUP"),
        (SWAP, "SWAP"),
        (ROT, "ROT"),
        (PICK, "PICK"),
        (ROLL, "ROLL"),
        (PUSH_F64, "PUSH_F64"),
        (PUSH_NULL, "PUSH_NULL"),
        (PUSH_BOOL, "PUSH_BOOL"),
        (ADD, "ADD"),
        (SUB, "SUB"),
        (MUL, "MUL"),
        (DIV, "DIV"),
        (MOD, "MOD"),
        (NEG, "NEG"),
        (TYPEOF, "TYPEOF"),
        (CAST, "CAST"),
        (EQ, "EQ"),
        (LT, "LT"),
        (GT, "GT"),
        (NOT, "NOT"),
        (NE, "NE"),
        (LE, "LE"),
        (GE, "GE"),
        (AND, "AND"),
        (OR, "OR"),
        (BITAND, "BITAND"),
        (BITOR, "BITOR"),
        (BITXOR, "BITXOR"),
        (BITNOT, "BITNOT"),
        (SHL, "SHL"),
        (SHR, "SHR"),
        (LOAD, "LOAD"),
        (STORE, "STORE"),
        (JMP, "JMP"),
        (JZ, "JZ"),
        (JNZ, "JNZ"),
        (PRINT, "PRINT"),
        (CAP_CALL, "CAP_CALL"),
        (CALL, "CALL"),
        (MAKE_CLOSURE, "MAKE_CLOSURE"),
        (CALL_VALUE, "CALL_VALUE"),
        (CELL_NEW, "CELL_NEW"),
        (CELL_GET, "CELL_GET"),
        (CELL_SET, "CELL_SET"),
        (CALL_VALUE_APPLY, "CALL_VALUE_APPLY"),
        (RET, "RET"),
        (ENTER_TRY, "ENTER_TRY"),
        (EXIT_TRY, "EXIT_TRY"),
        (THROW, "THROW"),
        (SPAWN, "SPAWN"),
        (YIELD, "YIELD"),
        (AWAIT, "AWAIT"),
        // #176: runtime scope frames.
        (SCOPE_BEGIN, "SCOPE_BEGIN"),
        (SCOPE_END, "SCOPE_END"),
        (SCOPE_DRAIN, "SCOPE_DRAIN"),
        (STR_CONTAINS, "STR_CONTAINS"),
        (STR_SPLIT, "STR_SPLIT"),
        (STR_REPLACE, "STR_REPLACE"),
        (STR_JOIN, "STR_JOIN"),
        (MAKE_RANGE, "MAKE_RANGE"),
        (EXEC_LANG, "EXEC_LANG"),
        (AI_QUERY, "AI_QUERY"),
        (AI_SYNTHESIZE, "AI_SYNTHESIZE"),
        (AI_AGENT_DELEGATION, "AI_AGENT_DELEGATION"),
        (AI_SEMANTIC_MATCH, "AI_SEMANTIC_MATCH"),
        (AI_LEARNING_LOOP, "AI_LEARNING_LOOP"),
        (AI_CONTEXT_AWARE, "AI_CONTEXT_AWARE"),
        (AI_TOOLCHAIN, "AI_TOOLCHAIN"),
        (AI_GOAL_DECLARATION, "AI_GOAL_DECLARATION"),
        (AI_PROGRESS_UPDATE, "AI_PROGRESS_UPDATE"),
        (AI_KNOWLEDGE_SHARING, "AI_KNOWLEDGE_SHARING"),
        (MATH_POW, "MATH_POW"),
        (MATH_SQRT, "MATH_SQRT"),
        (MATH_ABS, "MATH_ABS"),
        (MATH_ROUND, "MATH_ROUND"),
        (MATH_FLOOR, "MATH_FLOOR"),
        (MATH_CEIL, "MATH_CEIL"),
        (VEC_ADD, "VEC_ADD"),
        (VEC_DOT, "VEC_DOT"),
        (MAT_MUL, "MAT_MUL"),
        (STR_STARTS_WITH, "STR_STARTS_WITH"),
        (STR_ENDS_WITH, "STR_ENDS_WITH"),
        (STR_TO_UPPER, "STR_TO_UPPER"),
        (STR_TO_LOWER, "STR_TO_LOWER"),
        (STR_TRIM, "STR_TRIM"),
        (NEW_OBJ, "NEW_OBJ"),
        (SET_FIELD, "SET_FIELD"),
        (GET_FIELD, "GET_FIELD"),
        (NEW_ARRAY, "NEW_ARRAY"),
        (ARR_GET, "ARR_GET"),
        (ARR_SET, "ARR_SET"),
        (ARR_LEN, "ARR_LEN"),
        (ARR_PUSH, "ARR_PUSH"),
        (ARR_POP, "ARR_POP"),
        (NEW_TUPLE, "NEW_TUPLE"),
        (TUPLE_PUSH, "TUPLE_PUSH"),
        (NEW_LIST, "NEW_LIST"),
        (LIST_PUSH, "LIST_PUSH"),
        (NEW_VECTOR, "NEW_VECTOR"),
        (VECTOR_PUSH, "VECTOR_PUSH"),
        (NEW_SET, "NEW_SET"),
        (SET_PUSH, "SET_PUSH"),
        (MAP_KEYS, "MAP_KEYS"),
        (GET_MEMBER, "GET_MEMBER"),
        (SET_MEMBER, "SET_MEMBER"),
        (HAS_MEMBER, "HAS_MEMBER"),
        (DEL_MEMBER, "DEL_MEMBER"),
        (CALL_MEMBER, "CALL_MEMBER"),
        (CONSTRUCT, "CONSTRUCT"),
        (GET_SLOT, "GET_SLOT"),
        (SET_SLOT, "SET_SLOT"),
        (IS_KIND, "IS_KIND"),
        (COPY, "COPY"),
        (NEW_RECORD, "NEW_RECORD"),
        (LOAD_KIND, "LOAD_KIND"),
        (HALT, "HALT"),
    ]
    .iter()
    .copied()
    .collect();

    let mut ip = 0usize;
    while ip < code.len() {
        match func_at.get(&ip) {
            Some((fname, Some(arity))) => lines.push(format!(".func {fname} {arity}")),
            Some((fname, None)) => lines.push(format!(".func {fname}")),
            None => {}
        }
        if jump_targets.contains(&ip) {
            lines.push(format!("L{ip}:"));
        }
        let opcode = code[ip];
        let op_name = name_of.get(&opcode).copied().unwrap_or("<unknown>");
        let kind = match operand_kind(opcode) {
            Some(k) => k,
            None => {
                lines.push(format!("    {op_name}"));
                ip += 1;
                continue;
            }
        };
        let line = match kind {
            OperandKind::None => format!("    {op_name}"),
            OperandKind::I64 => {
                let v = i64::from_be_bytes(code[ip + 1..ip + 9].try_into().unwrap());
                format!("    {op_name} {v}")
            }
            OperandKind::F64 => {
                let v = f64::from_be_bytes(code[ip + 1..ip + 9].try_into().unwrap());
                format!("    {op_name} {v:?}")
            }
            OperandKind::Str => {
                let idx = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
                let s = program.consts.get(idx).map(|s| s.as_str()).unwrap_or("?");
                format!("    {op_name} {s:?}")
            }
            OperandKind::Slot | OperandKind::Count => {
                let v = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap());
                format!("    {op_name} {v}")
            }
            OperandKind::Addr => {
                let t = u32::from_be_bytes(code[ip + 1..ip + 5].try_into().unwrap());
                format!("    {op_name} L{t}")
            }
            OperandKind::Cap | OperandKind::Member => {
                let idx = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
                let argc = code[ip + 3];
                let cap = program.consts.get(idx).map(|s| s.as_str()).unwrap_or("?");
                format!("    {op_name} {cap:?} {argc}")
            }
            OperandKind::Func => {
                let idx = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
                let fname = program.consts.get(idx).map(|s| s.as_str()).unwrap_or("?");
                format!("    {op_name} {fname}")
            }
            OperandKind::Closure => {
                let idx = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
                let fname = program.consts.get(idx).map(|s| s.as_str()).unwrap_or("?");
                format!("    {op_name} {fname} {} {}", code[ip + 3], code[ip + 4])
            }
        };
        lines.push(line);
        ip += 1 + kind.byte_width();
    }
    lines.join("\n")
}

// ── helpers ─────────────────────────────────────────────────────────────────

fn opcode_for(name: &str) -> Option<u8> {
    use crate::bytecode::*;
    match name {
        "NOP" => Some(NOP),
        "PUSH" => Some(PUSH),
        "PUSH_STR" => Some(PUSH_STR),
        "POP" => Some(POP),
        "DUP" => Some(DUP),
        "SWAP" => Some(SWAP),
        "ROT" => Some(ROT),
        "PICK" => Some(PICK),
        "ROLL" => Some(ROLL),
        "PUSH_F64" => Some(PUSH_F64),
        "PUSH_NULL" => Some(PUSH_NULL),
        "PUSH_BOOL" => Some(PUSH_BOOL),
        "ADD" => Some(ADD),
        "SUB" => Some(SUB),
        "MUL" => Some(MUL),
        "DIV" => Some(DIV),
        "MOD" => Some(MOD),
        "NEG" => Some(NEG),
        "TYPEOF" => Some(TYPEOF),
        "CAST" => Some(CAST),
        "EQ" => Some(EQ),
        "LT" => Some(LT),
        "GT" => Some(GT),
        "NOT" => Some(NOT),
        "NE" => Some(NE),
        "LE" => Some(LE),
        "GE" => Some(GE),
        "AND" => Some(AND),
        "OR" => Some(OR),
        "BITAND" => Some(BITAND),
        "BITOR" => Some(BITOR),
        "BITXOR" => Some(BITXOR),
        "BITNOT" => Some(BITNOT),
        "SHL" => Some(SHL),
        "SHR" => Some(SHR),
        "LOAD" => Some(LOAD),
        "STORE" => Some(STORE),
        "JMP" => Some(JMP),
        "JZ" => Some(JZ),
        "JNZ" => Some(JNZ),
        "PRINT" => Some(PRINT),
        "CAP_CALL" => Some(CAP_CALL),
        "CALL" => Some(CALL),
        "MAKE_CLOSURE" => Some(MAKE_CLOSURE),
        "CALL_VALUE" => Some(CALL_VALUE),
        "CELL_NEW" => Some(CELL_NEW),
        "CELL_GET" => Some(CELL_GET),
        "CELL_SET" => Some(CELL_SET),
        "CALL_VALUE_APPLY" => Some(CALL_VALUE_APPLY),
        "RET" => Some(RET),
        "EXEC_LANG" => Some(EXEC_LANG),
        "ENTER_TRY" => Some(ENTER_TRY),
        "EXIT_TRY" => Some(EXIT_TRY),
        "THROW" => Some(THROW),
        "STR_CONTAINS" => Some(STR_CONTAINS),
        "STR_SPLIT" => Some(STR_SPLIT),
        "STR_REPLACE" => Some(STR_REPLACE),
        "STR_JOIN" => Some(STR_JOIN),
        "MAKE_RANGE" => Some(MAKE_RANGE),
        "NEW_OBJ" => Some(NEW_OBJ),
        "SET_FIELD" => Some(SET_FIELD),
        "GET_FIELD" => Some(GET_FIELD),
        "NEW_ARRAY" => Some(NEW_ARRAY),
        "ARR_GET" => Some(ARR_GET),
        "ARR_SET" => Some(ARR_SET),
        "ARR_LEN" => Some(ARR_LEN),
        "ARR_PUSH" => Some(ARR_PUSH),
        "ARR_POP" => Some(ARR_POP),
        "NEW_TUPLE" => Some(NEW_TUPLE),
        "TUPLE_PUSH" => Some(TUPLE_PUSH),
        "NEW_LIST" => Some(NEW_LIST),
        "LIST_PUSH" => Some(LIST_PUSH),
        "NEW_VECTOR" => Some(NEW_VECTOR),
        "VECTOR_PUSH" => Some(VECTOR_PUSH),
        "NEW_SET" => Some(NEW_SET),
        "SET_PUSH" => Some(SET_PUSH),
        "MAP_KEYS" => Some(MAP_KEYS),
        "SPAWN" => Some(SPAWN),
        "YIELD" => Some(YIELD),
        "AWAIT" => Some(AWAIT),
        // #176: runtime scope frames.
        "SCOPE_BEGIN" => Some(SCOPE_BEGIN),
        "SCOPE_END" => Some(SCOPE_END),
        "SCOPE_DRAIN" => Some(SCOPE_DRAIN),
        "AI_QUERY" => Some(AI_QUERY),
        "AI_SYNTHESIZE" => Some(AI_SYNTHESIZE),
        "AI_AGENT_DELEGATION" => Some(AI_AGENT_DELEGATION),
        "AI_SEMANTIC_MATCH" => Some(AI_SEMANTIC_MATCH),
        "AI_LEARNING_LOOP" => Some(AI_LEARNING_LOOP),
        "AI_CONTEXT_AWARE" => Some(AI_CONTEXT_AWARE),
        "AI_TOOLCHAIN" => Some(AI_TOOLCHAIN),
        "AI_GOAL_DECLARATION" => Some(AI_GOAL_DECLARATION),
        "AI_PROGRESS_UPDATE" => Some(AI_PROGRESS_UPDATE),
        "AI_KNOWLEDGE_SHARING" => Some(AI_KNOWLEDGE_SHARING),
        "MATH_POW" => Some(MATH_POW),
        "MATH_SQRT" => Some(MATH_SQRT),
        "MATH_ABS" => Some(MATH_ABS),
        "MATH_ROUND" => Some(MATH_ROUND),
        "MATH_FLOOR" => Some(MATH_FLOOR),
        "MATH_CEIL" => Some(MATH_CEIL),
        "vec_add" | "VEC_ADD" => Some(VEC_ADD),
        "vec_dot" | "VEC_DOT" => Some(VEC_DOT),
        "mat_mul" | "MAT_MUL" => Some(MAT_MUL),
        "STR_STARTS_WITH" => Some(STR_STARTS_WITH),
        "STR_ENDS_WITH" => Some(STR_ENDS_WITH),
        "STR_TO_UPPER" => Some(STR_TO_UPPER),
        "STR_TO_LOWER" => Some(STR_TO_LOWER),
        "STR_TRIM" => Some(STR_TRIM),
        "GET_MEMBER" => Some(GET_MEMBER),
        "SET_MEMBER" => Some(SET_MEMBER),
        "HAS_MEMBER" => Some(HAS_MEMBER),
        "DEL_MEMBER" => Some(DEL_MEMBER),
        "CALL_MEMBER" => Some(CALL_MEMBER),
        "CONSTRUCT" => Some(CONSTRUCT),
        "GET_SLOT" => Some(GET_SLOT),
        "SET_SLOT" => Some(SET_SLOT),
        "IS_KIND" => Some(IS_KIND),
        "COPY" => Some(COPY),
        "NEW_RECORD" => Some(NEW_RECORD),
        "LOAD_KIND" => Some(LOAD_KIND),
        "HALT" => Some(HALT),
        _ => None,
    }
}

fn strip_comment(line: &str) -> &str {
    let chars: Vec<char> = line.chars().collect();
    let mut in_str = false;
    let mut esc = false;
    for (i, &ch) in chars.iter().enumerate() {
        if in_str {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        if ch == '"' {
            in_str = true;
            continue;
        }
        if ch == ';' || ch == '#' {
            return &line[..line
                .char_indices()
                .nth(i)
                .map(|(b, _)| b)
                .unwrap_or(line.len())];
        }
    }
    line
}

fn strip_label(line: &str) -> Option<String> {
    // Match ^([A-Za-z_][A-Za-z0-9_]*):(.*)$
    let pos = line.find(':')?;
    let candidate = &line[..pos];
    if candidate.is_empty() {
        return None;
    }
    if !candidate
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
    {
        return None;
    }
    if !candidate
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    Some(line[pos + 1..].to_string())
}

/// A function name: an identifier in any script, possibly qualified with `.` or `::`
/// (`Point::norm2`, `Point::Shape::area` — methods lifted from Crush `impl`
/// blocks, COSM K1.2 / CRUSH-zorro-41).
fn is_valid_ident(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if casm::ident::is_ident_start(c) => {}
        _ => return false,
    }
    chars.all(|c| casm::ident::is_ident_continue(c) || c == '.' || c == ':')
}

fn split_tokens(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            i += 1;
            continue;
        }
        if chars[i] == '"' {
            let start = i;
            i += 1;
            let mut esc = false;
            while i < chars.len() {
                if esc {
                    esc = false;
                } else if chars[i] == '\\' {
                    esc = true;
                } else if chars[i] == '"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            tokens.push(chars[start..i].iter().collect());
        } else {
            let start = i;
            while i < chars.len() && !chars[i].is_whitespace() {
                i += 1;
            }
            tokens.push(chars[start..i].iter().collect());
        }
    }
    tokens
}

fn parse_string(token: &str, lineno: usize) -> Result<String, AssemblyError> {
    if token.len() < 2 || !token.starts_with('"') || !token.ends_with('"') {
        return Err(AssemblyError::new(
            lineno,
            format!("expected quoted string, got {token:?}"),
        ));
    }
    // Inverse of the `{:?}` (Rust `Debug`) quoting every emitter uses —
    // `disassemble` here and `crush_lang_sdk::compile::casm_to_vm`. Debug
    // also writes `\r`, `\0`, `\'` and `\u{XXXX}`; decoding only `\n \t
    // \" \\` turned `"\r"` into the letter `r` (CRUSH-124).
    let body = &token[1..token.len() - 1];
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some('u') => {
                let rest = chars.as_str();
                let hex = rest
                    .strip_prefix('{')
                    .and_then(|r| r.split_once('}'))
                    .map(|(hex, _)| hex)
                    .ok_or_else(|| AssemblyError::new(lineno, "malformed \\u{...} escape"))?;
                let decoded = u32::from_str_radix(hex, 16)
                    .ok()
                    .and_then(char::from_u32)
                    .ok_or_else(|| {
                        AssemblyError::new(lineno, format!("invalid \\u{{{hex}}} escape"))
                    })?;
                out.push(decoded);
                chars = rest[hex.len() + 2..].chars();
            }
            Some(c) => out.push(c),
            None => out.push('\\'),
        }
    }
    Ok(out)
}

fn parse_int(token: &str, lineno: usize) -> Result<i64, AssemblyError> {
    if let Some(hex) = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
    {
        i64::from_str_radix(hex, 16)
    } else {
        token.parse::<i64>()
    }
    .map_err(|_| AssemblyError::new(lineno, format!("invalid integer {token:?}")))
}

fn require_args<'a>(
    args: &'a [String],
    n: usize,
    op: &str,
    lineno: usize,
) -> Result<(&'a str,), AssemblyError> {
    if args.len() != n {
        return Err(AssemblyError::new(
            lineno,
            format!("{op} takes {n} operand(s), got {}", args.len()),
        ));
    }
    Ok((&args[0],))
}

#[cfg(test)]
mod string_escape_tests {
    use super::*;

    #[test]
    fn every_debug_escape_round_trips_through_casm_text() {
        let samples = [
            "\r",
            "a\r\nb",
            "\0",
            "\t\\\"'",
            "\u{7}\u{1b}[0m",
            "é ✓ \u{200b}",
        ];
        for s in samples {
            let quoted = format!("{s:?}");
            assert_eq!(
                parse_string(&quoted, 1).unwrap(),
                s,
                "round trip of {quoted}"
            );
        }
    }

    #[test]
    fn carriage_return_is_not_the_letter_r() {
        assert_eq!(parse_string(r#""\r""#, 1).unwrap(), "\r");
    }

    #[test]
    fn malformed_unicode_escape_is_an_error() {
        assert!(parse_string(r#""\u{zz}""#, 1).is_err());
        assert!(parse_string(r#""\u{110000}""#, 1).is_err());
    }
}

#[cfg(test)]
mod cap_header_tests {
    use super::*;

    const SRC: &str = ".func main\nPUSH_STR \"hi\"\nCAP_CALL \"io.print\" 1\nPOP\nHALT\n";

    #[test]
    fn cap_header_declares_manifest_permissions() {
        let text = format!(".cap io.print\n.cap io.print str.concat\n{SRC}");
        let program = assemble(&text, None, None).unwrap();
        assert_eq!(program.manifest.permissions, ["io.print", "str.concat"]);
    }

    #[test]
    fn cap_header_and_caller_grants_merge_without_duplicates() {
        let text = format!(".cap io.print\n{SRC}");
        let program = assemble(&text, Some(&["io.print", "fs.read"]), None).unwrap();
        assert_eq!(program.manifest.permissions, ["io.print", "fs.read"]);
    }

    /// `.cvm1` bytes don't depend on `HashMap` order (#365): the manifest's
    /// function table is written in name order, and the version byte is 2
    /// for a program without a kind table.
    #[test]
    fn to_blob_is_deterministic_and_writes_version_2_without_a_kind_table() {
        let text: String = ["zeta", "main", "alpha", "mid", "beta", "omega"]
            .iter()
            .map(|f| format!(".func {f}\nRET\n"))
            .collect();
        let program = assemble(&text, None, None).unwrap();
        let blob = program.to_blob();
        assert_eq!(&blob[..4], b"CVM1");
        assert_eq!(blob[4], crate::bytecode::VERSION_NO_KIND_TABLE);
        for _ in 0..16 {
            let mut copy = program.clone();
            copy.manifest.functions = program.manifest.functions.clone().into_iter().collect();
            assert_eq!(copy.to_blob(), blob);
        }
        let json = serde_json::to_string(&program.manifest).unwrap();
        let order: Vec<usize> = ["alpha", "beta", "main", "mid", "omega", "zeta"]
            .iter()
            .map(|f| json.find(&format!("\"{f}\":{{")).unwrap())
            .collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{json}");
    }

    #[test]
    fn bare_cap_directive_is_an_error() {
        let err = assemble(&format!(".cap\n{SRC}"), None, None).unwrap_err();
        assert!(err.msg.contains(".cap needs"), "{err}");
    }

    #[test]
    fn disassembly_carries_permissions_and_reassembles_to_the_same_manifest() {
        let program = assemble(SRC, Some(&["io.print"]), None).unwrap();
        let text = disassemble(&program);
        assert!(text.contains(".cap io.print"), "{text}");
        let again = assemble(&text, None, None).unwrap();
        assert_eq!(again.manifest.permissions, ["io.print"]);
        assert_eq!(again.code, program.code);
    }
}
