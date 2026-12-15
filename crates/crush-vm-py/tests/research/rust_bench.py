import crush_vm, time, statistics as st
N=21
RS = {
"fib(20)": 'fn fib(n: i64) -> i64 { if n < 2 { n } else { fib(n-1) + fib(n-2) } }\nfn main() { println!("{}", fib(20)); }',
"loop sum 1e5": 'fn main() { let mut i = 0; let mut t = 0; while i < 100000 { t += i; i += 1; } println!("{}", t); }',
"string build 2000": 'fn main() { let mut s = "x"; let mut i = 0; while i < 2000 { s = s + "x"; i += 1; } println!("{}", len(s)); }',
}
CR0 = {
"fib(20)": 'fn fib(n: int) -> int { if n < 2 { return n } return fib(n-1) + fib(n-2) }\nprint(fib(20))\n',
"loop sum 1e5": 'let mut i = 0\nlet mut t = 0\nwhile i < 100000 { t = t + i\n i = i + 1 }\nprint(t)\n',
"string build 2000": 'let mut s = ""\nlet mut i = 0\nwhile i < 2000 { s = s + "x"\n i = i + 1 }\nprint(len(s))\n',
}
CR = {
"fib(20)": 'fn fib(n) {\n if n < 2 { return n }\n return fib(n - 1) + fib(n - 2)\n}\nfn main() { print(fib(20)) }',
"loop sum 1e5": 'fn main() {\n let i = 0\n let t = 0\n while i < 100000 {\n t = t + i\n i = i + 1\n }\n print(t)\n}',
"string build 2000": 'fn main() {\n let s = ""\n let i = 0\n while i < 2000 {\n s = s + "x"\n i = i + 1\n }\n print(len(s))\n}',
}
def fib(n): return n if n<2 else fib(n-1)+fib(n-2)
def lsum():
    i=t=0
    while i<100000: t+=i; i+=1
    return t
def sb():
    s=""; i=0
    while i<2000: s=s+"x"; i+=1
    return len(s)
PY={"fib(20)":lambda:fib(20),"loop sum 1e5":lsum,"string build 2000":sb}
def med(f):
    ts=[]
    for _ in range(N):
        t=time.perf_counter(); f(); ts.append((time.perf_counter()-t)*1e3)
    return st.median(ts)
for k in RS:
    row=[k]
    try:
        b=crush_vm.compile_walked("rust",RS[k]); o=crush_vm.run_blob(b,max_steps=10**9)["output"].strip()
        row.append(f"rust-walked {med(lambda: crush_vm.run_blob(b,max_steps=10**9)):.2f} ms (out {o})")
    except Exception as e: row.append("rust ERR "+str(e)[:90])
    try:
        b=crush_vm.compile_source(CR[k]); o=crush_vm.run_blob(b,max_steps=10**9)["output"].strip()
        row.append(f"crush {med(lambda: crush_vm.run_blob(b,max_steps=10**9)):.2f} ms (out {o})")
    except Exception as e: row.append("crush ERR "+str(e)[:90])
    row.append(f"cpython {med(PY[k]):.3f} ms")
    if k=="fib(20)":
        try: row.append(f"compile_rust {med(lambda: crush_vm.compile_walked('rust',RS[k])):.2f} ms")
        except: pass
    print(" | ".join(row))
