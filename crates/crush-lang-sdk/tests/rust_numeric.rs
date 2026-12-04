//! xps-8: exercise the numeric boundary through the public SDK.
#![cfg(all(feature = "polyglot-rust", feature = "stdlib"))]

use crush_lang_sdk::{HostCapsBuilder, Runtime, compile::compile_rust_source};

#[test]
fn literal_cast_result_can_participate_in_integer_arithmetic() {
    let program = compile_rust_source(
        "fn main() { let a = 255u8 as i8 as i64; let b = 300i64 as u8; println!(\"{} {}\", a / 2, b / 3); }",
    ).unwrap();
    let result = Runtime::new()
        .with_host_caps(HostCapsBuilder::new().stdlib(true).build())
        .run(&program)
        .unwrap();
    // Integer truncating division distinguishes real Int values from a
    // float result which merely prints like an integer before further use.
    assert_eq!(result.output, "0 14\n");
}

#[test]
fn cast_of_effectful_operand_runs_once() {
    let source = "fn tick() -> i64 { println!(\"called\"); 300 }\nfn main() { println!(\"{}\", tick() as u8); }";
    let program = compile_rust_source(source).unwrap();
    let result = Runtime::new()
        .with_host_caps(HostCapsBuilder::new().stdlib(true).build())
        .run(&program)
        .unwrap();
    assert_eq!(result.output, "called\n44\n");
}

#[test]
fn unproven_returns_and_call_arguments_cannot_enter_a_cast() {
    for source in [
        "fn bad(n: i64) -> i64 { n + 1 } fn main() { println!(\"{}\", bad(9223372036854775807) as u8); }",
        "fn main() { let mut n = 300i64; n = 400; println!(\"{}\", n as u8); }",
    ] {
        let error = format!("{:#}", compile_rust_source(source).unwrap_err());
        let (boundary, ticket) = ("unsupported Rust numeric operation at", "CRUSH-xps-8");
        assert!(
            error.contains(boundary) && error.contains(ticket),
            "{error}"
        );
    }
}

#[test]
fn narrow_overflow_wraps_like_rustc_release() {
    // CRUSH-xps-8: `rustc -O` wraps narrow arithmetic at the operand's width;
    // the guest computes in i64, so the typed operation lowers with the
    // shared cast normalization instead of printing the widened value (260
    // where rustc prints 4). The wrap flows through casts and call
    // arguments, which now see a proven canonical producer.
    for (source, expected) in [
        (
            "fn bump(n: u8) -> u8 { n + 10 } fn main() { println!(\"{}\", bump(250)); }",
            "4\n",
        ),
        (
            "fn bump(n: u8) -> u8 { n + 10 } fn main() { println!(\"{}\", bump(250) as u16); }",
            "4\n",
        ),
        (
            "fn cast(n: u8) -> i64 { n as i64 } fn bump(n: u8) -> u8 { n + 10 } fn main() { println!(\"{}\", cast(bump(250))); }",
            "4\n",
        ),
        (
            "fn __crush_rust_value__(n: u8) -> u8 { n + 10 } fn main() { println!(\"{}\", __crush_rust_value__(250) as u16); }",
            "4\n",
        ),
        // i32/u32 wrap at width too (#624): the guest computes in i64, so
        // the typed operation normalizes through the shared cast intrinsic.
        (
            "fn f(a: i32, b: i32) -> i32 { a + b } fn main() { println!(\"{}\", f(2147483600, 100)); }",
            "-2147483596\n",
        ),
        (
            "fn f(a: u32, b: u32) -> u32 { a + b } fn main() { println!(\"{}\", f(4294967290, 10)); }",
            "4\n",
        ),
        (
            "fn f(a: i32, b: i32) -> i32 { a * b } fn main() { println!(\"{}\", f(65536, 65536)); }",
            "0\n",
        ),
    ] {
        let program = compile_rust_source(source).unwrap();
        let result = Runtime::new()
            .with_host_caps(HostCapsBuilder::new().stdlib(true).build())
            .run(&program)
            .unwrap();
        assert_eq!(result.output, expected, "{source}");
    }
}

const NL: &str = "\n";

#[test]
fn wrapping_methods_wrap_at_their_width_like_rustc_release() {
    // CRUSH-xps-8: `wrapping_*` is total arithmetic — rustc defines it to
    // wrap at the operand's width, so the guest must do exactly that.
    // `wrapping_div(MIN, -1)` is MIN (the one division rustc allows to
    // overflow); `wrapping_neg(MIN)` is MIN; shifts mask the count like
    // every other shift. Values are the rustc -O outputs of the corpus
    // fixture of the same family.
    for (source, expected) in [
        (
            r#"fn add(a: i32, b: i32) -> i32 { a.wrapping_add(b) } fn main() { println!("{}", add(2147483647, 1)); }"#,
            format!("-2147483648{NL}"),
        ),
        (
            r#"fn main() { println!("{}", (-2147483648i32).wrapping_neg()); }"#,
            format!("-2147483648{NL}"),
        ),
        (
            r#"fn main() { println!("{}", (-2147483648i32).wrapping_div(-1)); }"#,
            format!("-2147483648{NL}"),
        ),
        (
            r#"fn main() { println!("{}", (1i32).wrapping_shl(33)); }"#,
            format!("2{NL}"),
        ),
        (
            r#"fn main() { println!("{}", (200u8).wrapping_mul(2)); }"#,
            format!("144{NL}"),
        ),
        (
            // u32*u32 past the guest i64 wraps mod 2^32 (the #651 review).
            r#"fn main() { println!("{}", 4294967295u32.wrapping_mul(4294967295)); }"#,
            format!("1{NL}"),
        ),
        (
            r#"fn mul(a: u32, b: u32) -> u32 { a.wrapping_mul(b) } fn main() { println!("{}", mul(4294967294, 4294967294)); }"#,
            format!("4{NL}"),
        ),
        (
            // i64 `<<` wraps at the sign bit like rustc -O.
            r#"fn main() { println!("{}", 1i64 << 63); }"#,
            format!("-9223372036854775808{NL}"),
        ),
        (
            r#"fn main() { println!("{}", (-9223372036854775808i64).wrapping_shl(1)); }"#,
            format!("0{NL}"),
        ),
    ] {
        let program = compile_rust_source(source).unwrap();
        let result = Runtime::new()
            .with_host_caps(HostCapsBuilder::new().stdlib(true).build())
            .run(&program)
            .unwrap();
        assert_eq!(result.output, expected, "{source}");
    }
    // An unsuffixed receiver is E0689 in rustc — inherent methods need a
    // concrete type, the i32 fallback never rescues one, bare literal or
    // fallback-bound variable alike — and an i64 receiver has no width below
    // the guest's own i64. Both are refused loudly, never wrapped somewhere
    // else.
    for source in [
        r#"fn main() { println!("{}", 2147483647.wrapping_add(1)); }"#,
        r#"fn main() { let n = 1i64; println!("{}", n.wrapping_add(1)); }"#,
    ] {
        let error = format!("{:#}", compile_rust_source(source).unwrap_err());
        let needle = if source.contains("2147483647.wrapping_add") {
            "ambiguous numeric type"
        } else {
            "needs a narrow integer receiver"
        };
        assert!(
            error.contains(needle) && error.contains("CRUSH-xps-8") && error.contains(" at 1:"),
            "{source}: {error}"
        );
    }
}

#[test]
fn crush_arithmetic_keeps_its_existing_policy() {
    let program =
        crush_lang_sdk::compile::compile_source("crush", "fn main() { return 300 + 10; }").unwrap();
    assert_eq!(
        Runtime::new().run(&program).unwrap().return_value,
        Some(crush_lang_sdk::Value::Int(310))
    );
}

#[test]
fn bounded_unsigned_operations_refuse_unrepresentable_results() {
    for source in [
        "fn high(n: u64) -> u64 { n + 1 } fn main() { println!(\"{}\", high(9223372036854775807)); }",
        "fn low(n: u64) -> u64 { n - 1 } fn main() { println!(\"{}\", low(0)); }",
        "fn main() { let n = 5u64; println!(\"{}\", !n); }",
        "fn main() { println!(\"{}\", 2u64.pow(63)); }",
        "fn main() { let n: usize = 70000; println!(\"{}\", n as i64); }",
        "fn main() { let n = 65535usize; println!(\"{}\", n + 1); }",
    ] {
        let error = format!("{:#}", compile_rust_source(source).unwrap_err());
        assert!(
            error.contains(if source.contains(".pow(") {
                "CRUSH-xps-13"
            } else {
                "CRUSH-xps-8"
            }) && error.contains(" at 1:"),
            "{error}"
        );
    }
}
