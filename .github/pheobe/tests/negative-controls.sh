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
# Like the probe this demotes the current user (sudo removed): run it on a throwaway box or a CI runner.
# Exit 0 when the set of red checks is exactly the expected one.
set -uo pipefail
ctl="${1:?pinning-off|sweep-off}"; PHB="${2:?pheobe binary}"
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
D="$(mktemp -d)"; cp -a "$HERE/.." "$D/pheobe"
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
    ;;
*) echo "unknown control $ctl" >&2; exit 2 ;;
esac
chmod +x "$D"/pheobe/*.sh
log="$D/probe.log"
PROBE_TOOLS_DIR="$D/pheobe" bash "$HERE/isolation-probe.sh" "$PHB" 2>&1 | tee "$log"
red="$(sed -n 's/^FAIL //p' "$log" | sort)"
want="$(printf '%s\n' "$expected" | sort)"
echo "== control $ctl: red checks =="; printf '%s\n' "$red"
if [ "$red" = "$want" ]; then echo "CONTROL $ctl OK: the probe went red on exactly the expected check(s)"; exit 0; fi
echo "CONTROL $ctl UNEXPECTED. wanted:"; printf '%s\n' "$want"; exit 1
