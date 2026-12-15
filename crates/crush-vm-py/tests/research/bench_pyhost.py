"""CRUSH-PYHOST research script. Reproduces a number or finding in docs/research/CRUSH-PYHOST.md.
Run with the wheel installed (maturin develop --release) in a venv: python -I <script>.
Median overhead of the host executor vs SubprocessExecutor (CPU only).
"""
import os; os.makedirs("/tmp/crush_pyhost_lab/data", exist_ok=True)
import crush_vm, time, statistics as st, os, sys
def blob(src): return crush_vm.compile_source(src)
one = blob("fn main() {\n    let n = 7\n    @python -> y {\n        y = n * n\n    }\n    print(y)\n}")
none = blob("fn main() {\n    let n = 7\n    print(n * n)\n}")
def loop(k): return blob("fn main() {\n    let i = 0\n    let t = 0\n    while i < %d {\n        @python -> y {\n            y = i * 2\n        }\n        t = t + y\n        i = i + 1\n    }\n    print(t)\n}" % k)
def timeit(f, n):
    xs=[]
    for _ in range(n):
        t=time.perf_counter_ns(); f(); xs.append((time.perf_counter_ns()-t)/1e6)
    return xs
def rep(name, xs):
    xs=sorted(xs); print(f"{name:44s} n={len(xs):3d} median={st.median(xs):9.3f} ms  p10={xs[len(xs)//10]:9.3f}  p90={xs[(len(xs)*9)//10]:9.3f}  min={xs[0]:9.3f}")
    return st.median(xs)
N=int(sys.argv[1]) if len(sys.argv)>1 else 101
print("python", sys.version.split()[0], "cpus", os.cpu_count())
timeit(lambda: crush_vm.run_blob(one, polyglot_python="host"), 5)
timeit(lambda: crush_vm.run_blob(one, polyglot_python="subprocess"), 5)
b=rep("no block (baseline VM start+run)", timeit(lambda: crush_vm.run_blob(none), N))
h=rep("1 block, host executor (fresh ns)", timeit(lambda: crush_vm.run_blob(one, polyglot_python="host"), N))
s=rep("1 block, SubprocessExecutor (python3 -c)", timeit(lambda: crush_vm.run_blob(one, polyglot_python="subprocess"), N))
print(f"  -> per-block overhead: host {h-b:.3f} ms vs subprocess {s-b:.3f} ms = {(s-b)/(h-b):.0f}x")
K=200
lp=loop(K)
hk=rep(f"{K} blocks in one run, host", timeit(lambda: crush_vm.run_blob(lp, polyglot_python="host", max_steps=10**8), 21))
sk=rep(f"{K} blocks in one run, subprocess", timeit(lambda: crush_vm.run_blob(lp, polyglot_python="subprocess", max_steps=10**8), 7))
print(f"  -> per block: host {hk/K*1000:.1f} us vs subprocess {sk/K*1000:.1f} us = {sk/hk:.0f}x")
