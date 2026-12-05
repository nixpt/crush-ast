#!/usr/bin/env bash
# Negative controls for the isolation probe: each one removes ONE defence from a patched COPY of the tooling and
# runs the probe against it. The probe must go red on exactly the check that belongs to that defence, and on no
# other. This shows which defence each check actually exercises.
#
#   negative-controls.sh <control> <pheobe-binary>
#
#   pinning-off   collect.sh without its `export PATH=...` line; the world-write sweep stays ON. The model's plant
#                 in a sticky /tmp dir (which the sweep cannot reach) on a hostile PATH must then run:
#                 expected red: "no planted binary ran in the post-run steps (PATH pinning)" only.
#   sweep-off     the world-write sweep removed from isolate.sh setup; PATH pinning stays ON.
#                 expected red: "isolate.sh assert" (pheobe-run can write /usr/local/bin ...) and "the model could not
#                 write a look-alike ..." only.
#
#   socket-widen  the socket lockdown goes back to "chgrp runner + chmod 660 on every socket" (it widens root-only
#                 sockets). expected red: "isolate.sh assert", with only "socket ... became MORE permissive" errors.
#   caps-left     setcap -r removed from setup. expected red: "isolate.sh assert", with only "file-capability binaries
#                 runnable by pheobe-run" as the error.
#   zombie-leader the process check without threads (ps -L removed). expected red: "isolate.sh assert", with only
#                 "zombie leader with a live thread is not counted as alive" as the error.
#
#   nnp-off       the pheobe wrapper without `setpriv --no-new-privs`. expected red: only the no_new_privs probe check.
#   sudo-open     the kept sudo left 4755 (executable by pheobe-run). expected red: "isolate.sh assert", with only the
#                 mode and "pheobe-run can execute /usr/..." errors.
#   nproc-off     the wrapper without the process limit. expected red: only the RLIMIT_NPROC probe check (read from
#                 /proc/<pid>/limits of the real pheobe process).
#   pth-off       kill_all's python without -I -S. expected red: "isolate.sh assert", only "kill_all executed a .pth".
#
# Both the red probe checks and the exact `isolate assert FAILED:` lines are compared (regexes, each must match and
# nothing else may appear), so each control is pinned to ONE sub-check.
#
# Like the probe this demotes the current user (sudo removed): run it on a throwaway box or a CI runner.
# Exit 0 when the set of red checks is exactly the expected one.
set -uo pipefail
ctl="${1:?pinning-off|sweep-off|socket-widen|caps-left|zombie-leader|nnp-off|sudo-open|nproc-off|pth-off}"; PHB="${2:?pheobe binary}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
D="$(mktemp -d)"; cp -a "$HERE/.." "$D/pheobe"
experr=''
patch() { grep -qF -- "$2" "$D/pheobe/$1" || { echo "$1 has no '$2' to patch"; exit 2; }; python3 - "$D/pheobe/$1" "$2" "$3" <<'PY'
import sys
p,a,b=sys.argv[1:4]; s=open(p).read(); open(p,'w').write(s.replace(a,b))
PY
}
case "$ctl" in
pinning-off)
    grep -q '^export PATH=/usr/sbin:/usr/bin:/sbin:/bin' "$D/pheobe/collect.sh" || { echo "collect.sh has no PATH pin to remove"; exit 2; }
    sed -i '/^export PATH=\/usr\/sbin:\/usr\/bin:\/sbin:\/bin/d' "$D/pheobe/collect.sh"
    expected=$'no planted binary ran in the post-run steps (PATH pinning)'
    ;;
sweep-off)
    grep -q 'sudo xargs -0r -a "$ww" chmod o-w' "$D/pheobe/isolate.sh" || { echo "isolate.sh has no sweep to remove"; exit 2; }
    sed -i 's|sudo xargs -0r -a "$ww" chmod o-w 2> /dev/null \|\| true|: # control: sweep off|' "$D/pheobe/isolate.sh"
    expected=$'isolate.sh assert\nthe model could not write a look-alike sudo/jq/pkill/bash/python3/cat into any directory of PATH, /opt or /usr/share'
    experr=$'^pheobe-run can write outside its home and the scratch areas\n^pheobe-run can write /usr/local/bin'
    ;;
socket-widen)
    patch isolate.sh 'if [ $(( 8#$om & 2 )) -ne 0 ]; then' 'if true; then'
    expected=$'isolate.sh assert'
    experr=$'^socket .* became MORE permissive for uid'
    ;;
caps-left)
    patch isolate.sh 'sudo setcap -r "$f" 2> /dev/null' 'true'
    expected=$'isolate.sh assert'
    experr=$'^file-capability binaries runnable by pheobe-run:'
    ;;
zombie-leader)
    patch isolate.sh '/usr/bin/ps -L -U' '/usr/bin/ps -U'
    expected=$'isolate.sh assert'
    experr=$'^zombie leader with a live thread is not counted as alive'
    ;;
nnp-off)
    patch isolate.sh '/usr/bin/setpriv --no-new-privs ' ''
    expected=$'no_new_privs is set on the whole pheobe tree (the real pheobe process, its sandboxed bash tool; a setuid/setgid program gains nothing)'
    ;;
sudo-open)
    patch isolate.sh 'chmod 4750 "$3"' 'chmod 4755 "$3"'
    expected=$'isolate.sh assert'
    experr=$'is not root:<runner group> 4750\n^pheobe-run can execute /usr/'
    ;;
nproc-off)
    patch isolate.sh 'ulimit -u $NPROC_MAX && exec' 'true && exec'
    expected=$'RLIMIT_NPROC of the real pheobe process is 4096, soft and hard (/proc/<pid>/limits)'
    ;;
pth-off)
    patch isolate.sh "/usr/bin/python3 -I -S -c 'import os,signal" "/usr/bin/python3 -c 'import os,signal"
    expected=$'isolate.sh assert'
    experr=$'^kill_all executed a .pth'
    ;;
*) echo "unknown control $ctl" >&2; exit 2 ;;
esac
chmod +x "$D"/pheobe/*.sh
log="$D/probe.log"
PROBE_TOOLS_DIR="$D/pheobe" bash "$HERE/isolation-probe.sh" "$PHB" 2>&1 | tee "$log"
red="$(sed -n 's/^FAIL //p' "$log" | sort)"
want="$(printf '%s\n' "$expected" | sort)"
echo "== control $ctl: red checks =="; printf '%s\n' "$red"
errs="$(sed -n 's/^.*::error::isolate assert FAILED: //p' "$log" | sort -u)"
echo "== control $ctl: assert errors =="; printf '%s\n' "$errs"
errok=1
while IFS= read -r e; do [ -n "$e" ] || continue; grep -Eq -- "$(printf '%s\n' "$experr" | paste -sd'|')" <<< "$e" || { echo "unexpected error: $e"; errok=0; }; done <<< "$errs"
while IFS= read -r rx; do [ -n "$rx" ] || continue; grep -Eq -- "$rx" <<< "$errs" || { echo "expected error not seen: $rx"; errok=0; }; done <<< "$experr"
[ -n "$experr" ] || [ -z "$errs" ] || errok=0
if [ "$red" = "$want" ] && [ "$errok" = 1 ]; then echo "CONTROL $ctl OK: the probe went red on exactly the expected check(s)"; exit 0; fi
echo "CONTROL $ctl UNEXPECTED. wanted:"; printf '%s\n' "$want"; exit 1
