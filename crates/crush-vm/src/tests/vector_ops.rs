//! `VEC_ADD` / `VEC_DOT` / `MAT_MUL` are exact or loud on both VMs
//! (CRUSH-zorro-53). They read a non-number as 0.0 and cut mismatched operands
//! to the shorter one.

use super::*;
use crate::vm::VmError;

/// The CVM1 assembly that pushes the array literal `v`.
fn push(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Array(items) => {
            let mut out: String = items.iter().map(push).collect();
            out.push_str(&format!("NEW_ARRAY {}\n", items.len()));
            out
        }
        other => match other.as_str() {
            Some(s) => format!("PUSH_STR {s:?}\n"),
            None => format!("PUSH {other}\n"),
        },
    }
}

fn both(op: &str, a: &str, b: &str) -> Result<String, String> {
    let lit = |s: &str| push(&serde_json::from_str(s).unwrap());
    let p = assemble(&format!("{}{}{op}\nHALT\n", lit(a), lit(b)), None, None).unwrap();
    let top = |r: Result<crate::vm::VmResult, VmError>| {
        r.map(|r| r.stack.last().unwrap().to_string())
            .map_err(|e| e.to_string())
    };
    let scheduler = top(run(&p, &Quotas::default()));
    let portable = top(crate::portable_vm::PortableVm::new(p.clone()).run());
    assert_eq!(scheduler, portable, "{a} {op} {b}: the VMs disagree");
    scheduler
}

#[test]
fn numbers_give_the_exact_result() {
    for (op, a, b, want) in [
        ("VEC_ADD", "[1, 2]", "[10, 20]", "[11.0, 22.0]"),
        ("VEC_ADD", "[]", "[]", "[]"),
        ("VEC_DOT", "[1, 2, 3]", "[4, 5, 6]", "32.0"),
        ("VEC_DOT", "[]", "[]", "0.0"),
        (
            "MAT_MUL",
            "[[1, 2], [3, 4]]",
            "[[5, 6], [7, 8]]",
            "[[19.0, 22.0], [43.0, 50.0]]",
        ),
        ("MAT_MUL", "[[1, 2, 3]]", "[[1], [2], [3]]", "[[14.0]]"),
        ("MAT_MUL", "[]", "[]", "[]"),
    ] {
        assert_eq!(both(op, a, b).as_deref(), Ok(want), "{a} {op} {b}");
    }
}

#[test]
fn an_element_that_is_not_a_number_is_an_error() {
    for (op, a, b, want) in [
        (
            "VEC_ADD",
            "[1, 2]",
            r#"["x", 10]"#,
            "VEC_ADD: right operand, element 0: expected a number, got str",
        ),
        (
            "VEC_DOT",
            "[1, 2]",
            r#"[5, "y"]"#,
            "VEC_DOT: right operand, element 1: expected a number, got str",
        ),
        (
            "MAT_MUL",
            r#"[[1, "z"]]"#,
            "[[1], [2]]",
            "MAT_MUL: left operand, row 0, element 1: expected a number, got str",
        ),
        (
            "MAT_MUL",
            "[1, 2]",
            "[[1], [2]]",
            "MAT_MUL: left operand, row 0 must be an array, got int",
        ),
        (
            "VEC_ADD",
            "3",
            "[1]",
            "VEC_ADD: left operand must be an array, got int",
        ),
    ] {
        assert_eq!(both(op, a, b), Err(want.to_string()), "{a} {op} {b}");
    }
}

#[test]
fn operands_that_do_not_fit_are_an_error() {
    for (op, a, b, want) in [
        (
            "VEC_ADD",
            "[1, 2, 3]",
            "[1, 10]",
            "VEC_ADD: lengths differ: 3 and 2",
        ),
        (
            "VEC_DOT",
            "[1, 2]",
            "[5, 6, 7]",
            "VEC_DOT: lengths differ: 2 and 3",
        ),
        (
            "MAT_MUL",
            "[[1, 2, 3]]",
            "[[1], [2]]",
            "MAT_MUL: inner dimensions differ: left has 3 columns, right has 2 rows",
        ),
        (
            "MAT_MUL",
            "[[1, 2], [3]]",
            "[[1], [2]]",
            "MAT_MUL: left operand, row 1 has 1 elements, row 0 has 2",
        ),
        (
            "MAT_MUL",
            "[[1, 2]]",
            "[[1, 2], [3]]",
            "MAT_MUL: right operand, row 1 has 1 elements, row 0 has 2",
        ),
        (
            "MAT_MUL",
            "[]",
            "[[1]]",
            "MAT_MUL: inner dimensions differ: left has 0 columns, right has 1 rows",
        ),
    ] {
        assert_eq!(both(op, a, b), Err(want.to_string()), "{a} {op} {b}");
    }
}

/// CVM1 assembly has no float literal, so floats are checked on the kernel.
#[test]
fn floats_mix_with_ints() {
    let v = |xs: &[Value]| Value::new_array(xs.to_vec());
    let got = crate::vector_ops::vec_add(
        &v(&[Value::Int(1), Value::Float(2.5)]),
        &v(&[Value::Float(0.25), Value::Int(20)]),
    );
    assert_eq!(got.unwrap().to_string(), "[1.25, 22.5]");
}
