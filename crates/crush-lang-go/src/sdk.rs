//! Go SDK �� full pipeline from Go source to CVM1 execution.
#![cfg(test)]

use crush_walker_core::{AdapterRegistry, LanguageAdapter};

pub fn run_go(source: &str) -> anyhow::Result<String> {
    let adapter = crate::GoAdapter;
    let (_, cast) = adapter
        .walk(source, "test.go")
        .map_err(|e| anyhow::anyhow!("go->CAST: {e}"))?;
    let mut compiler = crush_frontend::compiler::Compiler::new();
    let casm = compiler
        .compile(cast)
        .map_err(|e| anyhow::anyhow!("CAST->CASM: {e}"))?;
    let vm_prog = crush_lang_sdk::compile::casm_to_vm(&casm)
        .map_err(|e| anyhow::anyhow!("CASM->CVM1: {e}"))?;
    use crush_vm::host::{HostCap, HostCapSpec, HostCaps};
    let mut host_caps = HostCaps::new();
    struct NopCap {
        name: String,
    }
    impl HostCap for NopCap {
        fn spec(&self) -> HostCapSpec {
            HostCapSpec {
                name: self.name.clone(),
                argc: None,
                returns: true,
            }
        }
        fn call(&self, _: Vec<crush_vm::vm::Value>) -> Result<Option<crush_vm::vm::Value>, String> {
            Ok(Some(crush_vm::vm::Value::Null))
        }
    }
    for name in &["__crush_assign__", "append", "push"] {
        host_caps.register(Box::new(NopCap {
            name: name.to_string(),
        }));
    }
    let quotas = crush_vm::vm::Quotas {
        max_steps: 10_000_000,
        ..Default::default()
    };
    let result = crush_vm::vm::run_with_caps(&vm_prog, &quotas, Some(&host_caps))
        .map_err(|e| anyhow::anyhow!("CVM1: {e}"))?;
    Ok(result.output.trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_go_compile() {
        assert!(run_go("package main\nfunc main() { var x int = 42; }").is_ok());
    }
    #[test]
    fn test_go_registry() {
        let mut r = AdapterRegistry::new();
        r.register(Box::new(crate::GoAdapter));
        assert!(r.walk("package main\nfunc main() {}", "test.go").is_ok());
    }

    fn output(body: &str) -> String {
        run_go(&format!("package main\nfunc main() {{\n{body}\n}}\n")).unwrap()
    }

    // Expected values are what `go run` prints.
    #[test]
    fn compound_assignment_uses_the_old_value() {
        assert_eq!(
            output("i := 5\ni += 2\nfmt.Println(i)\ni -= 9\nfmt.Println(i)\ni *= 7\nfmt.Println(i)\ni /= 4\nfmt.Println(i)\ni %= 2\nfmt.Println(i)"),
            "7\n-2\n-14\n-3\n-1"
        );
        assert_eq!(
            output("b := 6\nb |= 1\nfmt.Println(b)\nb &= 3\nfmt.Println(b)\nb ^= 1\nfmt.Println(b)\nb <<= 4\nfmt.Println(b)\nb >>= 1\nfmt.Println(b)"),
            "7\n3\n2\n32\n16"
        );
        assert_eq!(output("s := \"a\"\ns += \"b\"\nfmt.Println(s)"), "ab");
        assert_eq!(
            output("t := 0\nfor i := 0; i < 10; i += 3 {\n t += i\n}\nfmt.Println(t)"),
            "18"
        );
        let err = run_go("package main\nfunc main() {\n a := 7\n a &^= 2\n}\n").unwrap_err();
        assert!(err.to_string().contains("not supported"), "{err}");
    }

    #[test]
    fn parallel_assignment_evaluates_every_value_first() {
        assert_eq!(
            output("a, b := 1, 2\na, b = b, a\nfmt.Println(a)\nfmt.Println(b)"),
            "2\n1"
        );
        assert_eq!(
            output("a, b := 0, 1\nfor i := 0; i < 10; i++ {\n a, b = b, a + b\n}\nfmt.Println(a)"),
            "55"
        );
        assert_eq!(
            output("x := 1\nx, y := 5, x\nfmt.Println(x)\nfmt.Println(y)"),
            "5\n1"
        );
    }
}
