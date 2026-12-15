import crush_vm
def go(name, src, **kw):
    try: blob = crush_vm.compile_walked("rust", src)
    except Exception as e: print(f"{name:34s} COMPILE-ERR {str(e)[:150]!r}"); return
    d,u = crush_vm.blob_caps(blob)
    try:
        r = crush_vm.run_blob(blob, max_steps=1_000_000, **kw); print(f"{name:34s} RAN decl={d} out={r['output'].strip()[:60]!r}")
    except BaseException as e: print(f"{name:34s} RUN-ERR decl={d} {type(e).__name__}: {str(e)[:110]}")
go("method-call fs.read", 'fn main() { let s = fs.read("/etc/hostname"); println!("{}", s); }')
go("method-call sys.exit", 'fn main() { sys.exit(3); }')
go("method-call env.get", 'fn main() { println!("{}", env.get("HOME")); }')
go("ident call read_file", 'fn main() { let s = read_file("/etc/hostname"); println!("{}", s); }')
go("ident call exec", 'fn main() { exec("id"); }')
go("ident call print", 'fn main() { print("x"); }')
go("ident call io_print", 'fn main() { io_print("x"); }')
go("fn named fs_read", 'fn fs_read(p: i64) -> i64 { p }\nfn main() { println!("{}", fs_read(1)); }')
go("io.read_line via method", 'fn main() { let l = io.read_line(); println!("{}", l); }')
go("println only: declared caps", 'fn main() { println!("a"); }')
