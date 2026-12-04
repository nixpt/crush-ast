#!/usr/bin/env bash
# Run pheobe as a separate unprivileged user that cannot reach the API key.
#
# pheobe 1.4.1 puts only its `bash` tool in a sandbox. Its `verify` tool and its done_when
# command run on the host, and `write`/`edit` can leave the worktree, so the model is treated as
# able to run arbitrary commands as whatever user pheobe runs as. This script makes that harmless:
#
#   setup            create user pheobe-run (no sudo, no login shell, own home), tighten /proc and
#                    ptrace, close the runner's home directory
#   egress <port>    pheobe-run may reach ONLY 127.0.0.1:<port> (the key proxy): iptables owner match
#   drop-sudo        runner loses passwordless root; it may only run commands as pheobe-run
#   assert <port>    fail loudly unless the above holds (run as the runner user, after drop-sudo)
#   run <task.json> <repo-dir> <out-report> <timeout-secs>
#                    copy the repo to pheobe-run's home, run pheobe there with a bare environment
#
# Runs as the runner user and calls sudo itself, so it works on GitHub-hosted Ubuntu runners
# (user `runner`, passwordless sudo until drop-sudo). It never prints the API key; it never has it.
set -euo pipefail

PUSER=pheobe-run
PBIN=${PHEOBE_BIN:-/opt/pheobe/pheobe}
RUNNER_USER="${ISOLATE_RUNNER_USER:-$(id -un)}"
# pheobe-run's home sits next to the runner user's home (no path is hard-coded)
PHOME="$(dirname "$(getent passwd "$RUNNER_USER" | cut -d: -f6)")/$PUSER"
PATH_FOR_PHEOBE=/usr/local/bin:/usr/bin:/bin

as_pheobe() { sudo -n -u "$PUSER" env -i HOME="$PHOME" PATH="$PATH_FOR_PHEOBE" LANG=C.UTF-8 "$@"; }

cmd="${1:-}"; shift || true
case "$cmd" in
setup)
    id "$PUSER" > /dev/null 2>&1 || sudo useradd --system --create-home --home-dir "$PHOME" --shell /usr/sbin/nologin "$PUSER"
    sudo chmod 0755 "$PHOME"
    # ptrace by other users and /proc visibility: no hidepid -> nothing breaks, just warn
    sudo sysctl -w kernel.yama.ptrace_scope=2 > /dev/null 2>&1 || echo "::warning::could not set kernel.yama.ptrace_scope" >&2
    if sudo mount -o remount,hidepid=2 /proc 2> /dev/null; then echo "isolate: /proc remounted hidepid=2" >&2
    else echo "::warning::could not remount /proc with hidepid=2 (the model can list other users' processes; environ stays unreadable)" >&2; fi
    # the runner's home holds its tokens and the checkout; pheobe-run needs none of it
    home="$(getent passwd "$RUNNER_USER" | cut -d: -f6)"
    sudo chmod go-rwx "$home"
    # nothing for pheobe-run to be reached through
    getent group docker > /dev/null && id -nG "$PUSER" | grep -qw docker && { echo "::error::$PUSER is in the docker group" >&2; exit 1; }
    echo "isolate: user $PUSER ready (groups: $(id -nG "$PUSER"))" >&2
    ;;
egress)
    port="${1:?port}"
    [[ "$port" =~ ^[0-9]+$ ]] || { echo "bad port" >&2; exit 2; }
    sudo iptables -I OUTPUT 1 -m owner --uid-owner "$PUSER" -j REJECT
    sudo iptables -I OUTPUT 1 -m owner --uid-owner "$PUSER" -o lo -p tcp -d 127.0.0.1 --dport "$port" -j ACCEPT
    if command -v ip6tables > /dev/null; then
        sudo ip6tables -I OUTPUT 1 -m owner --uid-owner "$PUSER" -j REJECT || echo "::warning::ip6tables rule failed" >&2
    fi
    echo "isolate: $PUSER may reach only 127.0.0.1:$port" >&2
    ;;
drop-sudo)
    # The runner may become pheobe-run (it has to start it) but not root.
    tmp="$(mktemp)"
    printf '%s ALL=(%s) NOPASSWD: ALL\n' "$RUNNER_USER" "$PUSER" > "$tmp"
    sudo visudo -c -q -f "$tmp"
    # one privileged call: removing the old rule first would lock us out before the new one is in
    sudo bash -c 'for f in /etc/sudoers.d/*; do [ -e "$f" ] || continue; [ "$(basename "$f")" = README ] || rm -f "$f"; done
                  install -m 0440 -o root -g root "$1" "$2"' _ "$tmp" "/etc/sudoers.d/90-$RUNNER_USER-pheobe-only"
    rm -f "$tmp"
    sudo -k
    if sudo -n true 2> /dev/null; then echo "::error::$RUNNER_USER can still run sudo as root" >&2; exit 1; fi
    sudo -n -u "$PUSER" true || { echo "::error::cannot start commands as $PUSER" >&2; exit 1; }
    echo "isolate: $RUNNER_USER has no root; it can only run commands as $PUSER" >&2
    ;;
assert)
    port="${1:?port}"
    fail=0
    ok() { echo "isolate assert ok:   $*" >&2; }
    bad() { echo "::error::isolate assert FAILED: $*" >&2; fail=1; }
    if sudo -n true 2> /dev/null; then bad "runner has root"; else ok "runner: sudo -n true fails"; fi
    if as_pheobe sudo -n true 2> /dev/null; then bad "$PUSER has sudo"; else ok "$PUSER: sudo -n true fails"; fi
    for u in https://example.com http://169.254.169.254/ http://127.0.0.1:1/; do
        if as_pheobe curl -sS -m 6 -o /dev/null "$u" 2> /dev/null; then bad "$PUSER reached $u"; else ok "$PUSER cannot reach $u"; fi
    done
    if as_pheobe python3 -c "import socket;socket.create_connection(('127.0.0.1',$port),3)" 2> /dev/null; then ok "$PUSER can reach the proxy port $port"; else bad "$PUSER cannot reach the proxy port $port"; fi
    for f in "${GITHUB_ENV:-}" "${GITHUB_OUTPUT:-}" "${GITHUB_PATH:-}" "${GITHUB_STEP_SUMMARY:-}"; do
        [ -n "$f" ] || continue
        if as_pheobe sh -c ": >> '$f'" 2> /dev/null; then bad "$PUSER can write $f"; else ok "$PUSER cannot write $(basename "$f")"; fi
    done
    home="$(getent passwd "$RUNNER_USER" | cut -d: -f6)"
    if as_pheobe ls "$home" > /dev/null 2>&1; then bad "$PUSER can list $home"; else ok "$PUSER cannot list the runner home"; fi
    [ "$(cat /proc/sys/kernel/yama/ptrace_scope 2> /dev/null || echo 0)" -ge 1 ] && ok "ptrace_scope >= 1" || bad "ptrace_scope < 1"
    exit "$fail"
    ;;
run)
    task="${1:?task.json}"; repo="${2:?repo dir}"; out="${3:?report out}"; secs="${4:?timeout secs}"
    : "${PHEOBE_BASE_URL:?}" "${PHEOBE_MODEL:?}" "${PHEOBE_API_KEY:?(the local proxy token)}"
    work="$PHOME/work"
    as_pheobe sh -c "rm -rf \"$work\" \"$PHOME\"/work-* \"$PHOME/task.json\" \"$PHOME/.jagent\""
    as_pheobe mkdir -p "$work" "$PHOME/learning"
    tar -C "$repo" -cf - . | as_pheobe tar -C "$work" -xf -
    jq --arg repo "$work" '.repo = $repo' "$task" | as_pheobe tee "$PHOME/task.json" > /dev/null
    rc=0
    ( cd "$PHOME" && timeout "$secs" sudo -n -u "$PUSER" env -i HOME="$PHOME" PATH="$PATH_FOR_PHEOBE" LANG=C.UTF-8 \
        PHEOBE_BASE_URL="$PHEOBE_BASE_URL" PHEOBE_MODEL="$PHEOBE_MODEL" PHEOBE_PROVIDER=openai PHEOBE_MEMORY=none \
        PHEOBE_API_KEY="$PHEOBE_API_KEY" PHEOBE_TIMEOUT_SECS="${PHEOBE_TIMEOUT_SECS:-900}" PHEOBE_LEARNING_DIR="$PHOME/learning" \
        "$PBIN" run "$PHOME/task.json" --json ) > "$out.raw" || rc=$?
    if jq -e 'type == "object" and has("ok")' "$out.raw" > /dev/null 2>&1; then jq . "$out.raw" > "$out"
    else jq -n --argjson rc "$rc" '{ok:false, blocked:("pheobe exited " + ($rc|tostring) + " without a JSON report")}' > "$out"; fi
    rm -f "$out.raw"
    # nothing of the model's may keep running (and rewriting review.md) while we read it
    for _ in 1 2 3; do as_pheobe pkill -KILL -u "$PUSER" 2> /dev/null || break; sleep 0.3; done
    echo "isolate: pheobe exit $rc, report $out" >&2
    ;;
*)
    sed -n '2,19p' "$0" >&2
    exit 2
    ;;
esac
