//! Cranelift-based JIT compiler for Crush bytecode.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use cranelift_codegen::Context;
use cranelift_codegen::ir::UserFuncName;
use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{
    self, AbiParam, BlockArg, InstBuilder, MemFlagsData, Signature, types,
};
use cranelift_codegen::isa::{self, CallConv};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_control::ControlPlane;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_native;

use crate::runtime::{
    ERR_ARITH_OVERFLOW, ERR_DIV_ZERO, ERR_FRAME, ERR_STACK, JIT_MAX_CALL_DEPTH, JIT_STACK_SIZE,
    OP_UNINIT_LOAD,
};
use crush_vm::fastvm::{FastInstr, FastOp, LoweredProgram};

use crate::runtime::{
    JIT_MAX_LOCALS, JitContext, OP_ADD_STR, OP_ARR_SET, OP_ARRAY_POP, OP_ARRAY_POP_VALUE,
    OP_ARRAY_PUSH, OP_CALL_ARRAY_MEMBER, OP_CAP_CALL, OP_CAST, OP_CMP_EQUAL, OP_CMP_ORDERED,
    OP_ENTER_TRY, OP_EXIT_TRY, OP_GET_FIELD, OP_INDEX, OP_LEN, OP_LIST_PUSH, OP_MAKE_LIST,
    OP_MAKE_MAP, OP_MAKE_RANGE, OP_MAP_KEYS, OP_NEW_ARRAY, OP_NEW_LIST, OP_NEW_OBJ, OP_NEW_SET,
    OP_NEW_STRUCT, OP_NEW_TUPLE, OP_NEW_VECTOR, OP_PUSH_STR, OP_SET_FIELD, OP_SET_PUSH,
    OP_STR_CONTAINS, OP_STR_ENDS_WITH, OP_STR_JOIN, OP_STR_REPLACE, OP_STR_SIM, OP_STR_SPLIT,
    OP_STR_STARTS_WITH, OP_STR_TO_LOWER, OP_STR_TO_UPPER, OP_STR_TRIM, OP_THROW, OP_TRUTHY,
    OP_TUPLE_PUSH, OP_TYPEOF, OP_VECTOR_PUSH,
};

const OFF_STACK: i64 = 0;
const OFF_STACK_TOP: i64 = 8192;
const OFF_LOCALS: i64 = 8200;
const OFF_RESULT: i64 = 8720;
const OFF_BUDGET: i64 = 8728;
const OFF_ERROR: i64 = 8736;
const OFF_CALL_STACK: i64 = 8768;
const OFF_CALL_STACK_TOP: i64 = 9792;
const OFF_HELPER_FN: i64 = 9800;
const OFF_HANDLER_PC: i64 = 9816;
const OFF_SAVED_PC: i64 = 10088;
const OFF_HOST_REQUEST_TAG: i64 = 10096;

const TAG_NULL: i64 = 0x7FFC_0000_0000_0000i64;
const TAG_TRUE: i64 = 0x7FFC_0000_0000_0001i64;
const TAG_FALSE: i64 = 0x7FFC_0000_0000_0002i64;
const TAG_INT: i64 = 0x7FFD_0000_0000_0000i64;
const TAG_REF: i64 = 0x7FFE_0000_0000_0000i64;
const MASK_U64: u64 = 0xFFFF_0000_0000_0000;
/// What a local slot holds until its first store, when a checked load may
/// read it (CRUSH-zorro-55). A reserved tag in the null/bool namespace: no
/// value has it, and it never leaves its slot — `LoadLocalChecked` fails on
/// it instead of pushing it.
const TAG_UNASSIGNED: i64 = 0x7FFC_0000_0000_0003i64;

/// Error type for JIT compilation failures.
#[derive(Debug, Clone)]
pub enum CompileError {
    /// One or more FastOp variants are not yet implemented in the JIT compiler.
    /// The caller should fall back to the FastVM interpreter for this function.
    Unsupported(Vec<FastOp>),
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CompileError::Unsupported(ops) => {
                write!(f, "JIT unsupported opcodes: ")?;
                for (i, op) in ops.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    write!(f, "{op:?}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for CompileError {}

pub struct JitProgram {
    _mem: region::Allocation,
    func: unsafe extern "C" fn(*mut JitContext),
}
impl JitProgram {
    /// Execute the JIT-compiled function against `ctx`.
    ///
    /// # Safety
    ///
    /// Every non-null raw pointer inside `ctx` (`arena`, `strings_ptr`,
    /// `capabilities`, `hal`, and `helper_fn`) must point to valid, properly
    /// aligned, live data with the ABI expected by the JIT runtime for the
    /// duration of this call, and `ctx.arena` must not be aliased.
    #[inline]
    pub unsafe fn execute(&self, ctx: &mut JitContext) {
        unsafe { (self.func)(ctx as *mut JitContext) }
    }
}

pub struct JitCompiler {
    isa: Arc<dyn isa::TargetIsa>,
}

impl JitCompiler {
    pub fn new() -> anyhow::Result<Self> {
        let mut flag_builder = settings::builder();
        flag_builder
            .set("opt_level", "speed")
            .map_err(|e| anyhow::anyhow!("cranelift opt_level=speed: {e}"))?;
        let flags = settings::Flags::new(flag_builder);
        let b = cranelift_native::builder().map_err(|e| anyhow::anyhow!("{}", e))?;
        let isa = b.finish(flags).map_err(|e| anyhow::anyhow!("{:?}", e))?;
        Ok(Self { isa })
    }
    pub fn compile(&self, program: &LoweredProgram) -> anyhow::Result<JitProgram> {
        let ptr_ty = self.isa.pointer_type();
        let blocks = analyze_blocks(program);
        let mut func = ir::Function::with_name_signature(UserFuncName::user(0, 0), sig(ptr_ty));
        let mut fctx = FunctionBuilderContext::new();
        let mut bld = FunctionBuilder::new(&mut func, &mut fctx);
        let helper_sig = import_helper_sig(&mut bld, ptr_ty);
        let frame_locals = program_frame_locals(program)?;
        build_fn(&mut bld, &blocks, program, ptr_ty, helper_sig, frame_locals)?;
        bld.finalize();

        let mut ctx = Context::for_function(func);
        let mut cp = ControlPlane::default();
        let compiled = ctx
            .compile(&*self.isa, &mut cp)
            .map_err(|e| anyhow::anyhow!("Cranelift error: {e:?}"))?;
        let code = compiled.code_buffer();
        if code.is_empty() {
            anyhow::bail!("empty code");
        }
        let mut mem = region::alloc(code.len(), region::Protection::READ_WRITE)
            .map_err(|e| anyhow::anyhow!("mmap: {e}"))?;
        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), mem.as_mut_ptr::<u8>(), code.len());
            region::protect(
                mem.as_ptr::<u8>(),
                mem.len(),
                region::Protection::READ_EXECUTE,
            )
            .map_err(|e| anyhow::anyhow!("mprotect: {e}"))?;
        }
        let ptr = mem.as_mut_ptr::<u8>();
        let func =
            unsafe { std::mem::transmute::<*mut u8, unsafe extern "C" fn(*mut JitContext)>(ptr) };
        Ok(JitProgram { _mem: mem, func })
    }
}
impl Default for JitCompiler {
    fn default() -> Self {
        Self::new().unwrap()
    }
}

fn sig(ptr: types::Type) -> Signature {
    let mut s = Signature::new(CallConv::SystemV);
    s.params.push(AbiParam::new(ptr));
    s
}

/// Signature for the JIT runtime helper function: `extern "C" fn(*mut JitContext, i64, i64)`.
fn helper_sig(ptr: types::Type) -> Signature {
    let mut s = Signature::new(CallConv::SystemV);
    s.params.push(AbiParam::new(ptr)); // ctx pointer
    s.params.push(AbiParam::new(types::I64)); // opcode
    s.params.push(AbiParam::new(types::I64)); // arg
    s
}

/// Import the helper signature into the builder, returning a `SigRef`.
fn import_helper_sig(bld: &mut FunctionBuilder, ptr_ty: types::Type) -> ir::SigRef {
    bld.import_signature(helper_sig(ptr_ty))
}

fn analyze_blocks(program: &LoweredProgram) -> Vec<(usize, Vec<FastInstr>)> {
    let mut starts = BTreeSet::new();
    starts.insert(0);
    let insns = &program.instructions;
    for (i, instr) in insns.iter().enumerate() {
        match instr.op {
            FastOp::Jump
            | FastOp::JumpIf
            | FastOp::JumpIfNot
            | FastOp::Return
            | FastOp::Halt
            | FastOp::Call => {
                starts.insert(i + 1);
                if matches!(instr.op, FastOp::Jump | FastOp::JumpIf | FastOp::JumpIfNot) {
                    starts.insert(instr.arg as usize);
                }
            }
            FastOp::EnterTry => {
                starts.insert(i + 1);
                starts.insert(instr.arg as usize);
            }
            FastOp::Throw => {
                starts.insert(i + 1);
            }
            // M2 Phase 5 Tier 2: yield ops create block boundaries so the next
            // instruction is a valid resume point.
            FastOp::CallHost
            | FastOp::ExecLang
            | FastOp::Spawn
            | FastOp::Gc
            | FastOp::ImportVar
            | FastOp::Await
            | FastOp::CrossLangCall => {
                starts.insert(i + 1);
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    let offs: Vec<usize> = starts.into_iter().collect();
    for i in 0..offs.len() {
        let s = offs[i];
        if s >= insns.len() {
            continue;
        }
        let e = offs.get(i + 1).copied().unwrap_or(insns.len());
        if e > s {
            out.push((s, insns[s..e].to_vec()));
        }
    }
    out
}

// ── Builder ────────────────────────────────────────────────────────────────

/// The number of local slots each call frame reserves.
///
/// All frames share one stride in the flat `locals` array, so the stride must
/// be at least the largest local index any function uses (plus one). With the
/// old fixed stride of 8, a function using local 8+ spilled into the *next*
/// frame, and a callee's `store` clobbered the caller's locals — silently
/// wrong output (CRUSH-295 / GitHub #273). Refuse the program when the frame
/// does not fit the shared `locals` array (→ FastVM fallback) rather than
/// corrupt it.
fn program_frame_locals(program: &LoweredProgram) -> Result<i64, CompileError> {
    let max = program
        .instructions
        .iter()
        .filter(|i| {
            matches!(
                i.op,
                FastOp::LoadLocal | FastOp::StoreLocal | FastOp::LoadLocalChecked
            )
        })
        .map(|i| i.arg as i64)
        .max()
        .unwrap_or(-1);
    let frame_locals = (max + 1).max(1);
    if frame_locals > JIT_MAX_LOCALS as i64 {
        return Err(CompileError::Unsupported(vec![FastOp::StoreLocal]));
    }
    Ok(frame_locals)
}

fn build_fn(
    bld: &mut FunctionBuilder,
    blocks: &[(usize, Vec<FastInstr>)],
    program: &LoweredProgram,
    ptr_ty: types::Type,
    helper_sig: ir::SigRef,
    frame_locals: i64,
) -> Result<(), CompileError> {
    let mut map: HashMap<usize, ir::Block> = HashMap::new();
    for &(off, _) in blocks {
        map.insert(off, bld.create_block());
    }

    // Collect handler entries (unique handler PCs → CLIF blocks) for Throw dispatch.
    // The analyzer already creates blocks at handler PCs via EnterTry, so each
    // handler PC maps to an existing block in `map`.
    let mut handler_map: HashMap<usize, ir::Block> = HashMap::new();
    for instr in program.instructions.iter() {
        if instr.op == FastOp::EnterTry
            && let Some(&blk) = map.get(&(instr.arg as usize))
        {
            handler_map.entry(instr.arg as usize).or_insert(blk);
        }
    }
    let mut handler_entries: Vec<(usize, ir::Block)> = handler_map.into_iter().collect();
    handler_entries.sort_by_key(|e| e.0);

    // Entry block — separate from instruction blocks.  Filled and sealed
    // FIRST so we can safely switch away from it later.
    let entry = bld.create_block();
    bld.append_block_params_for_function_params(entry);
    bld.switch_to_block(entry);
    let ctx = bld.block_params(entry)[0];

    // M2 Phase 5 Tier 2: trampoline entry with resume support.
    // On initial entry: saved_pc == 0 → jump to program.entry_point.
    // On resume: saved_pc != 0 → jump to the saved block, then clear saved_pc.
    let saved_pc_addr = iadd_imm(bld, ctx, OFF_SAVED_PC);
    let saved_pc = load(bld, saved_pc_addr);
    let zero = iconst(bld, 0);
    let is_resume = icmp_ne(bld, saved_pc, zero);

    let resume_bb = bld.create_block();
    let init_bb = bld.create_block();
    let merge_bb = bld.create_block();
    bld.append_block_param(merge_bb, ir::types::I64); // target block offset
    bld.ins().brif(
        is_resume,
        resume_bb,
        &[] as &[BlockArg],
        init_bb,
        &[] as &[BlockArg],
    );

    // Resume path: jump to saved_pc, then clear it.
    bld.switch_to_block(resume_bb);
    // Clear saved_pc so subsequent resumes don't loop.
    let zero2 = iconst(bld, 0);
    store(bld, saved_pc_addr, zero2);
    bld.ins().jump(merge_bb, &[BlockArg::Value(saved_pc)]);

    // Initial path: jump to entry_point.
    bld.switch_to_block(init_bb);
    // `main`'s frame starts unassigned (CRUSH-zorro-55). With no function
    // table entry for it, its code runs to the end of the program.
    let main_end = program
        .symbols
        .functions
        .values()
        .find(|&&(start, _, _)| start == program.entry_point)
        .map_or(program.instructions.len(), |&(_, end, _)| end);
    unassign_frame(
        bld,
        ctx,
        program,
        program.entry_point,
        main_end,
        frame_locals,
    );
    let entry_pc = iconst(bld, program.entry_point as i64);
    bld.ins().jump(merge_bb, &[BlockArg::Value(entry_pc)]);

    // Merge: dispatch to the target block.
    bld.switch_to_block(merge_bb);
    let target_pc_val = bld.block_params(merge_bb)[0];
    // Build a dispatch cascade from PC offsets → CLIF blocks.
    let dispatch_targets: Vec<(i64, ir::Block)> = blocks
        .iter()
        .map(|&(off, _)| (off as i64, map[&off]))
        .collect();
    // If the target is in our map, jump there. Otherwise return null (safety net).
    if !dispatch_targets.is_empty() {
        dec_budget(bld, ctx);
        dispatch_by_eq(bld, target_pc_val, &dispatch_targets);
    } else {
        let n = iconst(bld, TAG_NULL);
        sres(bld, ctx, n);
        bld.ins().return_(&[] as &[ir::Value]);
    }
    bld.seal_block(entry);
    bld.seal_block(resume_bb);
    bld.seal_block(init_bb);
    bld.seal_block(merge_bb);

    // Create return blocks (one per CALL site).
    let mut return_blocks: Vec<ir::Block> = Vec::new();
    let mut call_idx_to_ret: HashMap<usize, usize> = HashMap::new();
    for (global_idx, instr) in program.instructions.iter().enumerate() {
        if instr.op == FastOp::Call {
            let ret_idx = return_blocks.len();
            return_blocks.push(bld.create_block());
            call_idx_to_ret.insert(global_idx, ret_idx);
        }
    }
    let ret_blocks: Vec<ir::Block> = return_blocks.clone();

    // Build return block bodies (need ctx for the body).
    // DON'T seal yet — Return instructions in main blocks also jump here.
    for (global_idx, _) in program.instructions.iter().enumerate() {
        if let Some(&ret_idx) = call_idx_to_ret.get(&global_idx) {
            let rb = ret_blocks[ret_idx];
            let next_pc = global_idx + 1;
            bld.switch_to_block(rb);
            if let Some(&next_block) = map.get(&next_pc) {
                dec_budget(bld, ctx);
                bld.ins().jump(next_block, &[] as &[BlockArg]);
            } else {
                let n = iconst(bld, TAG_NULL);
                sres(bld, ctx, n);
                bld.ins().return_(&[] as &[ir::Value]);
            }
        }
    }

    // Build a map from block offset to the next sequential block (if any)
    // so non-terminator blocks can fall through to the next block naturally.
    let mut next_off_map: HashMap<usize, ir::Block> = HashMap::new();
    for i in 0..blocks.len() {
        let (off, _) = blocks[i];
        if let Some(&(next_off, _)) = blocks.get(i + 1)
            && let Some(&next_block) = map.get(&next_off)
        {
            next_off_map.insert(off, next_block);
        }
    }

    // Collect handler block offsets for deferred sealing.
    let handler_offs: BTreeSet<usize> = handler_entries.iter().map(|(pc, _)| *pc).collect();

    // Process main blocks — fill with instructions but do NOT seal yet.
    // Sealing is deferred to a separate pass. Cranelift's seal_block can
    // recursively seal successor blocks through the SSA state machine
    // when all their predecessors are sealed. To prevent double-seals:
    // 1. Non-handler blocks are sealed in REVERSE order — successors get
    //    sealed first, so later predecessor seals won't cascade.
    // 2. Handler blocks are sealed last, after all Throw dispatch
    //    predecessors have been established.
    let mut non_handler_offs: Vec<usize> = Vec::new();
    for &(off, ref instrs) in blocks {
        let block = map[&off];
        bld.switch_to_block(block);
        let mut term = false;
        for (i, instr) in instrs.iter().enumerate() {
            term = emit_one(
                bld,
                ctx,
                off + i,
                instr,
                &map,
                program,
                &ret_blocks,
                &call_idx_to_ret,
                &handler_entries,
                ptr_ty,
                helper_sig,
                frame_locals,
            )?;
        }
        if !term {
            if let Some(&next_block) = next_off_map.get(&off) {
                dec_budget(bld, ctx);
                bld.ins().jump(next_block, &[] as &[BlockArg]);
            } else {
                let n = iconst(bld, TAG_NULL);
                sres(bld, ctx, n);
                bld.ins().return_(&[] as &[ir::Value]);
            }
        }
        if !handler_offs.contains(&off) {
            non_handler_offs.push(off);
        }
    }

    // Seal non-handler blocks in REVERSE order — successors before
    // predecessors — to prevent SSA cascade double-seals.
    for off in non_handler_offs.iter().rev() {
        if let Some(&block) = map.get(off) {
            bld.seal_block(block);
        }
    }

    // Seal handler blocks after all Throw dispatch sites have been filled.
    // CONTRACT: handler blocks must contain a terminator (Throw, Return,
    // or Halt). The reverse-order non-handler sealing pass above may
    // cascade-seal a handler block if it is reachable via normal
    // fallthrough from a non-handler block. The terminator prevents this.
    for &off in &handler_offs {
        if let Some(&block) = map.get(&off) {
            bld.seal_block(block);
        }
    }

    // Seal return blocks.
    for &rb in &ret_blocks {
        bld.seal_block(rb);
    }

    Ok(())
}

// ── Primitives (single builder.ins() call each) ────────────────────────────

fn iconst(b: &mut FunctionBuilder, v: i64) -> ir::Value {
    b.ins().iconst(types::I64, v)
}
fn load(b: &mut FunctionBuilder, a: ir::Value) -> ir::Value {
    b.ins().load(types::I64, MemFlagsData::trusted(), a, 0)
}
fn store(b: &mut FunctionBuilder, a: ir::Value, v: ir::Value) {
    b.ins().store(MemFlagsData::trusted(), v, a, 0);
}
fn iadd_imm(b: &mut FunctionBuilder, v: ir::Value, i: i64) -> ir::Value {
    b.ins().iadd_imm(v, i)
}
fn imul_imm(b: &mut FunctionBuilder, v: ir::Value, i: i64) -> ir::Value {
    b.ins().imul_imm(v, i)
}
fn iadd(b: &mut FunctionBuilder, a: ir::Value, b2: ir::Value) -> ir::Value {
    b.ins().iadd(a, b2)
}
fn band(b: &mut FunctionBuilder, a: ir::Value, b2: ir::Value) -> ir::Value {
    b.ins().band(a, b2)
}
fn bor(b: &mut FunctionBuilder, a: ir::Value, b2: ir::Value) -> ir::Value {
    b.ins().bor(a, b2)
}
/// Logical not of a 0/1 truth value (an `icmp` result). Not `bnot`: the
/// bitwise NOT of 1 is 0xFE, which is still non-zero, so `brif`/`select` read
/// it as true — `JumpIfNot` always jumped and `!x` was always true (CRUSH-139).
fn lnot(b: &mut FunctionBuilder, v: ir::Value) -> ir::Value {
    b.ins().icmp_imm(IntCC::Equal, v, 0)
}
fn band_imm(b: &mut FunctionBuilder, v: ir::Value, i: i64) -> ir::Value {
    b.ins().band_imm(v, i)
}
fn icmp_eq(b: &mut FunctionBuilder, a: ir::Value, b2: ir::Value) -> ir::Value {
    b.ins().icmp(IntCC::Equal, a, b2)
}
fn icmp_ne(b: &mut FunctionBuilder, a: ir::Value, b2: ir::Value) -> ir::Value {
    b.ins().icmp(IntCC::NotEqual, a, b2)
}
fn ishl_imm(b: &mut FunctionBuilder, v: ir::Value, i: i64) -> ir::Value {
    b.ins().ishl_imm(v, i)
}
fn sshr_imm(b: &mut FunctionBuilder, v: ir::Value, i: i64) -> ir::Value {
    b.ins().sshr_imm(v, i)
}
fn select(b: &mut FunctionBuilder, c: ir::Value, t: ir::Value, f: ir::Value) -> ir::Value {
    b.ins().select(c, t, f)
}
fn bf64(b: &mut FunctionBuilder, v: ir::Value) -> ir::Value {
    b.ins().bitcast(types::F64, MemFlagsData::new(), v)
}
fn bi64(b: &mut FunctionBuilder, v: ir::Value) -> ir::Value {
    b.ins().bitcast(types::I64, MemFlagsData::new(), v)
}
fn isub(b: &mut FunctionBuilder, x: ir::Value, y: ir::Value) -> ir::Value {
    b.ins().isub(x, y)
}
fn imul(b: &mut FunctionBuilder, x: ir::Value, y: ir::Value) -> ir::Value {
    b.ins().imul(x, y)
}
fn sdiv(b: &mut FunctionBuilder, x: ir::Value, y: ir::Value) -> ir::Value {
    b.ins().sdiv(x, y)
}
fn srem(b: &mut FunctionBuilder, x: ir::Value, y: ir::Value) -> ir::Value {
    b.ins().srem(x, y)
}
fn ineg(b: &mut FunctionBuilder, v: ir::Value) -> ir::Value {
    b.ins().ineg(v)
}
fn fsub(b: &mut FunctionBuilder, x: ir::Value, y: ir::Value) -> ir::Value {
    b.ins().fsub(x, y)
}
fn fmul(b: &mut FunctionBuilder, x: ir::Value, y: ir::Value) -> ir::Value {
    b.ins().fmul(x, y)
}
fn fdiv(b: &mut FunctionBuilder, x: ir::Value, y: ir::Value) -> ir::Value {
    b.ins().fdiv(x, y)
}
fn fneg(b: &mut FunctionBuilder, v: ir::Value) -> ir::Value {
    b.ins().fneg(v)
}
fn icmp(b: &mut FunctionBuilder, cc: IntCC, a: ir::Value, b2: ir::Value) -> ir::Value {
    b.ins().icmp(cc, a, b2)
}
fn fcmp(b: &mut FunctionBuilder, cc: FloatCC, a: ir::Value, b2: ir::Value) -> ir::Value {
    b.ins().fcmp(cc, a, b2)
}

// ── Compound helpers (each builder.ins() call on its own line) ──────────────

fn dec_budget(b: &mut FunctionBuilder, ctx: ir::Value) {
    let a = iadd_imm(b, ctx, OFF_BUDGET);
    let cur = load(b, a);
    // Decrement, but saturate at 0 (don't wrap).
    // When budget reaches 0, all subsequent dec_budget calls keep it at 0.
    // The host detects exhaustion after execution via ctx.budget == 0.
    // This is ExoLight Tier 1 fuel metering.
    //
    // Use icmp_eq(cur, 0) rather than icmp_slt on the decremented value
    // because u64::MAX ("no limit") is -1 as I64, which icmp_slt would
    // incorrectly treat as wrapped.
    let zero = iconst(b, 0);
    let is_zero = icmp_eq(b, cur, zero);
    let dec = iadd_imm(b, cur, -1);
    let nv = select(b, is_zero, zero, dec);
    store(b, a, nv);
}
fn sres(b: &mut FunctionBuilder, ctx: ir::Value, val: ir::Value) {
    let a = iadd_imm(b, ctx, OFF_RESULT);
    store(b, a, val);
}
fn serr(b: &mut FunctionBuilder, ctx: ir::Value) {
    let a = iadd_imm(b, ctx, OFF_ERROR);
    let one = iconst(b, 1);
    store(b, a, one);
}
/// Set `ctx.error = ERR_DIV_ZERO` (the engine maps it to "division by zero").
/// Used by Div/Mod before `sdiv`/`srem` (which trap in hardware) and before
/// `fdiv` (which would otherwise yield `inf`) — CRUSH-213.
fn serr_div_zero(b: &mut FunctionBuilder, ctx: ir::Value) {
    let a = iadd_imm(b, ctx, OFF_ERROR);
    let code = iconst(b, ERR_DIV_ZERO as i64);
    store(b, a, code);
}
/// Set `ctx.error = ERR_ARITH_OVERFLOW` (mapped to "arithmetic overflow") —
/// the 48-bit int payload check, e.g. `i64::MIN / -1`'s analog (CRUSH-213).
fn serr_arith_overflow(b: &mut FunctionBuilder, ctx: ir::Value) {
    let a = iadd_imm(b, ctx, OFF_ERROR);
    let code = iconst(b, ERR_ARITH_OVERFLOW as i64);
    store(b, a, code);
}

/// The depth operand of `Pick`. A depth the stack can never hold is
/// refused at compile time (FastVM fallback) instead of truncated to `u32`.
fn stack_depth_arg(instr: &FastInstr) -> Result<u32, CompileError> {
    if instr.arg < JIT_STACK_SIZE as u64 {
        Ok(instr.arg as u32)
    } else {
        Err(CompileError::Unsupported(vec![instr.op]))
    }
}

/// Continue only when `idx` is a valid slot of `ctx.stack`
/// (`idx <u JIT_STACK_SIZE`); otherwise set `ctx.error = ERR_STACK`, write a
/// null result and return from the compiled function. One unsigned compare
/// covers both ends: an index computed below zero wraps to a huge value.
fn stack_guard(b: &mut FunctionBuilder, ctx: ir::Value, idx: ir::Value) {
    bounds_guard(b, ctx, idx, JIT_STACK_SIZE as i64, ERR_STACK);
}

/// Continue only if `idx <u limit`; otherwise set `ctx.error = code`, write a
/// null result and return from the compiled function.
fn bounds_guard(b: &mut FunctionBuilder, ctx: ir::Value, idx: ir::Value, limit: i64, code: i32) {
    let ok = b.ins().icmp_imm(IntCC::UnsignedLessThan, idx, limit);
    let ok_bb = b.create_block();
    let err_bb = b.create_block();
    b.ins()
        .brif(ok, ok_bb, &[] as &[BlockArg], err_bb, &[] as &[BlockArg]);

    b.switch_to_block(err_bb);
    let a = iadd_imm(b, ctx, OFF_ERROR);
    let code = iconst(b, code as i64);
    store(b, a, code);
    let n = iconst(b, TAG_NULL);
    sres(b, ctx, n);
    b.ins().return_(&[] as &[ir::Value]);
    b.seal_block(err_bb);

    b.switch_to_block(ok_bb);
    b.seal_block(ok_bb);
}

/// Address of `ctx.stack[top - depth]`, after checking it is in bounds.
/// `depth` 0 is one past the top (the push slot), 1 the top value, and so on.
fn stack_slot(b: &mut FunctionBuilder, ctx: ir::Value, top: ir::Value, depth: i64) -> ir::Value {
    let idx = if depth == 0 {
        top
    } else {
        iadd_imm(b, top, -depth)
    };
    stack_guard(b, ctx, idx);
    let base = iadd_imm(b, ctx, OFF_STACK);
    let off = imul_imm(b, idx, 8);
    iadd(b, base, off)
}

fn push(b: &mut FunctionBuilder, ctx: ir::Value, val: ir::Value) {
    let ta = iadd_imm(b, ctx, OFF_STACK_TOP);
    let top = load(b, ta);
    let addr = stack_slot(b, ctx, top, 0);
    store(b, addr, val);
    let nt = iadd_imm(b, top, 1);
    store(b, ta, nt);
}
fn pop(b: &mut FunctionBuilder, ctx: ir::Value) -> ir::Value {
    let ta = iadd_imm(b, ctx, OFF_STACK_TOP);
    let top = load(b, ta);
    let addr = stack_slot(b, ctx, top, 1);
    let nt = iadd_imm(b, top, -1);
    store(b, ta, nt);
    load(b, addr)
}
fn peek(b: &mut FunctionBuilder, ctx: ir::Value, n: u32) -> ir::Value {
    let ta = iadd_imm(b, ctx, OFF_STACK_TOP);
    let top = load(b, ta);
    let addr = stack_slot(b, ctx, top, n as i64 + 1);
    load(b, addr)
}
fn poke(b: &mut FunctionBuilder, ctx: ir::Value, n: u32, val: ir::Value) {
    let ta = iadd_imm(b, ctx, OFF_STACK_TOP);
    let top = load(b, ta);
    let addr = stack_slot(b, ctx, top, n as i64 + 1);
    store(b, addr, val);
}

/// Address of local `idx` in call frame `frame`, after checking the slot is
/// inside `ctx.locals` (`frame * frame_locals + idx <u JIT_MAX_LOCALS`).
fn local_slot(
    b: &mut FunctionBuilder,
    ctx: ir::Value,
    frame: ir::Value,
    idx: usize,
    frame_locals: i64,
) -> ir::Value {
    let first = imul_imm(b, frame, frame_locals);
    let slot = iadd_imm(b, first, idx as i64);
    bounds_guard(b, ctx, slot, JIT_MAX_LOCALS as i64, ERR_FRAME);
    let base = iadd_imm(b, ctx, OFF_LOCALS);
    let off = imul_imm(b, slot, 8);
    iadd(b, base, off)
}

/// Frame-relative local addressing.
///
/// Each call frame gets its own `frame_locals` slots, physically separated in
/// the flat `locals` array by `call_stack_top * frame_locals`. `frame_locals`
/// is the program's largest local count (see [`program_frame_locals`]), so a
/// callee can never overlap the caller's locals (CRUSH-295 / GitHub #273;
/// CRUSH-17 fixed the recursion case at the old fixed stride of 8).
fn lload(b: &mut FunctionBuilder, ctx: ir::Value, idx: usize, frame_locals: i64) -> ir::Value {
    // OFF_LOCALS + call_stack_top * frame_locals * 8 + idx * 8.
    // Uses MemFlagsData::new() to avoid aggressive trusted() hoisting.
    let cst_addr = iadd_imm(b, ctx, OFF_CALL_STACK_TOP);
    let frame = b.ins().load(types::I64, MemFlagsData::new(), cst_addr, 0);
    let addr = local_slot(b, ctx, frame, idx, frame_locals);
    load(b, addr)
}
fn lstore(b: &mut FunctionBuilder, ctx: ir::Value, idx: usize, val: ir::Value, frame_locals: i64) {
    let cst_addr = iadd_imm(b, ctx, OFF_CALL_STACK_TOP);
    let frame = b.ins().load(types::I64, MemFlagsData::new(), cst_addr, 0);
    let addr = local_slot(b, ctx, frame, idx, frame_locals);
    store(b, addr, val);
}

/// Mark unassigned, in the current frame, every slot that a checked load in
/// the function at `start..end` reads (CRUSH-zorro-55). Done on every entry
/// to the function, because frames are fixed memory reused by the next call
/// at the same depth: without it a checked load could read the value a
/// previous call (or a deeper recursion) left there. Slots only proven loads
/// read need nothing — a proven load always follows this activation's store.
fn unassign_frame(
    b: &mut FunctionBuilder,
    ctx: ir::Value,
    program: &LoweredProgram,
    start: usize,
    end: usize,
    frame_locals: i64,
) {
    let mut slots: Vec<usize> = program.instructions
        [start.min(end)..end.min(program.instructions.len())]
        .iter()
        .filter(|i| i.op == FastOp::LoadLocalChecked)
        .map(|i| i.arg as usize)
        .collect();
    slots.sort_unstable();
    slots.dedup();
    for slot in slots {
        let sentinel = iconst(b, TAG_UNASSIGNED);
        lstore(b, ctx, slot, sentinel, frame_locals);
    }
}

fn is_int(b: &mut FunctionBuilder, val: ir::Value) -> ir::Value {
    let mask = iconst(b, MASK_U64 as i64);
    let int_pat = iconst(b, TAG_INT);
    let masked = band(b, val, mask);
    icmp_eq(b, masked, int_pat)
}
fn is_float(b: &mut FunctionBuilder, val: ir::Value) -> ir::Value {
    let mask = iconst(b, MASK_U64 as i64);
    let masked = band(b, val, mask);
    let s = iconst(b, 0x7FFC_0000_0000_0000i64);
    let i_tag = iconst(b, TAG_INT);
    let r_tag = iconst(b, TAG_REF);
    let eq_s = icmp_eq(b, masked, s);
    let eq_i = icmp_eq(b, masked, i_tag);
    let eq_r = icmp_eq(b, masked, r_tag);
    let or1 = bor(b, eq_s, eq_i);
    let or2 = bor(b, or1, eq_r);
    lnot(b, or2)
}
/// Truthiness of a non-ref value: `null`, `false`, int `0` and float
/// `±0.0` are falsy (canonical rule, CRUSH-134; `0` used to be truthy here).
fn truthy_imm(b: &mut FunctionBuilder, val: ir::Value) -> ir::Value {
    let f = iconst(b, TAG_FALSE);
    let mut t = icmp_ne(b, val, f);
    for falsy in [TAG_NULL, TAG_INT, 0, i64::MIN] {
        // TAG_INT = int 0; 0 = +0.0; i64::MIN = -0.0
        let c = iconst(b, falsy);
        let ne = icmp_ne(b, val, c);
        t = band(b, t, ne);
    }
    t
}

/// Canonical truthiness of any value. Refs (strings, collections) are falsy
/// when empty, which needs the arena: they go through `OP_TRUTHY`; every
/// other value is decided inline.
fn truthy(
    b: &mut FunctionBuilder,
    ctx: ir::Value,
    val: ir::Value,
    ptr_ty: types::Type,
    helper_sig: ir::SigRef,
) -> ir::Value {
    let mask = iconst(b, MASK_U64 as i64);
    let tag = band(b, val, mask);
    let rt = iconst(b, TAG_REF);
    let is_ref = icmp_eq(b, tag, rt);
    let ref_bb = b.create_block();
    let imm_bb = b.create_block();
    let merge = b.create_block();
    b.append_block_param(merge, types::I8);
    b.ins().brif(
        is_ref,
        ref_bb,
        &[] as &[BlockArg],
        imm_bb,
        &[] as &[BlockArg],
    );

    b.switch_to_block(ref_bb);
    b.seal_block(ref_bb);
    push(b, ctx, val);
    emit_helper_call(b, ctx, OP_TRUTHY, 0, ptr_ty, helper_sig);
    let r = pop(b, ctx);
    let tt = iconst(b, TAG_TRUE);
    let is_true = icmp_eq(b, r, tt);
    b.ins().jump(merge, &[BlockArg::Value(is_true)]);

    b.switch_to_block(imm_bb);
    b.seal_block(imm_bb);
    let t = truthy_imm(b, val);
    b.ins().jump(merge, &[BlockArg::Value(t)]);

    b.switch_to_block(merge);
    b.seal_block(merge);
    b.block_params(merge)[0]
}
fn eint(b: &mut FunctionBuilder, val: ir::Value) -> ir::Value {
    // Sign-extend the 48-bit int payload (CRUSH-142; was 16-bit).
    let shl = ishl_imm(b, val, 16);
    sshr_imm(b, shl, 16)
}
fn tint(b: &mut FunctionBuilder, val: ir::Value) -> ir::Value {
    let base = iconst(b, TAG_INT);
    let low = band_imm(b, val, 0x0000_FFFF_FFFF_FFFF);
    iadd(b, base, low)
}
fn tbool(b: &mut FunctionBuilder, cond: ir::Value) -> ir::Value {
    let t = iconst(b, TAG_TRUE);
    let f = iconst(b, TAG_FALSE);
    select(b, cond, t, f)
}

// ── Call-stack helpers ───────────────────────────────────────────────────────

/// Push a return frame onto the JIT call stack.
/// Frame layout: [return_block:8].
/// The callee's locals are automatically frame-relative via `call_stack_top`
/// in lload/lstore (frame_locals per frame), so no explicit locals save is needed.
fn push_frame(b: &mut FunctionBuilder, ctx: ir::Value, return_block: i64) {
    let cst_addr = iadd_imm(b, ctx, OFF_CALL_STACK_TOP);
    let top = load(b, cst_addr);
    let frame_addr = iadd_imm(b, ctx, OFF_CALL_STACK);
    let entry_off = imul_imm(b, top, 16);
    let entry = iadd(b, frame_addr, entry_off);
    let rb_val = iconst(b, return_block);
    store(b, entry, rb_val);
    let new_top = iadd_imm(b, top, 1);
    store(b, cst_addr, new_top);
}

/// Pop a call frame: return the saved return_block index.
fn pop_frame(b: &mut FunctionBuilder, ctx: ir::Value) -> ir::Value {
    let cst_addr = iadd_imm(b, ctx, OFF_CALL_STACK_TOP);
    let top = load(b, cst_addr);
    let new_top = iadd_imm(b, top, -1);
    store(b, cst_addr, new_top);
    let frame_addr = iadd_imm(b, ctx, OFF_CALL_STACK);
    let entry_off = imul_imm(b, new_top, 16);
    let entry = iadd(b, frame_addr, entry_off);
    load(b, entry)
}

/// Dispatch to one of `targets` by comparing `val` to each target's key
/// using a brif cascade (avoids complex JumpTableData API).
///
/// For targets [(k0, b0), ..., (kn, bn)], builds:
///   brif(val == k0, b0, chain_0)
///   chain_0: brif(val == k1, b1, chain_1)
///   ...
///   chain_{n-2}: jump bn
///
/// All intermediate chain blocks are created and sealed here.
/// If `targets` is empty, emits an immediate return (safety net —
/// should not occur in practice, but retained for defense-in-depth).
fn dispatch_by_eq(b: &mut FunctionBuilder, val: ir::Value, targets: &[(i64, ir::Block)]) {
    if targets.is_empty() {
        b.ins().return_(&[] as &[ir::Value]);
        return;
    }
    if targets.len() == 1 {
        b.ins().jump(targets[0].1, &[] as &[BlockArg]);
        return;
    }
    // Pre-create all intermediate chain blocks so they are available as brif targets.
    let chain: Vec<ir::Block> = (0..targets.len() - 1).map(|_| b.create_block()).collect();
    for (i, (key, blk)) in targets[..targets.len() - 1].iter().enumerate() {
        if i > 0 {
            b.switch_to_block(chain[i - 1]);
        }
        let next_bb = chain[i];
        let const_key = iconst(b, *key);
        let cmp = icmp_eq(b, val, const_key);
        b.ins()
            .brif(cmp, *blk, &[] as &[BlockArg], next_bb, &[] as &[BlockArg]);
    }
    // Final chain block: unconditional jump to last target
    b.switch_to_block(*chain.last().unwrap());
    b.ins()
        .jump(targets[targets.len() - 1].1, &[] as &[BlockArg]);
    // Seal all chain blocks now that they have terminators
    for &cb in &chain {
        b.seal_block(cb);
    }
}

/// Thin wrapper: converts handler entries (usize PC → Block) to the
/// unified dispatch format.
fn emit_handler_dispatch(
    b: &mut FunctionBuilder,
    hp_val: ir::Value,
    entries: &[(usize, ir::Block)],
) {
    let targets: Vec<(i64, ir::Block)> =
        entries.iter().map(|(pc, blk)| (*pc as i64, *blk)).collect();
    dispatch_by_eq(b, hp_val, &targets);
}

/// Thin wrapper: converts sequential return blocks (0..N → Block) to the
/// unified dispatch format.
fn emit_return_dispatch(b: &mut FunctionBuilder, idx: ir::Value, targets: &[ir::Block]) {
    let targets: Vec<(i64, ir::Block)> = targets
        .iter()
        .enumerate()
        .map(|(i, &blk)| (i as i64, blk))
        .collect();
    dispatch_by_eq(b, idx, &targets);
}

// ── M2 Phase 5 Tier 2: Host-request yield (trampoline escape) ──────────────

/// Tag values for `host_request_tag` in JitContext.
/// Must match the variant ordering in `HostRequest` enum.
const HOST_REQ_CALL_HOST: i64 = 0;
#[allow(dead_code)] // reserved: ExecLang is not JIT-compiled (CRUSH-133)
const HOST_REQ_EXEC_LANG: i64 = 1;
const HOST_REQ_SPAWN: i64 = 2;
const HOST_REQ_GC: i64 = 3;
const HOST_REQ_IMPORT_VAR: i64 = 4;
#[allow(dead_code)] // reserved: `await` is now a no-op (returns the value), matching the VMs (issue #161/#251)
const HOST_REQ_AWAIT: i64 = 5;

/// Emit a host-request yield: save `next_pc` so the trampoline can resume
/// after the host processes the request, set `host_request_tag`, store null
/// result, and `return_()` to the host.
fn emit_host_yield(b: &mut FunctionBuilder, ctx: ir::Value, next_pc: usize, request_tag: i64) {
    // Save next_pc (the block offset to resume at)
    let spc_addr = iadd_imm(b, ctx, OFF_SAVED_PC);
    let spc_val = iconst(b, next_pc as i64);
    store(b, spc_addr, spc_val);

    // Set host_request_tag so the host knows which request variant to handle
    let req_addr = iadd_imm(b, ctx, OFF_HOST_REQUEST_TAG);
    let req_val = b.ins().iconst(ir::types::I32, request_tag);
    b.ins().store(MemFlagsData::trusted(), req_val, req_addr, 0);

    // Store null result (the host will populate result before resume)
    let null_val = iconst(b, TAG_NULL);
    sres(b, ctx, null_val);

    b.ins().return_(&[] as &[ir::Value]);
}

// ═══════════════════════════════════════════════════════════════════════════════
// Compile one instruction
// ═══════════════════════════════════════════════════════════════════════════════

/// Emit a call to the runtime helper function via `call_indirect`.
/// Does NOT check for errors — use `emit_helper_call_checked` for
/// helpers that can set `OFF_ERROR`.
fn emit_helper_call(
    b: &mut FunctionBuilder,
    ctx: ir::Value,
    opcode: i64,
    arg: i64,
    ptr_ty: types::Type,
    helper_sig: ir::SigRef,
) {
    let off_addr = iadd_imm(b, ctx, OFF_HELPER_FN);
    let helper_addr = load(b, off_addr);
    let callee = b.ins().bitcast(ptr_ty, MemFlagsData::new(), helper_addr);
    let op_val = iconst(b, opcode);
    let arg_val = iconst(b, arg);
    b.ins()
        .call_indirect(helper_sig, callee, &[ctx, op_val, arg_val]);
}

/// Emit a checked call to the runtime helper. After `call_indirect`,
/// loads `OFF_ERROR` and branches to a trap path if the helper set
/// the error flag (CRUSH-17 #2). Switches to the success block so
/// the caller continues naturally. The trap path stores null result
/// and returns.
fn emit_helper_call_checked(
    b: &mut FunctionBuilder,
    ctx: ir::Value,
    opcode: i64,
    arg: i64,
    ptr_ty: types::Type,
    helper_sig: ir::SigRef,
) {
    // Emit the call_indirect (same as emit_helper_call).
    emit_helper_call(b, ctx, opcode, arg, ptr_ty, helper_sig);

    // Load error flag and branch.
    // NOTE: error is i32, but we load I64 (8 bytes). Mask to low 32 bits
    // since the adjacent throw_consumed_handler field may be non-zero.
    let err_addr = iadd_imm(b, ctx, OFF_ERROR);
    let err_val_raw = b.ins().load(types::I64, MemFlagsData::new(), err_addr, 0);
    let err_mask = iconst(b, 0xFFFF_FFFFi64);
    let err_val = band(b, err_val_raw, err_mask);
    let zero = iconst(b, 0);
    let has_err = icmp_ne(b, err_val, zero);
    let ok_bb = b.create_block();
    let err_bb = b.create_block();
    b.ins().brif(
        has_err,
        err_bb,
        &[] as &[BlockArg],
        ok_bb,
        &[] as &[BlockArg],
    );

    // Error path: null result, halt.
    b.switch_to_block(err_bb);
    let null_val = iconst(b, TAG_NULL);
    sres(b, ctx, null_val);
    b.ins().return_(&[] as &[ir::Value]);
    b.seal_block(err_bb);

    // Success path: seal ok_bb before returning (matches do_cmp/math_unary
    // pattern — cranelift allows adding terminators after sealing).
    b.switch_to_block(ok_bb);
    b.seal_block(ok_bb);
}

#[allow(clippy::too_many_arguments)] // one codegen context, threaded per instruction
fn emit_one(
    b: &mut FunctionBuilder,
    ctx: ir::Value,
    global_idx: usize,
    instr: &FastInstr,
    clif: &HashMap<usize, ir::Block>,
    program: &LoweredProgram,
    return_blocks: &[ir::Block],
    call_idx_to_ret: &HashMap<usize, usize>,
    handler_entries: &[(usize, ir::Block)],
    _ptr_ty: types::Type,
    helper_sig: ir::SigRef,
    frame_locals: i64,
) -> Result<bool, CompileError> {
    use FastOp::*;
    match instr.op {
        PushInt => {
            // A constant outside the 48-bit payload can't be represented:
            // refuse the program (→ FastVM fallback) rather than truncate it.
            let Some(v) = crate::value::JitValue::try_int(instr.arg as i64) else {
                return Err(CompileError::Unsupported(vec![PushInt]));
            };
            let cv = iconst(b, v.0 as i64);
            push(b, ctx, cv);
        }
        PushFloat => {
            let cv = iconst(b, instr.arg as i64);
            push(b, ctx, cv);
        }
        PushBool => {
            let v = if instr.arg != 0 { TAG_TRUE } else { TAG_FALSE };
            let cv = iconst(b, v);
            push(b, ctx, cv);
        }
        PushNull => {
            let cv = iconst(b, TAG_NULL);
            push(b, ctx, cv);
        }
        Dup => {
            let v = peek(b, ctx, 0);
            push(b, ctx, v);
        }
        Pop => {
            pop(b, ctx);
        }
        Swap => {
            let a = peek(b, ctx, 0);
            let bv = peek(b, ctx, 1);
            poke(b, ctx, 1, a);
            poke(b, ctx, 0, bv);
        }

        Add => emit_add_fast(b, ctx, _ptr_ty, helper_sig),
        Sub => arith(b, ctx, true, false, _ptr_ty, helper_sig),
        Mul => arith(b, ctx, false, true, _ptr_ty, helper_sig),
        Div => arith(b, ctx, false, false, _ptr_ty, helper_sig),
        Mod => {
            let bv = pop(b, ctx);
            let a = pop(b, ctx);
            let ia = is_int(b, a);
            let ib = is_int(b, bv);
            let bi = band(b, ia, ib);
            let ibb = b.create_block();
            let fbb = b.create_block();
            let mbb = b.create_block();
            b.append_block_param(mbb, types::I64);
            b.ins()
                .brif(bi, ibb, &[] as &[BlockArg], fbb, &[] as &[BlockArg]);

            // Int mod: srem(a, b), guarding a zero divisor (srem traps in
            // hardware). CRUSH-213.
            b.switch_to_block(ibb);
            let av = eint(b, a);
            let bvv = eint(b, bv);
            let mrem = b.create_block();
            let zerr = b.create_block();
            let izero = iconst(b, 0);
            let izero_cond = icmp_eq(b, bvv, izero);
            b.ins().brif(
                izero_cond,
                zerr,
                &[] as &[BlockArg],
                mrem,
                &[] as &[BlockArg],
            );
            b.switch_to_block(zerr);
            serr_div_zero(b, ctx);
            let znv = iconst(b, TAG_NULL);
            b.ins().jump(mbb, &[BlockArg::Value(znv)]);
            b.seal_block(zerr);
            b.switch_to_block(mrem);
            let ri = srem(b, av, bvv);
            let rti = tint(b, ri);
            b.ins().jump(mbb, &[BlockArg::Value(rti)]);
            b.seal_block(mrem);

            // Float mod: not yet implemented (needs fmod which Cranelift lacks)
            b.switch_to_block(fbb);
            // Check if both are actually float
            let fa = is_float(b, a);
            let fb = is_float(b, bv);
            let bf = band(b, fa, fb);
            let ok = b.create_block();
            let err = b.create_block();
            b.ins()
                .brif(bf, ok, &[] as &[BlockArg], err, &[] as &[BlockArg]);

            b.switch_to_block(ok);
            let af = bf64(b, a);
            let bf2 = bf64(b, bv);
            // Guard a zero divisor (fdiv by zero would yield inf/NaN rather
            // than a runtime error). CRUSH-213.
            let mfmod = b.create_block();
            let zerrf = b.create_block();
            let fzero = b.ins().f64const(0.0);
            let fzero_cond = fcmp(b, FloatCC::Equal, bf2, fzero);
            b.ins().brif(
                fzero_cond,
                zerrf,
                &[] as &[BlockArg],
                mfmod,
                &[] as &[BlockArg],
            );
            b.switch_to_block(zerrf);
            serr_div_zero(b, ctx);
            let fznv = iconst(b, TAG_NULL);
            b.ins().jump(mbb, &[BlockArg::Value(fznv)]);
            b.seal_block(zerrf);
            b.switch_to_block(mfmod);
            // fmod(a, b) = a - trunc(a / b) * b
            let div = fdiv(b, af, bf2);
            // Compute trunc(div) via floor/ceil.
            // Band with sign_mask gives 0 or 0x8000...; select tests the LOW bit,
            // so we must icmp_ne to produce a proper bool before selecting.
            let div_bits = bi64(b, div);
            let sign_mask = iconst(b, (1u64 << 63) as i64);
            let is_neg_raw = band(b, div_bits, sign_mask);
            let zero = iconst(b, 0);
            let is_neg = icmp_ne(b, is_neg_raw, zero);
            let floor_v = b.ins().floor(div);
            let ceil_v = b.ins().ceil(div);
            let trunc_v = select(b, is_neg, ceil_v, floor_v);
            let prod = fmul(b, trunc_v, bf2);
            let rem = fsub(b, af, prod);
            let rfb = bi64(b, rem);
            b.ins().jump(mbb, &[BlockArg::Value(rfb)]);

            b.switch_to_block(err);
            serr(b, ctx);
            let nv = iconst(b, TAG_NULL);
            b.ins().jump(mbb, &[BlockArg::Value(nv)]);

            b.switch_to_block(mbb);
            push(b, ctx, b.block_params(mbb)[0]);

            b.seal_block(ibb);
            b.seal_block(fbb);
            b.seal_block(ok);
            b.seal_block(mfmod);
            b.seal_block(err);
            b.seal_block(mbb);
        }

        Neg => {
            let val = pop(b, ctx);
            let ii = is_int(b, val);
            let int_bb = b.create_block();
            let float_bb = b.create_block();
            let merge_bb = b.create_block();
            b.append_block_param(merge_bb, types::I64);
            b.ins()
                .brif(ii, int_bb, &[] as &[BlockArg], float_bb, &[] as &[BlockArg]);

            b.switch_to_block(int_bb);
            let ev = eint(b, val);
            let ne = ineg(b, ev);
            let r1 = tint(b, ne);
            b.ins().jump(merge_bb, &[BlockArg::Value(r1)]);

            b.switch_to_block(float_bb);
            let fv = bf64(b, val);
            let nf = fneg(b, fv);
            let r2 = bi64(b, nf);
            b.ins().jump(merge_bb, &[BlockArg::Value(r2)]);

            b.switch_to_block(merge_bb);
            push(b, ctx, b.block_params(merge_bb)[0]);

            b.seal_block(int_bb);
            b.seal_block(float_bb);
            b.seal_block(merge_bb);
        }

        // EQ/NE: inline fast path when both operands are TAG_INT (identical
        // 64-bit NaN-box representation iff equal); all other types delegate
        // to OP_CMP_EQUAL for canonical structural equality (CRUSH-215).
        Eq => emit_cmp_int_fast(b, ctx, IntCC::Equal, true, OP_CMP_EQUAL, 0, _ptr_ty, helper_sig),
        Ne => emit_cmp_int_fast(
            b,
            ctx,
            IntCC::NotEqual,
            true,
            OP_CMP_EQUAL,
            1,
            _ptr_ty,
            helper_sig,
        ),
        // Ordered comparison (LT/LE/GT/GE): inline fast path when both
        // operands are TAG_INT; floats/strings/errors delegate to
        // OP_CMP_ORDERED (0=LT, 1=LE, 2=GT, 3=GE).
        Lt => emit_cmp_int_fast(
            b,
            ctx,
            IntCC::SignedLessThan,
            false,
            OP_CMP_ORDERED,
            0,
            _ptr_ty,
            helper_sig,
        ),
        Le => emit_cmp_int_fast(
            b,
            ctx,
            IntCC::SignedLessThanOrEqual,
            false,
            OP_CMP_ORDERED,
            1,
            _ptr_ty,
            helper_sig,
        ),
        Gt => emit_cmp_int_fast(
            b,
            ctx,
            IntCC::SignedGreaterThan,
            false,
            OP_CMP_ORDERED,
            2,
            _ptr_ty,
            helper_sig,
        ),
        Ge => emit_cmp_int_fast(
            b,
            ctx,
            IntCC::SignedGreaterThanOrEqual,
            false,
            OP_CMP_ORDERED,
            3,
            _ptr_ty,
            helper_sig,
        ),

        And => {
            let bv = pop(b, ctx);
            let a = pop(b, ctx);
            let ta = truthy(b, ctx, a, _ptr_ty, helper_sig);
            let tb = truthy(b, ctx, bv, _ptr_ty, helper_sig);
            let r = band(b, ta, tb);
            let rv = tbool(b, r);
            push(b, ctx, rv);
        }
        Or => {
            let bv = pop(b, ctx);
            let a = pop(b, ctx);
            let ta = truthy(b, ctx, a, _ptr_ty, helper_sig);
            let tb = truthy(b, ctx, bv, _ptr_ty, helper_sig);
            let r = bor(b, ta, tb);
            let rv = tbool(b, r);
            push(b, ctx, rv);
        }
        Not => {
            let a = pop(b, ctx);
            let ta = truthy(b, ctx, a, _ptr_ty, helper_sig);
            let nb = lnot(b, ta);
            let rv = tbool(b, nb);
            push(b, ctx, rv);
        }

        Jump => {
            if let Some(&t) = clif.get(&(instr.arg as usize)) {
                dec_budget(b, ctx);
                b.ins().jump(t, &[] as &[BlockArg]);
                return Ok(true);
            }
        }
        JumpIf => {
            let cond = pop(b, ctx);
            let c = truthy(b, ctx, cond, _ptr_ty, helper_sig);
            let ft = global_idx + 1;
            if let (Some(&tb), Some(&eb)) = (clif.get(&(instr.arg as usize)), clif.get(&ft)) {
                dec_budget(b, ctx);
                b.ins()
                    .brif(c, tb, &[] as &[BlockArg], eb, &[] as &[BlockArg]);
                return Ok(true);
            }
        }
        JumpIfNot => {
            let cond = pop(b, ctx);
            let t = truthy(b, ctx, cond, _ptr_ty, helper_sig);
            let nb = lnot(b, t);
            let ft = global_idx + 1;
            if let (Some(&tb), Some(&eb)) = (clif.get(&(instr.arg as usize)), clif.get(&ft)) {
                dec_budget(b, ctx);
                b.ins()
                    .brif(nb, tb, &[] as &[BlockArg], eb, &[] as &[BlockArg]);
                return Ok(true);
            }
        }

        // ── Function calls ────────────────────────────────────────────────────
        Call => {
            let func_name = &program.symbols.strings[instr.arg as usize];
            if let Some(&(target_pc, _end_pc, _arity)) = program.symbols.functions.get(func_name) {
                // Arguments stay as the caller pushed them: last-to-first, so
                // the first one is on top for the callee's `store <param1>`.
                // This used to reverse them, mirroring FastVM's Call — both
                // bound multi-argument calls backwards (CRUSH-138).

                // Guard: check call-stack depth before pushing. Frames
                // 0..max_frames fit in the shared `locals` array (and in
                // `call_stack`); the callee goes in frame `cst + 1`, so the
                // call is allowed only while `cst + 1 < max_frames`.
                // Unsigned, so a corrupted huge `cst` is refused too.
                let max_frames =
                    ((JIT_MAX_LOCALS as i64) / frame_locals).min(JIT_MAX_CALL_DEPTH as i64);
                if max_frames < 2 {
                    // No room for a callee frame: run the program on FastVM.
                    return Err(CompileError::Unsupported(vec![Call]));
                }
                let cst_addr = iadd_imm(b, ctx, OFF_CALL_STACK_TOP);
                let cst = load(b, cst_addr);
                let limit = iconst(b, max_frames - 1);
                let overflow = icmp(b, IntCC::UnsignedGreaterThanOrEqual, cst, limit);
                let ok_bb = b.create_block();
                let overflow_bb = b.create_block();
                b.ins().brif(
                    overflow,
                    overflow_bb,
                    &[] as &[BlockArg],
                    ok_bb,
                    &[] as &[BlockArg],
                );

                // Overflow path: set error, store null result, halt
                b.switch_to_block(overflow_bb);
                serr(b, ctx);
                let null_val = iconst(b, TAG_NULL);
                sres(b, ctx, null_val);
                b.ins().return_(&[] as &[ir::Value]);
                b.seal_block(overflow_bb);

                // Normal path: push frame and jump to callee.
                // Locals are frame-relative (lload/lstore uses
                // call_stack_top as frame index), so no explicit
                // save/restore is needed.
                b.switch_to_block(ok_bb);
                b.seal_block(ok_bb);
                let ret_idx = call_idx_to_ret.get(&global_idx).copied().unwrap_or(0);
                push_frame(b, ctx, ret_idx as i64);
                // The callee's frame starts unassigned (CRUSH-zorro-55).
                unassign_frame(b, ctx, program, target_pc, _end_pc, frame_locals);

                dec_budget(b, ctx);
                if let Some(&target_block) = clif.get(&target_pc) {
                    b.ins().jump(target_block, &[] as &[BlockArg]);
                    return Ok(true);
                }
            }
            // Fallback: function not resolved
            let cv = iconst(b, TAG_NULL);
            push(b, ctx, cv);
        }

        Return => {
            let val = pop(b, ctx);
            // Check if call_stack is empty (top-level return or handler after unwind).
            // When Throw unwinds the call stack via OP_THROW, call_stack_top can
            // become 0, so Return must behave like Halt: store result and exit.
            let cst_addr = iadd_imm(b, ctx, OFF_CALL_STACK_TOP);
            let cst = load(b, cst_addr);
            let zero = iconst(b, 0);
            let is_top = icmp_eq(b, cst, zero);

            let top_bb = b.create_block();
            let ret_bb = b.create_block();
            b.ins().brif(
                is_top,
                top_bb,
                &[] as &[BlockArg],
                ret_bb,
                &[] as &[BlockArg],
            );

            // Top-level return (no caller) — behave like Halt
            b.switch_to_block(top_bb);
            sres(b, ctx, val);
            b.ins().return_(&[] as &[ir::Value]);

            // Normal return — pop frame and dispatch to caller.
            b.switch_to_block(ret_bb);
            let ret_idx = pop_frame(b, ctx);
            push(b, ctx, val);
            emit_return_dispatch(b, ret_idx, return_blocks);

            b.seal_block(top_bb);
            b.seal_block(ret_bb);
            return Ok(true);
        }

        Halt => {
            let val = pop(b, ctx);
            sres(b, ctx, val);
            b.ins().return_(&[] as &[ir::Value]);
            return Ok(true);
        }
        Nop => {}

        LoadLocal => {
            let v = lload(b, ctx, instr.arg as usize, frame_locals);
            push(b, ctx, v);
        }
        StoreLocal => {
            let v = pop(b, ctx);
            lstore(b, ctx, instr.arg as usize, v, frame_locals);
        }
        LoadLocalChecked => {
            // A slot past this frame's share of the locals array would alias
            // the next frame's, so its sentinel can't be trusted: leave the
            // function to FastVM (CRUSH-zorro-55).
            if instr.arg >= frame_locals as u64 {
                return Err(CompileError::Unsupported(vec![LoadLocalChecked]));
            }
            let v = lload(b, ctx, instr.arg as usize, frame_locals);
            let sentinel = iconst(b, TAG_UNASSIGNED);
            let unassigned = icmp_eq(b, v, sentinel);
            let ok_bb = b.create_block();
            let err_bb = b.create_block();
            b.ins().brif(
                unassigned,
                err_bb,
                &[] as &[BlockArg],
                ok_bb,
                &[] as &[BlockArg],
            );

            // Unassigned: fail with the VMs' message, null result, halt.
            b.switch_to_block(err_bb);
            emit_helper_call(
                b,
                ctx,
                OP_UNINIT_LOAD,
                instr.arg as i64,
                _ptr_ty,
                helper_sig,
            );
            let null_val = iconst(b, TAG_NULL);
            sres(b, ctx, null_val);
            b.ins().return_(&[] as &[ir::Value]);
            b.seal_block(err_bb);

            b.switch_to_block(ok_bb);
            b.seal_block(ok_bb);
            push(b, ctx, v);
        }

        // ── Stack manipulation ─────────────────────────────────────────────
        Rot => {
            // [a, b, c] -> [b, c, a]
            let a = peek(b, ctx, 2);
            let bv = peek(b, ctx, 1);
            let c = peek(b, ctx, 0);
            poke(b, ctx, 2, bv);
            poke(b, ctx, 1, c);
            poke(b, ctx, 0, a);
        }
        Pick => {
            let n = stack_depth_arg(instr)?;
            let v = peek(b, ctx, n);
            push(b, ctx, v);
        }

        // ── Bitwise ────────────────────────────────────────────────────────
        // Not JIT-compiled (#425, ruling H1): the inline code worked on raw
        // 48-bit tags with no operand type check (a float's bits were
        // and-ed) and shifted by any count. `JitEngine` falls back to FastVM,
        // which has the canonical i64 semantics.
        op @ (BitAnd | BitOr | BitXor | BitNot | Shl | Shr) => {
            return Err(CompileError::Unsupported(vec![op]));
        }

        // ── Loop control ───────────────────────────────────────────────────
        Break | Continue => {
            if let Some(&t) = clif.get(&(instr.arg as usize)) {
                dec_budget(b, ctx);
                b.ins().jump(t, &[] as &[BlockArg]);
                return Ok(true);
            }
        }

        // ── Math ───────────────────────────────────────────────────────────
        MathSqrt => math_unary(b, ctx, MathOp::Sqrt),
        MathAbs => math_unary(b, ctx, MathOp::Abs),
        MathRound => math_unary(b, ctx, MathOp::Round),
        MathFloor => math_unary(b, ctx, MathOp::Floor),
        MathCeil => math_unary(b, ctx, MathOp::Ceil),
        // Not JIT-compiled: there is no pow helper yet, and a placeholder
        // result would differ from FastVM. `JitEngine` falls back to FastVM.
        MathPow => return Err(CompileError::Unsupported(vec![MathPow])),

        // ── Arena-dependent ops (Phase 3b: runtime helpers) ─────────────────
        PushStr => emit_helper_call(b, ctx, OP_PUSH_STR, instr.arg as i64, _ptr_ty, helper_sig), // M2 Phase 6: infallible — arena alloc never errors

        // Not JIT-compiled: `Roll n` moves the value n deep to the top (the
        // stack keeps its height), which needs a variable-length shift; a
        // copy would leave the stack one slot taller than FastVM's.
        // `JitEngine` falls back to FastVM.
        Roll => return Err(CompileError::Unsupported(vec![Roll])),

        MakeList => emit_helper_call(b, ctx, OP_MAKE_LIST, instr.arg as i64, _ptr_ty, helper_sig),
        MakeMap => emit_helper_call(b, ctx, OP_MAKE_MAP, instr.arg as i64, _ptr_ty, helper_sig),
        Index => emit_helper_call_checked(b, ctx, OP_INDEX, 0, _ptr_ty, helper_sig),
        Len => emit_helper_call_checked(b, ctx, OP_LEN, 0, _ptr_ty, helper_sig),
        TypeOf => emit_helper_call(b, ctx, OP_TYPEOF, 0, _ptr_ty, helper_sig),
        NewArray => emit_helper_call(b, ctx, OP_NEW_ARRAY, instr.arg as i64, _ptr_ty, helper_sig), // M2 Phase 6: infallible
        ArrayPush => emit_helper_call(b, ctx, OP_ARRAY_PUSH, 0, _ptr_ty, helper_sig),
        ArrayPop => emit_helper_call(b, ctx, OP_ARRAY_POP, 0, _ptr_ty, helper_sig),
        // Checked: pop on a non-array stops the run here, like FastVM.
        ArrayPopValue => {
            emit_helper_call_checked(b, ctx, OP_ARRAY_POP_VALUE, 0, _ptr_ty, helper_sig)
        }
        CallArrayMember => {
            let packed = ((instr.arg2 as i64) << 32) | (instr.arg as i64 & 0xffff_ffff);
            emit_helper_call_checked(b, ctx, OP_CALL_ARRAY_MEMBER, packed, _ptr_ty, helper_sig)
        }
        ArrSet => emit_helper_call_checked(b, ctx, OP_ARR_SET, 0, _ptr_ty, helper_sig),

        StrContains => emit_helper_call(b, ctx, OP_STR_CONTAINS, 0, _ptr_ty, helper_sig),
        StrStartsWith => emit_helper_call(b, ctx, OP_STR_STARTS_WITH, 0, _ptr_ty, helper_sig),
        StrEndsWith => emit_helper_call(b, ctx, OP_STR_ENDS_WITH, 0, _ptr_ty, helper_sig),
        StrToUpper => emit_helper_call(b, ctx, OP_STR_TO_UPPER, 0, _ptr_ty, helper_sig),
        StrToLower => emit_helper_call(b, ctx, OP_STR_TO_LOWER, 0, _ptr_ty, helper_sig),
        StrTrim => emit_helper_call(b, ctx, OP_STR_TRIM, 0, _ptr_ty, helper_sig),
        StrSplit => emit_helper_call(b, ctx, OP_STR_SPLIT, 0, _ptr_ty, helper_sig),
        StrReplace => emit_helper_call(b, ctx, OP_STR_REPLACE, 0, _ptr_ty, helper_sig),
        StrJoin => emit_helper_call(b, ctx, OP_STR_JOIN, 0, _ptr_ty, helper_sig),

        Cast => emit_helper_call(b, ctx, OP_CAST, instr.arg as i64, _ptr_ty, helper_sig),
        NewTuple => emit_helper_call(b, ctx, OP_NEW_TUPLE, instr.arg as i64, _ptr_ty, helper_sig), // M2 Phase 6: infallible
        NewList => emit_helper_call(b, ctx, OP_NEW_LIST, instr.arg as i64, _ptr_ty, helper_sig), // M2 Phase 6: infallible
        NewVector => emit_helper_call(b, ctx, OP_NEW_VECTOR, instr.arg as i64, _ptr_ty, helper_sig), // M2 Phase 6: infallible
        NewSet => emit_helper_call(b, ctx, OP_NEW_SET, instr.arg as i64, _ptr_ty, helper_sig), // M2 Phase 6: infallible
        MakeRange => emit_helper_call(b, ctx, OP_MAKE_RANGE, 0, _ptr_ty, helper_sig),

        TuplePush => emit_helper_call(b, ctx, OP_TUPLE_PUSH, 0, _ptr_ty, helper_sig),
        ListPush => emit_helper_call(b, ctx, OP_LIST_PUSH, 0, _ptr_ty, helper_sig),
        VectorPush => emit_helper_call(b, ctx, OP_VECTOR_PUSH, 0, _ptr_ty, helper_sig),
        SetPush => emit_helper_call(b, ctx, OP_SET_PUSH, 0, _ptr_ty, helper_sig),
        MapKeys => emit_helper_call(b, ctx, OP_MAP_KEYS, 0, _ptr_ty, helper_sig),
        GetField => emit_helper_call(b, ctx, OP_GET_FIELD, instr.arg as i64, _ptr_ty, helper_sig),
        // Checked: a write to a sealed Kind's undeclared field is an error (COSM K1.4).
        SetField => {
            emit_helper_call_checked(b, ctx, OP_SET_FIELD, instr.arg as i64, _ptr_ty, helper_sig)
        }
        NewObj => emit_helper_call(b, ctx, OP_NEW_OBJ, 0, _ptr_ty, helper_sig), // M2 Phase 6: infallible
        NewStruct => emit_helper_call(b, ctx, OP_NEW_STRUCT, instr.arg as i64, _ptr_ty, helper_sig), // M2 Phase 6: infallible
        StrSim => emit_helper_call(b, ctx, OP_STR_SIM, 0, _ptr_ty, helper_sig),

        EnterTry => emit_helper_call(b, ctx, OP_ENTER_TRY, instr.arg as i64, _ptr_ty, helper_sig),
        ExitTry => emit_helper_call(b, ctx, OP_EXIT_TRY, 0, _ptr_ty, helper_sig),

        Throw => {
            // 1. Call runtime helper — pops error, walks handler stack, sets ctx.error
            //    and ctx.handler_pc (if handler found).
            emit_helper_call(b, ctx, OP_THROW, 0, _ptr_ty, helper_sig);

            // 2. Load ctx.error WITHOUT trusted flag to prevent Cranelift from
            //    reordering this load before the call_indirect.
            //    (trusted() loads can be hoisted past calls; we MUST see the
            //     value written by the helper.)
            //
            //    NOTE: error is i32 at OFF_ERROR, but we load I64 (8 bytes).
            //    The adjacent 4 bytes at OFF_ERROR+4 is throw_consumed_handler.
            //    Mask the low 32 bits to isolate the error value (CRUSH-17 #6).
            let err_addr = iadd_imm(b, ctx, OFF_ERROR);
            let err_val_raw = b.ins().load(types::I64, MemFlagsData::new(), err_addr, 0);
            let err_mask = iconst(b, 0xFFFF_FFFFi64);
            let err_val = band(b, err_val_raw, err_mask);
            let found = iconst(b, 2);
            let handler_found = icmp_eq(b, err_val, found);

            let dispatch_bb = b.create_block();
            let return_bb = b.create_block();
            b.ins().brif(
                handler_found,
                dispatch_bb,
                &[] as &[BlockArg],
                return_bb,
                &[] as &[BlockArg],
            );

            // 3. Handler found — clear ONLY error flag (i32, 4 bytes),
            //    preserving throw_consumed_handler (offset OFF_ERROR+4) for ExitTry.
            b.switch_to_block(dispatch_bb);
            let err_addr2 = iadd_imm(b, ctx, OFF_ERROR);
            let zero_i32 = b.ins().iconst(types::I32, 0);
            b.ins()
                .store(MemFlagsData::trusted(), zero_i32, err_addr2, 0);
            let hp_addr = iadd_imm(b, ctx, OFF_HANDLER_PC);
            let hp_val = b.ins().load(types::I64, MemFlagsData::new(), hp_addr, 0);
            emit_handler_dispatch(b, hp_val, handler_entries);

            // 4. No handler — return null
            b.switch_to_block(return_bb);
            let null_val = iconst(b, TAG_NULL);
            sres(b, ctx, null_val);
            b.ins().return_(&[] as &[ir::Value]);

            // Seal the throw blocks
            b.seal_block(dispatch_bb);
            b.seal_block(return_bb);

            return Ok(true);
        }

        CapCall => {
            // Push argc onto JIT stack as a properly tagged int, then call helper with cap_idx
            let argc_val = (instr.arg2 as u64) & 0xFFFF;
            let cv = iconst(b, (TAG_INT as u64 | argc_val) as i64);
            push(b, ctx, cv);
            emit_helper_call_checked(b, ctx, OP_CAP_CALL, instr.arg as i64, _ptr_ty, helper_sig);
        }

        // ── M2 Phase 5 Tier 2: Host-request yield ops (trampoline escape) ──
        // These opcodes save the resume PC, signal the host via host_request_tag,
        // and return. The host processes the request and calls resume() to continue.
        CallHost => {
            emit_host_yield(b, ctx, global_idx + 1, HOST_REQ_CALL_HOST);
            return Ok(true);
        }
        // Not compiled (CRUSH-133, #73): the yield carried only a tag — no
        // language, code or variables — so nothing could service it, and a
        // string result resumed as null. Refusing it here sends the program
        // to the FastVM fallback, which yields a full
        // `HostRequest::ExecLang { lang, code, variables }`.
        ExecLang => return Err(CompileError::Unsupported(vec![ExecLang])),
        Spawn => {
            emit_host_yield(b, ctx, global_idx + 1, HOST_REQ_SPAWN);
            return Ok(true);
        }
        Gc => {
            emit_host_yield(b, ctx, global_idx + 1, HOST_REQ_GC);
            return Ok(true);
        }
        ImportVar => {
            emit_host_yield(b, ctx, global_idx + 1, HOST_REQ_IMPORT_VAR);
            return Ok(true);
        }
        Await => {
            // issue #161/#251: `await` on a non-handle (no `spawn` — refused at
            // lowering) leaves the awaited value in place: `await v` returns `v`
            // (JS semantics), matching the scheduler and portable VM, which
            // never error on a non-handle `await`.
        }

        // Remaining unimplemented ops: refuse to compile (no silent null fabrication).
        op => {
            return Err(CompileError::Unsupported(vec![op]));
        }
    }
    Ok(false)
}

// ── Arithmetic dispatch ─────────────────────────────────────────────────────

fn arith(
    b: &mut FunctionBuilder,
    ctx: ir::Value,
    sub: bool,
    mul: bool,
    _ptr_ty: types::Type,
    _helper_sig: ir::SigRef,
) {
    let bv = pop(b, ctx);
    let a = pop(b, ctx);
    let ia = is_int(b, a);
    let ib = is_int(b, bv);
    let bi = band(b, ia, ib);
    let ibb = b.create_block();
    let fbb = b.create_block();
    let mb = b.create_block();
    // `sub=false, mul=false` is Div (Add is handled via OP_ADD_STR).
    let is_div = !sub && !mul;
    b.append_block_param(mb, types::I64);

    // Sub/Mul/Div: 2-way branch (int vs float).
    // Add is handled directly in emit_one via OP_ADD_STR.
    b.ins()
        .brif(bi, ibb, &[] as &[BlockArg], fbb, &[] as &[BlockArg]);

    // ── Integer path with overflow checking (Bug 3) ────────────────────
    b.switch_to_block(ibb);
    let av = eint(b, a);
    let bv2 = eint(b, bv);
    // Div guards a zero divisor before `sdiv`: the instruction traps in
    // hardware (SIGILL/SIGFPE) instead of raising a runtime error. CRUSH-213.
    let idiv = b.create_block();
    if is_div {
        let zero = iconst(b, 0);
        let is_zero = icmp_eq(b, bv2, zero);
        let zerr = b.create_block();
        b.ins()
            .brif(is_zero, zerr, &[] as &[BlockArg], idiv, &[] as &[BlockArg]);
        b.switch_to_block(zerr);
        serr_div_zero(b, ctx);
        let nv = iconst(b, TAG_NULL);
        b.ins().jump(mb, &[BlockArg::Value(nv)]);
        b.seal_block(zerr);
    } else {
        b.ins().jump(idiv, &[] as &[BlockArg]);
    }
    b.switch_to_block(idiv);
    // Compute the full i64 result, then check it fits the 48-bit int
    // payload: overflow = result != sign_extend(low48). This works for add,
    // sub, mul, and div uniformly — except that a product of two 48-bit
    // values can wrap i64 itself, so for mul also require the high half of
    // the 128-bit product to be the low half's sign extension.
    let ri = if sub {
        isub(b, av, bv2)
    } else if mul {
        imul(b, av, bv2)
    } else {
        sdiv(b, av, bv2)
    };
    let shifted = ishl_imm(b, ri, 16);
    let low48 = sshr_imm(b, shifted, 16);
    let mut of_cond = icmp(b, IntCC::NotEqual, ri, low48);
    if mul {
        let hi = b.ins().smulhi(av, bv2);
        let sign = sshr_imm(b, ri, 63);
        let wrapped = icmp(b, IntCC::NotEqual, hi, sign);
        of_cond = bor(b, of_cond, wrapped);
    }
    let iok = b.create_block();
    let ierr = b.create_block();
    b.ins()
        .brif(of_cond, ierr, &[] as &[BlockArg], iok, &[] as &[BlockArg]);

    b.switch_to_block(iok);
    let rti = tint(b, ri);
    b.ins().jump(mb, &[BlockArg::Value(rti)]);
    b.seal_block(iok);

    b.switch_to_block(ierr);
    serr_arith_overflow(b, ctx);
    let nv = iconst(b, TAG_NULL);
    b.ins().jump(mb, &[BlockArg::Value(nv)]);
    b.seal_block(ierr);

    // ── Float / mixed int+float path (Bug 2: int→float promotion) ─────
    b.switch_to_block(fbb);
    let fa = is_float(b, a);
    let fb = is_float(b, bv);
    // Accept if both are numeric (int or float). Mixed int+float promotes
    // int to float (FastVM parity).
    let a_num = bor(b, ia, fa);
    let b_num = bor(b, ib, fb);
    let both_numeric = band(b, a_num, b_num);
    let ok = b.create_block();
    let err = b.create_block();
    b.ins().brif(
        both_numeric,
        ok,
        &[] as &[BlockArg],
        err,
        &[] as &[BlockArg],
    );

    b.switch_to_block(ok);
    // Convert each operand to f64: float → bitcast, int → extract+fcvt.
    let a_int2 = eint(b, a);
    let a_fcvt = b.ins().fcvt_from_sint(types::F64, a_int2);
    let a_bits = bf64(b, a);
    let af = select(b, fa, a_bits, a_fcvt);
    let b_int2 = eint(b, bv);
    let b_fcvt = b.ins().fcvt_from_sint(types::F64, b_int2);
    let b_bits = bf64(b, bv);
    let bf2 = select(b, fb, b_bits, b_fcvt);
    // Div guards a zero divisor: `fdiv` by zero would silently yield `inf`
    // where every other engine raises a runtime error. CRUSH-213.
    let fdiv_ok = b.create_block();
    if is_div {
        let zero_f = b.ins().f64const(0.0);
        let is_zero = fcmp(b, FloatCC::Equal, bf2, zero_f);
        let zerr = b.create_block();
        b.ins().brif(
            is_zero,
            zerr,
            &[] as &[BlockArg],
            fdiv_ok,
            &[] as &[BlockArg],
        );
        b.switch_to_block(zerr);
        serr_div_zero(b, ctx);
        let nv = iconst(b, TAG_NULL);
        b.ins().jump(mb, &[BlockArg::Value(nv)]);
        b.seal_block(zerr);
    } else {
        b.ins().jump(fdiv_ok, &[] as &[BlockArg]);
    }
    b.switch_to_block(fdiv_ok);
    let rf = if sub {
        fsub(b, af, bf2)
    } else if mul {
        fmul(b, af, bf2)
    } else {
        fdiv(b, af, bf2)
    };
    let rfb = bi64(b, rf);
    b.ins().jump(mb, &[BlockArg::Value(rfb)]);
    b.seal_block(fdiv_ok);

    // ── Non-numeric fallback (Bug 4: string concat via helper) ─────────
    b.switch_to_block(err);
    serr(b, ctx);
    let nv = iconst(b, TAG_NULL);
    b.ins().jump(mb, &[BlockArg::Value(nv)]);

    b.switch_to_block(mb);
    push(b, ctx, b.block_params(mb)[0]);

    b.seal_block(ibb);
    b.seal_block(idiv);
    b.seal_block(fbb);
    b.seal_block(ok);
    b.seal_block(err);
    b.seal_block(mb);
}

// ── Math helpers ───────────────────────────────────────────────────────────

enum MathOp {
    Sqrt,
    Abs,
    Round,
    Floor,
    Ceil,
}

/// Apply a unary math function: pop val, dispatch int/float, push float result.
fn math_unary(b: &mut FunctionBuilder, ctx: ir::Value, op: MathOp) {
    let val = pop(b, ctx);
    let is_i = is_int(b, val);
    let ibb = b.create_block();
    let fbb = b.create_block();
    let mbb = b.create_block();
    b.append_block_param(mbb, types::I64);
    b.ins()
        .brif(is_i, ibb, &[] as &[BlockArg], fbb, &[] as &[BlockArg]);

    b.switch_to_block(ibb);
    let ev = eint(b, val);
    let as_f64 = b.ins().fcvt_from_sint(types::F64, ev);
    let rf = math_apply_f64(b, as_f64, &op);
    let rfb = bi64(b, rf);
    b.ins().jump(mbb, &[BlockArg::Value(rfb)]);

    b.switch_to_block(fbb);
    let fv = bf64(b, val);
    let rf2 = math_apply_f64(b, fv, &op);
    let rfb2 = bi64(b, rf2);
    b.ins().jump(mbb, &[BlockArg::Value(rfb2)]);

    b.switch_to_block(mbb);
    push(b, ctx, b.block_params(mbb)[0]);

    b.seal_block(ibb);
    b.seal_block(fbb);
    b.seal_block(mbb);
}

/// Apply a f64 unary math operation via CLIF instructions.
fn math_apply_f64(b: &mut FunctionBuilder, v: ir::Value, op: &MathOp) -> ir::Value {
    match op {
        MathOp::Sqrt => b.ins().sqrt(v),
        MathOp::Abs => b.ins().fabs(v),
        MathOp::Round => b.ins().nearest(v),
        MathOp::Floor => b.ins().floor(v),
        MathOp::Ceil => b.ins().ceil(v),
    }
}

// ── Inline int-int fast paths for Add and Comparisons ──────────────────────

/// Inline `int + int` fast path with 48-bit overflow check; falls back to
/// `OP_ADD_STR` for floats, strings, arrays, or type errors.
fn emit_add_fast(
    b: &mut FunctionBuilder,
    ctx: ir::Value,
    ptr_ty: types::Type,
    helper_sig: ir::SigRef,
) {
    let bv = pop(b, ctx);
    let a = pop(b, ctx);
    let ia = is_int(b, a);
    let ib = is_int(b, bv);
    let both_int = band(b, ia, ib);

    let int_bb = b.create_block();
    let slow_bb = b.create_block();
    let merge_bb = b.create_block();
    b.ins()
        .brif(both_int, int_bb, &[] as &[BlockArg], slow_bb, &[] as &[BlockArg]);

    // Fast path: 48-bit signed integer addition with overflow check.
    b.switch_to_block(int_bb);
    let av = eint(b, a);
    let bvv = eint(b, bv);
    let ri = iadd(b, av, bvv);
    let shifted = ishl_imm(b, ri, 16);
    let low48 = sshr_imm(b, shifted, 16);
    let of_cond = icmp(b, IntCC::NotEqual, ri, low48);
    let ok_bb = b.create_block();
    let err_bb = b.create_block();
    b.ins()
        .brif(of_cond, err_bb, &[] as &[BlockArg], ok_bb, &[] as &[BlockArg]);

    b.switch_to_block(ok_bb);
    let rti = tint(b, ri);
    push(b, ctx, rti);
    b.ins().jump(merge_bb, &[] as &[BlockArg]);
    b.seal_block(ok_bb);

    b.switch_to_block(err_bb);
    serr_arith_overflow(b, ctx);
    let nv = iconst(b, TAG_NULL);
    push(b, ctx, nv);
    b.ins().jump(merge_bb, &[] as &[BlockArg]);
    b.seal_block(err_bb);
    b.seal_block(int_bb);

    // Slow path: float/string/array/error via OP_ADD_STR.
    b.switch_to_block(slow_bb);
    push(b, ctx, a);
    push(b, ctx, bv);
    emit_helper_call(b, ctx, OP_ADD_STR, 0, ptr_ty, helper_sig);
    b.ins().jump(merge_bb, &[] as &[BlockArg]);
    b.seal_block(slow_bb);

    b.switch_to_block(merge_bb);
    b.seal_block(merge_bb);
}

/// Inline `int <cmp> int` fast path; falls back to `helper_op` (`OP_CMP_EQUAL`
/// or `OP_CMP_ORDERED`) for floats, strings, refs, mixed numeric, or errors.
#[allow(clippy::too_many_arguments)]
fn emit_cmp_int_fast(
    b: &mut FunctionBuilder,
    ctx: ir::Value,
    cc: IntCC,
    raw_tag_eq: bool,
    helper_op: i64,
    selector: i64,
    ptr_ty: types::Type,
    helper_sig: ir::SigRef,
) {
    let bv = pop(b, ctx);
    let a = pop(b, ctx);
    let ia = is_int(b, a);
    let ib = is_int(b, bv);
    let both_int = band(b, ia, ib);

    let int_bb = b.create_block();
    let slow_bb = b.create_block();
    let merge_bb = b.create_block();
    b.ins()
        .brif(both_int, int_bb, &[] as &[BlockArg], slow_bb, &[] as &[BlockArg]);

    b.switch_to_block(int_bb);
    let cond = if raw_tag_eq {
        // Two TAG_INT values have identical 64-bit representations iff equal.
        icmp(b, cc, a, bv)
    } else {
        let av = eint(b, a);
        let bvv = eint(b, bv);
        icmp(b, cc, av, bvv)
    };
    let res = tbool(b, cond);
    push(b, ctx, res);
    b.ins().jump(merge_bb, &[] as &[BlockArg]);
    b.seal_block(int_bb);

    b.switch_to_block(slow_bb);
    push(b, ctx, a);
    push(b, ctx, bv);
    emit_helper_call(b, ctx, helper_op, selector, ptr_ty, helper_sig);
    b.ins().jump(merge_bb, &[] as &[BlockArg]);
    b.seal_block(slow_bb);

    b.switch_to_block(merge_bb);
    b.seal_block(merge_bb);
}
