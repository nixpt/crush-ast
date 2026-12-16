"""CRUSH-PYHOST research script. Reproduces a number or finding in docs/research/CRUSH-PYHOST.md.
Run with the wheel installed (maturin develop --release) in a venv: python -I <script>.
Quota / resource escape review of run_blob (children run under RLIMIT_AS=3GiB, they may abort or segfault by design).
"""
import os; os.makedirs("/tmp/crush_pyhost_lab/data", exist_ok=True)
import subprocess, sys, textwrap, time
def child(name, code, timeout=60, as_gb=3):
    pre = f"import resource; resource.setrlimit(resource.RLIMIT_AS,({as_gb}<<30,{as_gb}<<30))\n"
    t=time.time()
    try:
        p = subprocess.run([sys.executable, "-I", "-c", pre+textwrap.dedent(code)], capture_output=True, text=True, timeout=timeout)
        out=(p.stdout.strip()+" "+' | '.join(p.stderr.strip().splitlines()[:2]) if p.stderr.strip() else p.stdout.strip())[:230]
        print(f"[{name}] rc={p.returncode} ({time.time()-t:.1f}s) {out}")
    except subprocess.TimeoutExpired: print(f"[{name}] TIMEOUT {timeout}s")
H = "import crush_vm\ndef run(src, **kw): return crush_vm.run_blob(crush_vm.compile_source(src), **kw)\n"
child("steps: infinite loop, max_steps=100000", H+'''
try: run("fn main() {\\n let i = 0\\n while true { i = i + 1 }\\n}", max_steps=100000)
except Exception as e: print(str(e)[:80])''')
child("steps: 8 tasks x 400k steps each, max_steps=1M (does the budget cover spawned tasks?)", H+'''
src = """fn work(x) {
    let i = 0
    while i < 400000 { i = i + 1 }
    return i
}
fn main() {
    let r = parallel_map([1,2,3,4,5,6,7,8], |x| => work(x))
    print(len(r))
}"""
try: print(run(src, max_steps=1000000)["output"], "steps reported:", run(src, max_steps=1000000)["steps"])
except Exception as e: print(str(e)[:120])''')
child("memory: string doubling x40 (tiny step count) under 3 GiB RLIMIT_AS", H+'''
src = """fn main() {
    let s = "xxxxxxxxxxxxxxxx"
    let i = 0
    while i < 40 { s = s + s
        i = i + 1 }
    print(1)
}"""
try: print(run(src, max_steps=1000)["output"])
except BaseException as e: print(type(e).__name__, str(e)[:100])''')
child("memory: make_range(0, 4e9)", H+'''
try: print(run("fn main() {\\n let r = make_range(0, 4000000000)\\n print(1)\\n}", max_steps=1000)["output"])
except BaseException as e: print(type(e).__name__, str(e)[:100])''')
child("output quota: max_output=1000 but block prints 50 MB (host executor)", H+'''
import resource
src = "fn main() {\\n @python -> y {\\n print('x'*50_000_000)\\n y = 1\\n }\\n print(y)\\n}"
try: print(run(src, polyglot_python="host", max_output=1000)["output"][:50])
except BaseException as e: print(type(e).__name__, str(e)[:100], "| peak RSS MB", resource.getrusage(resource.RUSAGE_SELF).ru_maxrss//1024)''')
child("cyclic array print", H+'''
try: print(run("fn main() {\\n let a = []\\n a.push(a)\\n print(a)\\n}", max_steps=1000)["output"][:80])
except BaseException as e: print(type(e).__name__, str(e)[:100])''')
child("cyclic array ==", H+'''
try: print(run("fn main() {\\n let a = []\\n a.push(a)\\n let b = []\\n b.push(b)\\n print(a == b)\\n}", max_steps=1000)["output"][:80])
except BaseException as e: print(type(e).__name__, str(e)[:100])''')
child("deep nesting 1e6 then drop", H+'''
src = """fn main() {
    let a = []
    let i = 0
    while i < 1000000 { a = [a]
        i = i + 1 }
    print(1)
}"""
try: print(run(src, max_steps=10**7)["output"][:80])
except BaseException as e: print(type(e).__name__, str(e)[:100])''', timeout=120)
