//! The cycle collector (`crush_vm::cycles`): values that only reach
//! themselves are freed on both VMs, and values still in use are never
//! touched, also when it collects at every instruction.

use crush_vm::cycles;
use crush_vm::portable_vm::PortableVm;
use crush_vm::{Quotas, run};

fn compile(source: &str) -> crush_vm::bytecode::Program {
    let casm = crush_frontend::compile_crush_source(source).expect("compile");
    crush_lang_sdk::compile::casm_to_vm(&casm).expect("lower")
}

/// Output on the scheduler and on the portable VM (which must agree), and
/// how many containers the collector freed and failed to see on this thread.
fn both(source: &str) -> (String, u64, u64) {
    let program = compile(source);
    cycles::reset_stats();
    let native = run(&program, &Quotas::default()).expect("scheduler").output;
    let portable = PortableVm::new(program).run().expect("portable").output;
    assert_eq!(portable, native, "portable VM and scheduler disagree");
    let s = cycles::stats();
    (native, s.freed, s.untracked)
}

const CYCLES: &str = r#"
struct Node { v: int, peer: int }
fn main() {
  let n = 0
  let i = 0
  while i < 3000 {
    let a = [i]
    a.push(a)
    let m = {"v": i}
    m.me = m
    let f = null
    f = |k| {
      if k <= 0 { return 0 }
      return 1 + f(k - 1)
    }
    let x = Node { v: 1, peer: 0 }
    let y = Node { v: 2, peer: x }
    x.peer = y
    n = n + len(a) + m.v + f(2) + x.peer.v
    i = i + 1
  }
  print(n)
}
"#;

#[test]
fn cycles_are_freed_on_both_vms() {
    cycles::set_enabled(true);
    let (out, freed, untracked) = both(CYCLES);
    assert_eq!(out, "4516500\n");
    // Per iteration and VM: the array, the map, the closure and its cell,
    // and the two records.
    assert!(freed >= 2 * 6 * 3000, "freed {freed}");
    assert_eq!(untracked, 0, "a container was made without Value::new_*");
}

#[test]
fn live_cycles_keep_their_contents_under_stress() {
    cycles::set_enabled(true);
    cycles::set_stress(true);
    let src = r#"
fn main() {
  let keep = []
  let i = 0
  while i < 200 {
    let a = [i, "s"]
    a.push(a)
    keep.push(a)
    let m = {"k": i}
    m.self = m
    a.push(m)
    i = i + 1
  }
  let total = 0
  for a in keep {
    total = total + a[0] + a[2][0] + a[3].self.self.k
  }
  let counter = 0
  let bump = || {
    counter = counter + 1
    return counter
  }
  bump()
  bump()
  print(total)
  print(bump())
  print(len(keep[199]))
}
"#;
    let (out, _freed, untracked) = both(src);
    cycles::set_stress(false);
    assert_eq!(out, "59700\n3\n4\n");
    assert_eq!(untracked, 0);
}

#[test]
fn off_switch_gives_the_same_output() {
    cycles::set_enabled(false);
    let (off, freed, _) = both(CYCLES);
    cycles::set_enabled(true);
    let (on, _, _) = both(CYCLES);
    assert_eq!(freed, 0);
    assert_eq!(off, on);
}

#[test]
fn parallel_map_results_are_registered() {
    cycles::set_enabled(true);
    let src = r#"
fn main() {
  let xs = []
  let i = 0
  while i < 2000 {
    xs.push(i)
    i = i + 1
  }
  let r = parallel_map(xs, |x| {
    return [x, [x]]
  })
  for a in r {
    a.push(a)
  }
  print(len(r))
}
"#;
    let program = compile(src);
    cycles::reset_stats();
    let out = run(&program, &Quotas::default()).expect("scheduler").output;
    let s = cycles::stats();
    assert_eq!(out, "2000\n");
    // Each result array is a cycle once it holds itself; its inner array goes
    // with it. Both came back from a worker and must be registered.
    assert!(s.freed >= 2000, "freed {}", s.freed);
    assert_eq!(s.untracked, 0, "a parallel_map result was not registered");
}
