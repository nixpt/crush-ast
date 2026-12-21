#!/usr/bin/env bash
# safe-copy.py: copies a regular file as data; refuses symlinks (file or directory component), FIFOs,
# oversize files, relative paths and paths outside the required prefix.
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"; S="$HERE/../safe-copy.py"
W="$(mktemp -d)"; trap 'rm -rf "$W"' EXIT
fail=0; check() { if eval "$2"; then echo "ok   $1"; else echo "FAIL $1"; fail=1; fi; }
mkdir -p "$W/wt/sub" "$W/wt/work"; printf 'hello\n' > "$W/wt/review.md"
ln -s /etc/hostname "$W/wt/link.md"; ln -s /etc "$W/wt/dirlink"; mkfifo "$W/wt/fifo.md"
head -c 5000 /dev/zero > "$W/wt/big.md"; mkdir -p "$W/other"; printf 'x\n' > "$W/other/f"
cp_() { python3 "$S" "$@" 2> /dev/null; }
check "regular file is copied byte for byte" 'cp_ "$W/wt/review.md" "$W/o1" 100 && cmp -s "$W/wt/review.md" "$W/o1"'
check "lexical .. in the path is normalised (pheobe reports such paths)" 'cp_ "$W/wt/work/../review.md" "$W/o2" 100 && cmp -s "$W/wt/review.md" "$W/o2"'
check "symlinked file is refused" '! cp_ "$W/wt/link.md" "$W/o3" 100 && [ ! -e "$W/o3" ]'
check "file under a symlinked directory is refused" '! cp_ "$W/wt/dirlink/hostname" "$W/o4" 100'
check "FIFO is refused and does not hang" '! timeout 10 python3 "$S" "$W/wt/fifo.md" "$W/o5" 100 2> /dev/null'
check "oversize file is refused" '! cp_ "$W/wt/big.md" "$W/o6" 1000'
check "relative path is refused" '! (cd "$W/wt" && python3 "$S" review.md "$W/o7" 100 2> /dev/null)'
check "path outside the required prefix is refused" '! cp_ "$W/other/f" "$W/o8" 100 "$W/wt/" && cp_ "$W/wt/review.md" "$W/o9" 100 "$W/wt/"'
check "a pre-existing symlink at the destination is replaced, not followed" 'ln -s "$W/other/f" "$W/o10" && cp_ "$W/wt/review.md" "$W/o10" 100 && [ ! -L "$W/o10" ] && [ "$(cat "$W/other/f")" = x ]'
exit $fail
