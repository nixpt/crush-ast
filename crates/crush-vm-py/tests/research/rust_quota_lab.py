import subprocess, sys, textwrap, time
def child(name, rust, runkw="max_steps=10**7", timeout=90):
    code = f'''
import resource; resource.setrlimit(resource.RLIMIT_AS,(3<<30,3<<30))
import crush_vm
src = {rust!r}
try:
    b = crush_vm.compile_walked("rust", src)
except Exception as e:
    print("COMPILE-ERR", str(e)[:140]); raise SystemExit(0)
try:
    r = crush_vm.run_blob(b, {runkw})
    print("RAN", repr(r["output"][:60]))
except BaseException as e:
    print(type(e).__name__, str(e)[:140])
'''
    t=time.time()
    try:
        p = subprocess.run([sys.executable,"-I","-c",code],capture_output=True,text=True,timeout=timeout)
        err = (" | "+" ".join(p.stderr.strip().splitlines()[:1])) if p.returncode else ""
        print(f"[{name}] rc={p.returncode} ({time.time()-t:.1f}s) {p.stdout.strip()}{err[:120]}")
    except subprocess.TimeoutExpired: print(f"[{name}] TIMEOUT")
child("infinite loop, max_steps=100000", 'fn main() { let mut i = 0; loop { i += 1; } }', "max_steps=100000")
child("println with allowed_caps=[]", 'fn main() { println!("x"); }', "allowed_caps=[]")
child("println with allowed_caps=[io.print]", 'fn main() { println!("x"); }', 'allowed_caps=["io.print"]')
child("ai_synthesize (ungranted)", 'fn main() { let r = ai_synthesize("hello"); println!("{}", r); }')
child("ai_semantic_match (ungranted)", 'fn main() { let r = ai_semantic_match("a","b"); println!("{}", r); }')
child("make_range(0,4e9)", 'fn main() { let r = make_range(0, 4000000000); println!("{}", len(r)); }', "max_steps=1000")
child("range(0,4e9)", 'fn main() { let r = range(0, 4000000000); println!("{}", len(r)); }', "max_steps=1000")
child("cyclic via arr_set + print", 'fn main() { let a = [1, 2]; arr_set(a, 0, a); println!("{:?}", a); }', "max_steps=1000")
child("cyclic via arr_set + println {}", 'fn main() { let a = [1, 2]; arr_set(a, 0, a); println!("{}", a); }', "max_steps=1000")
child("cyclic then drop only", 'fn main() { let a = [1, 2]; arr_set(a, 0, a); }', "max_steps=1000")
child("deep nesting 1e6", 'fn main() { let mut a = [0]; let mut i = 0; while i < 1000000 { a = [a]; i += 1; } println!("done"); }', "max_steps=10**8", 120)
child("string doubling x40 via format!", 'fn main() { let mut s = "xxxxxxxxxxxxxxxx".to_string(); let mut i = 0; while i < 40 { s = format!("{}{}", s, s); i += 1; } println!("1"); }', "max_steps=10**5")
child("string doubling x40 via +", 'fn main() { let mut s = "xxxxxxxxxxxxxxxx"; let mut i = 0; while i < 40 { s = s + s; i += 1; } println!("1"); }', "max_steps=10**5")
child("unsafe", 'fn main() { unsafe { println!("x"); } }')
child("deep recursion fn", 'fn f(n: i64) -> i64 { if n == 0 { 0 } else { 1 + f(n - 1) } }\nfn main() { println!("{}", f(100000)); }', "max_steps=10**8")
