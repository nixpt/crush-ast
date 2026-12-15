"""CRUSH-PYHOST research script. Reproduces a number or finding in docs/research/CRUSH-PYHOST.md.
Run with the wheel installed (maturin develop --release) in a venv: python -I <script>.
Run nixpt/yaml-crush v0.2.0's own test file from Python under zero declared caps. CAPSULES_DIR=<dir with yaml-crush>.
"""
import os; os.makedirs("/tmp/crush_pyhost_lab/data", exist_ok=True)
import crush_vm, tomllib, time, sys, os
C=os.environ["CAPSULES_DIR"]  # dir holding yaml-crush, jsonq-crush and facet clones (untrusted data)
def req(d):
    return tomllib.load(open(f"{C}/{d}/capsule.toml","rb"))["capabilities"]["required"]
# yaml: zero cap
t=time.perf_counter()
blob=crush_vm.compile_file(f"{C}/yaml-crush/tests/test_yaml.crush",[f"{C}/yaml-crush/src"])
print("compile",time.perf_counter()-t, crush_vm.blob_caps(blob))
t=time.perf_counter()
r=crush_vm.run_capsule(blob, grants=req("yaml-crush"), max_steps=50_000_000)
print("yaml tests:", r["output"][-200:], r["steps"], time.perf_counter()-t)
