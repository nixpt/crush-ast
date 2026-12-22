"""CRUSH-PYHOST research script. Reproduces a number or finding in docs/research/CRUSH-PYHOST.md.
Run with the wheel installed (maturin develop --release) in a venv: python -I <script>.
Mutation fuzz of the CVM1 loader+VM through run_blob: python blob_fuzz.py SEED N
"""
import os; os.makedirs("/tmp/crush_pyhost_lab/data", exist_ok=True)
import random, sys, collections, crush_vm, resource, signal
resource.setrlimit(resource.RLIMIT_AS,(3<<30,3<<30))
random.seed(int(sys.argv[1]))
src = """fn fib(n) {
    if n < 2 { return n }
    return fib(n-1) + fib(n-2)
}
fn main() {
    let a = [1, 2, 3]
    let m = {"k": a}
    print(fib(10))
    print(m["k"][1])
}"""
base = crush_vm.compile_source(src)
print("base ok:", crush_vm.run_blob(base)["output"].strip().replace("\n"," "), "len", len(base), flush=True)
c = collections.Counter(); n=int(sys.argv[2])
for i in range(n):
    b = bytearray(base)
    for _ in range(random.choice([1,1,2,4])):
        k = random.random()
        if k < .6: b[random.randrange(len(b))] = random.randrange(256)
        elif k < .8: del b[random.randrange(len(b)):][:random.randrange(1,8)]
        else: b[random.randrange(len(b)):random.randrange(len(b))] = bytes(random.randrange(256) for _ in range(random.randrange(1,6)))
    if random.random()<.1: b = b[:random.randrange(len(b))]
    try:
        crush_vm.run_blob(bytes(b), max_steps=20000, max_output=10000)
        c["ok"] += 1
    except BaseException as e:
        c[type(e).__name__ + (": "+str(e)[:60] if type(e).__name__ in ("PanicException",) else "")] += 1
print(dict(c.most_common(12)), flush=True)
