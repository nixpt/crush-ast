"""CRUSH-PYHOST research script. Reproduces a number or finding in docs/research/CRUSH-PYHOST.md.
Run with the wheel installed (maturin develop --release) in a venv: python -I <script>.
Run nixpt/jsonq-crush v0.3.0 from Python under its declared caps. CAPSULES_DIR=<dir with jsonq-crush, facet>; write /tmp/crush_pyhost_lab/data/d.json first.
"""
import os; os.makedirs("/tmp/crush_pyhost_lab/data", exist_ok=True)
open("/tmp/crush_pyhost_lab/data/d.json","w").write('{"users":[{"name":"ada","age":36},{"name":"bob","age":41}]}')
import crush_vm, tomllib, sys, os
C=os.environ["CAPSULES_DIR"]  # dir holding yaml-crush, jsonq-crush and facet clones (untrusted data)
req=tomllib.load(open(f"{C}/jsonq-crush/capsule.toml","rb"))["capabilities"]["required"]
print("declared:",req)
blob=crush_vm.compile_file(f"{C}/jsonq-crush/src/main.crush",[f"{C}/jsonq-crush/src",f"{C}/facet"])
d,u=crush_vm.blob_caps(blob)
print("used non-ambient:",[c for c in u if c.split('.')[0] in("fs","sys","io","polyglot","env","net","time")])
def run(grants,args,**kw):
    try:
        r=crush_vm.run_capsule(blob,grants=grants,args=args,fs_root="/tmp/crush_pyhost_lab/data",max_steps=50_000_000,**kw)
        return r["output"],r.get("exit_code")
    except Exception as e: return "ERR "+str(e)[:300],None
print(run(req,[".users[].name","d.json","--raw"]))
print(run(req,[".users[0]","d.json","--compact"]))
print("no fs.read grant ->",run([c for c in req if c!="fs.read"],[".users","d.json"]))
print("escape ../:",run(req,[".","../../../../etc/hostname"]))
print("abs path:",run(req,[".","/etc/hostname"]))
print("bad query exit:",run(req,["..[[","d.json"]))
if len(sys.argv)>1:
    print("stdin:",run(req,[".a[]","--raw"]))
