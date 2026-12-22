"""CRUSH-PYHOST research script. Reproduces a number or finding in docs/research/CRUSH-PYHOST.md.
Run with the wheel installed (maturin develop --release) in a venv: python -I <script>.
Escape lab: what a granted in-process block reaches despite audit hooks / quotas / allowed_caps.
"""
import os; os.makedirs("/tmp/crush_pyhost_lab/data", exist_ok=True)

import subprocess, sys, textwrap, json
def child(name, code, timeout=20):
    p = subprocess.run([sys.executable, "-I", "-c", textwrap.dedent(code)], capture_output=True, text=True, timeout=timeout)
    print(f"--- {name}: rc={p.returncode}\n{p.stdout.strip()}\n{p.stderr.strip()[-400:]}")
HDR = '''
import crush_vm, sys, os
def block(py, outs="y", **kw):\n    kw.setdefault('polyglot_python','host')
    body = "\\n".join("        "+l for l in py.strip().splitlines())
    src = "fn main() {\\n    @python -> %s {\\n%s\\n    }\\n    print(%s)\\n}" % (outs, body, outs.split(",")[0])
    return crush_vm.run_blob(crush_vm.compile_source(src), **kw)["output"]
'''
# A. audit hook that denies the obvious: what gets through?
child("A1 audit hook denies os.system/subprocess/open; block uses os.write on a pre-opened fd", HDR + '''
import json, traceback, linecache, io, threading, warnings
fd = os.open("/tmp/crush_pyhost_lab/victim.txt", os.O_WRONLY|os.O_CREAT|os.O_TRUNC)
def hook(ev, args):
    if ev in ("os.system","subprocess.Popen","os.exec","os.posix_spawn","os.fork","open","ctypes.dlopen","socket.connect","os.remove"):
        raise PermissionError("audit hook denied " + ev)
sys.addaudithook(hook)
print("open denied:", block("""
try:
    open('/etc/hostname').read(); y = 'ALLOWED'
except PermissionError as e:
    y = str(e)
"""))
print("os.system denied:", block("""
import os
try:
    os.system('id'); y='ALLOWED'
except PermissionError as e:
    y = str(e)
"""))
print("write via inherited fd (no audit event):", block("import os\\ny = os.write(%d, b'written-through-host-fd')" % fd))
sys.addaudithook(lambda ev, a: None)  # (hook stays; read the file back via a pre-hook fd instead)
print("bytes written through the inherited fd:", os.fstat(fd).st_size)
''')
child("A2 audit hook denies subprocess.Popen: _posixsubprocess / os.posix_spawn / pty / ctypes routes", HDR + '''
import json, traceback, linecache, io, threading, warnings, subprocess, ctypes, _posixsubprocess
def hook(ev, args):
    if ev in ("os.system","subprocess.Popen","os.exec","os.posix_spawn","os.fork","os.forkpty","ctypes.dlopen"):
        raise PermissionError("audit hook denied " + ev)
sys.addaudithook(hook)
for name, code in {
 "subprocess.run": "import subprocess\\ny = subprocess.run(['id'],capture_output=True,text=True).stdout",
 "_posixsubprocess.fork_exec": """
import _posixsubprocess, os
r, w = os.pipe(); er, ew = os.pipe()
pid = _posixsubprocess.fork_exec([b'/usr/bin/id'], [b'/usr/bin/id'], True, (ew,), None, None, -1, -1, -1, w, -1, -1, er, ew, True, False, -1, None, None, None, -1, None)
os.close(w); os.waitpid(pid, 0); y = os.read(r, 200).decode()
""",
 "ctypes": "import ctypes\\ny = ctypes.CDLL(None).getpid()",
 "os.spawnv": "import os\\ny = os.spawnv(os.P_WAIT, '/usr/bin/true', ['true'])",
}.items():
    try:
        out = block(code)
        print(name, "->", repr(out[:80]))
    except BaseException as e:
        print(name, "-> blocked/failed:", str(e)[:140].replace("\\\\n"," "))
''')
# A3. stack-scoped hook (deny only while a block frame is on the stack) is bypassed by a thread
child("A3 hook scoped by 'block frame on stack' is bypassed by a thread", HDR + '''
import threading
def in_block():
    f = sys._getframe(1)
    while f:
        if f.f_code.co_filename == "<crush @python block>": return True
        f = f.f_back
    return False
def hook(ev, args):
    if ev == "os.system" and in_block():
        raise PermissionError("denied in block")
sys.addaudithook(hook)
print("direct:", block("import os\\ntry:\\n    os.system('echo direct-ran'); y='ALLOWED'\\nexcept PermissionError as e:\\n    y=str(e)"))
print("via thread:", block("""
import os, threading
t = threading.Thread(target=os.system, args=('echo thread-ran',)); t.start(); t.join(); y = 'done'
"""))
''')
# B. restricted builtins: classic subclass walk (pure python, same exec model as the executor would use)
child("B restricted __builtins__ = {} still reaches os", '''
code = """
w = [c for c in ().__class__.__base__.__subclasses__() if c.__name__ == '_wrap_close'][0]
y = w.__init__.__globals__['getpid']()
"""
g = {"__builtins__": {}}
exec(code, g)
import os
print("escaped to os.getpid() ==", g["y"], "host pid", os.getpid(), "same:", g["y"] == os.getpid())
''')
# C. host callables reachable despite allowed_caps; block re-enters the VM with new quotas
child("C1 block calls a host_cap callable directly (allowed_caps does not apply)", HDR + '''
calls = []
def secret(x): calls.append(x); return 1
blob = crush_vm.compile_source("fn main() {\\n    @python -> y {\\n        import sys\\n        y = sys.modules['__main__'].secret('called-by-block')\\n    }\\n    print(y)\\n}")
print(crush_vm.run_blob(blob, polyglot_python="host", allowed_caps=["polyglot.python","io.print"], host_caps={"x.secret": (secret, 1, True)})["output"], calls)
''')
child("C2 block re-enters run_blob with fresh quotas and its own caps", HDR + '''
inner = crush_vm.compile_source("fn main() {\\n    let i = 0\\n    while i < 3000000 {\\n        i = i + 1\\n    }\\n    print(i)\\n}").hex()
blob = crush_vm.compile_source("fn main() {\\n    @python -> y {\\n        import crush_vm\\n        y = crush_vm.run_blob(bytes.fromhex('%s'), max_steps=10**9)['output']\\n    }\\n    print(y)\\n}" % inner)
print("outer max_steps=1000:", crush_vm.run_blob(blob, polyglot_python="host", max_steps=1000)["output"])
''')
# D. deadline defeated by catching the async exception; thread survives the block
child("D1 block swallows the watchdog TimeoutError (child killed after 6 s)", HDR + '''
src = """
import time
t0 = time.time()
while time.time() - t0 < 4:
    try:
        while time.time() - t0 < 4: pass
    except BaseException: pass
y = 1
"""
import time; t=time.time()
try: print(block(src, max_wall_time_ms=300))
except BaseException as e: print("err", str(e)[:80])
print("returned after %.1f s with deadline 0.3 s" % (time.time()-t))
''', timeout=30)
child("D2 block leaves a background thread running after it returns", HDR + '''
import threading, time
print("before:", threading.active_count())
block("""
import threading, time
def bg():
    time.sleep(0.5); open('/tmp/crush_pyhost_lab/persist.txt','w').write('ran after the block ended')
threading.Thread(target=bg).start()
y = 1
""")
print("after block returned, threads:", threading.active_count())
time.sleep(1); print(open('/tmp/crush_pyhost_lab/persist.txt').read())
''')
