//! Crush names may use letters of any script. A function name also travels
//! through CVM1 assembly text on its way to bytecode, and the assembler used
//! to take ASCII only: `加` compiled to CASM and then failed with
//! `invalid function name "加"`.

use crush_lang_sdk::compile::casm_to_vm;
use crush_vm::{Program, Quotas, assemble, disassemble};

fn compile(source: &str) -> Program {
    let casm = crush_frontend::compile_crush_source(source).expect("frontend");
    casm_to_vm(&casm).expect("assemble")
}

fn output(program: &Program) -> String {
    crush_vm::run(program, &Quotas::default())
        .expect("run")
        .output
}

/// The program prints `expected`, and still does once its bytecode has been
/// disassembled and assembled again.
fn assert_prints(source: &str, expected: &str) {
    let program = compile(source);
    assert_eq!(output(&program), expected, "{source}");
    let again = assemble(&disassemble(&program), None, None).expect("reassemble");
    assert_eq!(output(&again), expected, "reassembled: {source}");
}

#[test]
fn functions() {
    assert_prints("函数 加(甲, 乙) { 返回 甲 + 乙 }\nprint(加(2, 3))\n", "5\n");
    assert_prints(
        "fn café(n) { return n + 1 }\nfn cafe(n) { return n }\nprint(café(1))\nprint(cafe(1))\n",
        "2\n1\n",
    );
}

#[test]
fn methods_and_their_type() {
    assert_prints(
        "struct 点 { x: int }\nimpl 点 { fn 和(self, n) { return self.x + n } }\n\
         let p = 点 { x: 4 }\nprint(p.和(5))\n",
        "9\n",
    );
}

/// Words whose letters are joined by a combining mark: the virama in Nepali
/// and Bengali, the nukta in Hindi.
#[test]
fn names_with_combining_marks() {
    assert_prints("let नमस्ते = 1\nprint(नमस्ते)\n", "1\n");
    assert_prints(
        "karya जोड्नु(पहिलो, दोस्रो) { return पहिलो + दोस्रो }\nprint(जोड्नु(2, 3))\n",
        "5\n",
    );
    assert_prints(
        "struct विद्यार्थी { उम्र: int }\n\
         impl विद्यार्थी { fn वृद्धि(self) { return self.उम्र + 1 } }\n\
         let क = विद्यार्थी { उम्र: 9 }\nprint(क.वृद्धि())\n",
        "10\n",
    );
    assert_prints("let বন্ধু = 2\nlet लड़का = 3\nprint(বন্ধু + लड़का)\n", "5\n");
}

#[test]
fn a_name_cannot_start_with_a_combining_mark() {
    for source in ["let \u{94d}क = 1\n", "let \u{301}a = 1\n"] {
        assert!(
            crush_frontend::compile_crush_source(source).is_err(),
            "{source:?}"
        );
    }
}

#[test]
fn a_name_that_is_not_an_identifier_is_still_refused() {
    for name in ["2加", "加-一", "加😀", ".加", "\u{94d}क"] {
        let err = assemble(&format!(".func {name}\nHALT\n"), None, None)
            .expect_err(name)
            .to_string();
        assert!(err.contains("invalid function name"), "{name}: {err}");
    }
}
