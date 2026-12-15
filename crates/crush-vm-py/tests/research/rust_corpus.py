import crush_vm, sys
C = {}
def case(name, src): C[name]=src
case("fn+println", 'fn main() { println!("hi {}", 1 + 2); }')
case("let/mut/arith", 'fn main() { let mut x: i64 = 5; x += 3; println!("{}", x * 2); }')
case("fn call/return", 'fn add(a: i64, b: i64) -> i64 { a + b }\nfn main() { println!("{}", add(2, 3)); }')
case("if/else", 'fn main() { let x = 5; if x > 3 { println!("big"); } else { println!("small"); } }')
case("while", 'fn main() { let mut i = 0; let mut t = 0; while i < 10 { t += i; i += 1; } println!("{}", t); }')
case("for range", 'fn main() { let mut t = 0; for i in 0..10 { t += i; } println!("{}", t); }')
case("loop/break", 'fn main() { let mut i = 0; loop { i += 1; if i == 5 { break; } } println!("{}", i); }')
case("recursion", 'fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n-1) + fib(n-2) } }\nfn main() { println!("{}", fib(15)); }')
case("struct+impl", 'struct P { x: i64, y: i64 }\nimpl P { fn sum(&self) -> i64 { self.x + self.y } }\nfn main() { let p = P { x: 1, y: 2 }; println!("{}", p.sum()); }')
case("enum+match", 'enum S { A, B(i64) }\nfn main() { let s = S::B(4); match s { S::A => println!("a"), S::B(n) => println!("b{}", n) } }')
case("match int/wild", 'fn main() { let n = 3; match n { 1 => println!("one"), 3 => println!("three"), _ => println!("other") } }')
case("Option/Some/None", 'fn f(x: i64) -> Option<i64> { if x > 0 { Some(x) } else { None } }\nfn main() { match f(2) { Some(v) => println!("{}", v), None => println!("none") } }')
case("Result/?", 'fn f(x: i64) -> Result<i64, String> { if x > 0 { Ok(x) } else { Err("neg".to_string()) } }\nfn g() -> Result<i64, String> { let v = f(1)?; Ok(v + 1) }\nfn main() { println!("{:?}", g()); }')
case("closure", 'fn main() { let k = 3; let f = |x: i64| x * k; println!("{}", f(4)); }')
case("Vec push/index/len", 'fn main() { let mut v = Vec::new(); v.push(1); v.push(2); println!("{} {}", v.len(), v[1]); }')
case("vec! + iter().sum", 'fn main() { let v = vec![1, 2, 3]; let s: i64 = v.iter().sum(); println!("{}", s); }')
case("iter map/collect", 'fn main() { let v: Vec<i64> = vec![1,2,3].iter().map(|x| x * 2).collect(); println!("{:?}", v); }')
case("for in vec", 'fn main() { let v = vec![1,2,3]; let mut t = 0; for x in v { t += x; } println!("{}", t); }')
case("HashMap", 'use std::collections::HashMap;\nfn main() { let mut m = HashMap::new(); m.insert("a", 1); println!("{:?}", m.get("a")); }')
case("String push_str/format!", 'fn main() { let mut s = String::new(); s.push_str("ab"); let t = format!("{}-{}", s, 1); println!("{}", t); }')
case("&str methods", 'fn main() { let s = "Hello"; println!("{} {}", s.len(), s.to_uppercase()); }')
case("trait + impl", 'trait T { fn n(&self) -> i64; }\nstruct A;\nimpl T for A { fn n(&self) -> i64 { 7 } }\nfn main() { let a = A; println!("{}", a.n()); }')
case("generic fn", 'fn id<T>(x: T) -> T { x }\nfn main() { println!("{}", id(5)); }')
case("tuple", 'fn main() { let t = (1, 2); println!("{}", t.0 + t.1); }')
case("array literal/index", 'fn main() { let a = [1, 2, 3]; println!("{}", a[2]); }')
case("const/static", 'const N: i64 = 4;\nfn main() { println!("{}", N * 2); }')
case("f64 math", 'fn main() { let x: f64 = 2.0; println!("{}", x * 1.5); }')
case("shadow/block expr", 'fn main() { let x = 1; let x = { let y = x + 1; y * 2 }; println!("{}", x); }')
case("mod", 'mod m { pub fn f() -> i64 { 3 } }\nfn main() { println!("{}", m::f()); }')
case("&mut ref param", 'fn inc(x: &mut i64) { *x += 1; }\nfn main() { let mut a = 1; inc(&mut a); println!("{}", a); }')
case("impl Trait / dyn / Box", 'trait T { fn n(&self) -> i64; }\nstruct A;\nimpl T for A { fn n(&self) -> i64 { 1 } }\nfn main() { let b: Box<dyn T> = Box::new(A); println!("{}", b.n()); }')
case("lifetimes", 'fn pick<\'a>(a: &\'a str, _b: &\'a str) -> &\'a str { a }\nfn main() { println!("{}", pick("x", "y")); }')
case("macro_rules!", 'macro_rules! sq { ($x:expr) => { $x * $x }; }\nfn main() { println!("{}", sq!(3)); }')
case("unsafe block", 'fn main() { let x = 1; unsafe { println!("{}", x); } }')
case("extern \"C\" decl", 'extern "C" { fn getpid() -> i32; }\nfn main() { unsafe { println!("{}", getpid()); } }')
case("std::fs::read_to_string", 'fn main() { let s = std::fs::read_to_string("/etc/hostname").unwrap(); println!("{}", s); }')
case("std::env::var", 'fn main() { println!("{:?}", std::env::var("HOME")); }')
case("std::process::Command", 'fn main() { let o = std::process::Command::new("id").output(); println!("{:?}", o.is_ok()); }')
case("include_str!", 'fn main() { let s = include_str!("/etc/hostname"); println!("{}", s); }')
case("env!", 'fn main() { println!("{}", env!("HOME")); }')
case("std::io::stdin", 'fn main() { let mut s = String::new(); std::io::stdin().read_line(&mut s).unwrap(); println!("{}", s); }')
case("thread::spawn", 'fn main() { let h = std::thread::spawn(|| 1); println!("{}", h.join().unwrap()); }')
case("Rc/RefCell", 'use std::rc::Rc; use std::cell::RefCell;\nfn main() { let r = Rc::new(RefCell::new(1)); *r.borrow_mut() += 1; println!("{}", r.borrow()); }')
case("u8/overflow wrap", 'fn main() { let x: u8 = 255; println!("{}", x.wrapping_add(1)); }')
case("panic!", 'fn main() { panic!("boom"); }')
case("syntax error", 'fn main( { ')
if __name__=="__main__":
    ok=0
    for name, src in C.items():
        try:
            blob = crush_vm.compile_walked("rust", src)
        except Exception as e:
            print(f"{name:28s} COMPILE-ERR  {str(e).replace(chr(10),' ')[:110]}"); continue
        try:
            r = crush_vm.run_blob(blob, max_steps=2_000_000)
            print(f"{name:28s} RUN-OK       {r['output'].strip()!r} rv={r['return_value']!r}"); ok+=1
        except BaseException as e:
            print(f"{name:28s} RUN-ERR      {str(e).replace(chr(10),' ')[:130]}")
