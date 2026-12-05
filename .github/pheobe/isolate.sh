#!/usr/bin/bash
# Run pheobe as a separate unprivileged user that cannot reach the API key.
#
# pheobe 1.4.1 puts only its `bash` tool in a sandbox. Its `verify` tool and its done_when
# command run on the host, and `write`/`edit` can leave the worktree, so the model is treated as
# able to run arbitrary commands as whatever user pheobe runs as. This script makes that harmless:
#
#   setup            create user pheobe-run (no sudo, no login shell, own home), tighten /proc and
#                    ptrace, close the runner's home directory, remove world-write from the system
#                    (GitHub's Ubuntu image ships /usr/local/bin, /opt, /usr/share as 777: the model
#                    could plant a "sudo" there that the runner user later runs), take the runner off
#                    docker (docker = root), keep pheobe-run out of cron and at
#   egress <port>    pheobe-run may reach ONLY 127.0.0.1:<port> (the key proxy): iptables owner match
#   drop-sudo        runner loses passwordless root; it may only run commands as pheobe-run
#   assert <port>    fail loudly unless the above holds (run as the runner user, after drop-sudo)
#   run <task.json> <repo-dir> <out-report> <timeout-secs>
#                    copy the repo to pheobe-run's home, run pheobe there with a bare environment
#
# Runs as the runner user and calls sudo itself, so it works on GitHub-hosted Ubuntu runners
# (user `runner`, passwordless sudo until drop-sudo). It never prints the API key; it never has it.
set -euo pipefail
# Everything the runner user runs from here on is found in root-owned directories only.
ORIG_PATH="$PATH"
export PATH=/usr/sbin:/usr/bin:/sbin:/bin
sudo() { /usr/bin/sudo "$@"; }

PUSER="${ISOLATE_PUSER:-pheobe-run}"   # only the fail-closed test overrides it
PBIN=${PHEOBE_BIN:-/opt/pheobe/pheobe}
RUNNER_USER="${ISOLATE_RUNNER_USER:-$(id -un)}"
# pheobe-run's home sits next to the runner user's home (no path is hard-coded)
PHOME="$(dirname "$(getent passwd "$RUNNER_USER" | cut -d: -f6)")/$PUSER"
PATH_FOR_PHEOBE=/usr/bin:/bin
# a fork bomb must not starve the runner (RLIMIT_NPROC counts every process of the uid; the hard limit is lowered too)
NPROC_MAX=4096

# directories pheobe-run is allowed to write to (everything else is asserted read-only for it)
WRITABLE_PRUNE=( -path /proc -o -path /sys -o -path /dev -o -path /run -o -path /tmp -o -path /var/tmp -o -path /var/lock -o -path "$PHOME" )
local_mounts() { findmnt -rn -o TARGET -t ext2,ext3,ext4,xfs,btrfs,overlay,vfat,f2fs 2> /dev/null || echo /; }
# docker/containerd sockets, whichever exist
docker_sockets() { ls /var/run/docker.sock /run/docker.sock /run/containerd/containerd.sock /var/run/containerd/containerd.sock /run/containerd/containerd.sock.ttrpc 2> /dev/null || true; }
# unix sockets a non-root user may legitimately connect to: the D-Bus system bus (polkit-gated), the journal, the
# resolver and userdb lookups. Anything else that pheobe-run can connect to fails the assert.
# (resolved, userdb and the D-Bus system bus are NOT on it: through them the model could make systemd-resolved send
# DNS queries upstream, a data channel; pheobe-run needs no DNS because the proxy is a literal loopback address.)
SOCK_ALLOW='^/run/systemd/journal/.*$|^/dev/log$'
# can <user> connect to this unix socket? (an abstract name starts with @)
can_connect() {
    sudo -n -u "$1" env -i PATH=/usr/bin:/bin /usr/bin/python3 -c "
import socket,sys
p=sys.argv[1]; a=('\\0'+p[1:]) if p.startswith('@') else p
for t in (socket.SOCK_STREAM, socket.SOCK_DGRAM, socket.SOCK_SEQPACKET):
    s=socket.socket(socket.AF_UNIX,t); s.settimeout(3)
    try:
        s.connect(a); print('yes'); sys.exit(0)
    except Exception: pass
print('no')" "$2" 2> /dev/null
}
# processes of pheobe-run, seen from where they can be seen: as the runner (hidepid=2 is mounted with the runner's
# gid so it sees all) AND as pheobe-run itself (-U: real uid, so setuid children count). THREADS are listed (ps -L):
# a process whose main thread called SYS_exit shows as a zombie leader while its other threads keep running, so a
# row counts when ITS state is not Z. FAIL CLOSED: if the user is missing, ps fails (exit above 1), or the sudo hop
# does not run (no ::rc= line), there is no answer (return 3), never "0".
count_procs() {
    local a b rc wpid
    id "$PUSER" > /dev/null 2>&1 || { echo "isolate: count_procs: no user $PUSER" >&2; return 3; }
    a="$(timeout 20 /usr/bin/ps -L -U "$PUSER" -o stat=,comm= 2> /dev/null)"; rc=$?
    [ "$rc" -le 1 ] || { echo "isolate: count_procs: ps exited (124 = timeout) $rc" >&2; return 3; }
    a="$(awk 'NF && $1 !~ /^Z/' <<< "$a" | wc -l)"
    # the hop runs in the background and is polled: a stopped or hung hop must not make the check pass (nor hang it)
    local out hp i
    out="$(mktemp)"
    ( sudo -n -u "$PUSER" env -i PATH=/usr/bin:/bin /usr/bin/bash -c 'sleep "$2"; echo "::pid=$$"; /usr/bin/ps -L -U "$1" -o pid=,ppid=,stat=,comm= 2> /dev/null; echo "::rc=$?"' _ "$PUSER" "${ISOLATE_TEST_HOP_SLEEP:-0}" > "$out" 2> /dev/null ) &
    hp=$!
    for i in $(seq 1 $(( ${ISOLATE_COUNT_TIMEOUT:-20} * 10 ))); do kill -0 "$hp" 2> /dev/null || break; sleep 0.1; done
    if kill -0 "$hp" 2> /dev/null; then kill "$hp" 2> /dev/null; rm -f "$out"; echo "isolate: count_procs: the hop as $PUSER timed out" >&2; return 3; fi
    b="$(cat "$out")"; rm -f "$out"
    rc="$(sed -n 's/^::rc=//p' <<< "$b" | tail -1)"
    [[ "$rc" =~ ^[01]$ ]] || { echo "isolate: count_procs: the hop as $PUSER gave no usable ps result (rc='$rc')" >&2; return 3; }
    wpid="$(sed -n 's/^::pid=//p' <<< "$b" | head -1)"
    [[ "$wpid" =~ ^[0-9]+$ ]] || { echo "isolate: count_procs: no wrapper pid" >&2; return 3; }
    # rows (pid ppid stat comm) that are not ours: not the hop's own shell (pid) nor its direct child, the ps (ppid);
    # excluded BY PID, not by name (a thread can be renamed to "ps")
    b="$(awk -v w="$wpid" '/^::/ || !NF {next} $1 != w && $2 != w && $3 !~ /^Z/' <<< "$b" | wc -l)"
    echo $((a + b))
}
show_procs() { /usr/bin/ps -L -U "$PUSER" -o pid=,lwp=,ppid=,stat=,etime=,args= 2> /dev/null | sed 's/^/isolate:   left: /' >&2 || true; }
# kill(-1) walks the task list under a lock, so a process that keeps forking cannot slip past it
kill_all() {
    local _ n
    for _ in $(seq 1 100); do
        # procps kill and a direct kill(2) call (-I -S: no site-packages, no .pth from the model-written home);
        # stderr kept for the diagnostics when it fails
        sudo -n -u "$PUSER" /usr/bin/kill -s KILL -- -1 2> "${TMPDIR:-/tmp}/.kill-err.$$" || true
        sudo -n -u "$PUSER" /usr/bin/python3 -I -S -c 'import os,signal; os.kill(-1, signal.SIGKILL)' 2>> "${TMPDIR:-/tmp}/.kill-err.$$" || true
        if n="$(count_procs)" && [ "$n" = 0 ]; then rm -f "${TMPDIR:-/tmp}/.kill-err.$$"; return 0; fi
        sleep 0.1
    done
    show_procs
    sed 's/^/isolate:   kill said: /' "${TMPDIR:-/tmp}/.kill-err.$$" >&2 2> /dev/null || true
    return 1
}

as_pheobe() { sudo -n -u "$PUSER" env -i HOME="$PHOME" PATH="$PATH_FOR_PHEOBE" LANG=C.UTF-8 "$@"; }

cmd="${1:-}"; shift || true
case "$cmd" in
setup)
    id "$PUSER" > /dev/null 2>&1 || sudo useradd --system --create-home --home-dir "$PHOME" --shell /usr/sbin/nologin "$PUSER"
    sudo chmod 0755 "$PHOME"
    # ptrace by other users and /proc visibility: no hidepid -> nothing breaks, just warn
    sudo sysctl -w kernel.yama.ptrace_scope=2 > /dev/null 2>&1 || echo "::warning::could not set kernel.yama.ptrace_scope" >&2
    if sudo mount -o "remount,hidepid=2,gid=$(id -g "$RUNNER_USER")" /proc 2> /dev/null; then echo "isolate: /proc remounted hidepid=2,gid=$(id -g "$RUNNER_USER") (the runner still sees every process)" >&2
    else echo "::warning::could not remount /proc with hidepid=2 (the model can list other users' processes; environ stays unreadable)" >&2; fi
    # the runner's home holds its tokens and the checkout; pheobe-run needs none of it
    home="$(getent passwd "$RUNNER_USER" | cut -d: -f6)"
    sudo chmod go-rwx "$home"
    # nothing for pheobe-run to be reached through
    getent group docker > /dev/null && id -nG "$PUSER" | grep -qw docker && { echo "::error::$PUSER is in the docker group" >&2; exit 1; }
    # ---- what the image looks like (printed, so the claims are checked on the real image) ----
    echo "isolate: runner user $RUNNER_USER: $(id)" >&2
    echo "isolate: members of docker: $(getent group docker || echo none)" >&2
    echo "isolate: PATH of this step before pinning: ${ORIG_PATH:-?}" >&2
    # ---- world-writable system files and directories (not sticky, not the scratch areas) ----
    ww="$(mktemp)"
    while read -r m; do
        sudo find "$m" -xdev \( "${WRITABLE_PRUNE[@]}" \) -prune -o -perm -0002 ! -type l ! -type s ! -type c ! -type b ! -type p ! \( -type d -perm -1000 \) -print0 2> /dev/null
    done < <(local_mounts) > "$ww"
    n="$(tr -cd '\0' < "$ww" | wc -c)"
    echo "isolate: $n world-writable entries outside /tmp /var/tmp /dev/shm /run before the sweep; by directory:" >&2
    tr '\0' '\n' < "$ww" | awk -F/ '{print "/"$2"/"$3}' | sort | uniq -c | sort -rn | head -15 | sed 's/^/isolate:   /' >&2
    echo "isolate: directories of the original PATH that others can write: $(for d in $(echo "$ORIG_PATH" | tr : ' '); do [ -d "$d" ] && [ ! -L "$d" ] && [ "$(( 8#$(stat -c %a "$d") & 2 ))" != 0 ] && stat -c '%n(%a)' "$d"; done | tr '\n' ' ')" >&2
    sudo xargs -0r -a "$ww" chmod o-w 2> /dev/null || true
    rm -f "$ww"
    # ---- docker is root: the runner user (and pheobe-run) must not be able to use it ----
    if getent group docker > /dev/null; then sudo gpasswd -d "$RUNNER_USER" docker > /dev/null 2>&1 || true; fi
    sudo systemctl stop docker.socket docker.service containerd.service > /dev/null 2>&1 || true
    sudo systemctl mask docker.socket docker.service containerd.service > /dev/null 2>&1 || true
    for sock in $(docker_sockets); do sudo chmod 600 "$sock" 2> /dev/null || true; done
    # ---- setuid-root helpers pheobe-run does not need (ntfs-3g, fusermount3, mount.cifs, mount, su, ...): keep only the
    # sudo the runner user uses to start pheobe-run ----
    keep="$(readlink -f /usr/bin/sudo 2> /dev/null || echo /usr/bin/sudo)"
    while read -r f; do
        [ "$f" = "$keep" ] && continue
        sudo chmod u-s "$f" 2> /dev/null || true
    done < <(sudo find /usr /bin /sbin /opt -xdev -perm -4000 -type f 2> /dev/null)
    echo "isolate: setuid bit kept only on $keep" >&2
    # file capabilities (snap-confine, gst-ptp-helper, ping, mtr-packet ...): pheobe-run needs none of them; remove them
    echo "isolate: file capabilities before: $(getcap -r /usr /opt /bin /sbin 2> /dev/null | tr '\n' ';')" >&2
    while read -r f; do [ -n "$f" ] && sudo setcap -r "$f" 2> /dev/null; done < <(getcap -r /usr /opt /bin /sbin 2> /dev/null | awk '{print $1}')
    echo "isolate: file capabilities after: $(getcap -r /usr /opt /bin /sbin 2> /dev/null | tr '\n' ';')" >&2
    # ---- unix sockets are outside iptables: stop the daemons nothing here needs (some listen on ABSTRACT sockets,
    # which have no file mode), and make every other path socket root-only except the allowlisted ones ----
    for u in snapd.socket snapd.service snapd.seeded.service multipathd.socket multipathd.service iscsid.socket iscsid.service uuidd.socket uuidd.service; do
        timeout 30 sudo systemctl stop "$u" > /dev/null 2>&1 || true
    done
    rgid="$(id -g "$RUNNER_USER")"
    pgids=" $(id -G "$PUSER") "
    # Only ever REMOVE access: the original mode, owner and group of every path socket are recorded first and the
    # assert proves none became more permissive. A world-writable socket (resolved, userdb, the system bus) goes to
    # root:<runner group> 0660: the runner had access through "other" and keeps it, everybody else loses it. Every
    # other socket only loses its "other" bits (and its group bits when the group is one of pheobe-run's).
    while read -r sock; do
        if [[ "$sock" == /* ]] && [ -S "$sock" ] && [ ! -L "$sock" ]; then sudo stat -c '%a %u %g %n' "$sock" 2> /dev/null || true; fi
    done < <(ss -xlnH 2> /dev/null | awk '{print $5}' | sort -u) | sudo tee /run/pheobe-sockets-before > /dev/null
    while read -r sock; do
        [[ "$sock" == /* ]] || continue
        [[ "$sock" =~ $SOCK_ALLOW ]] && continue
        [ -S "$sock" ] && [ ! -L "$sock" ] || continue
        read -r om og < <(sudo stat -c '%a %g' "$sock" 2> /dev/null || echo "0 0")
        if [ $(( 8#$om & 2 )) -ne 0 ]; then
            sudo chgrp "$rgid" "$sock" 2> /dev/null || true
            sudo chmod 660 "$sock" 2> /dev/null || true
        else
            sudo chmod o-rwx "$sock" 2> /dev/null || true
            case "$pgids" in *" $og "*) sudo chmod g-rwx "$sock" 2> /dev/null || true ;; esac
        fi
    done < <(ss -xlnH 2> /dev/null | awk '{print $5}' | sort -u)
    echo "isolate: abstract unix sockets and their owners (root view):" >&2
    sudo ss -xlnpH 2> /dev/null | awk '$5 ~ /^@/' | sed 's/^/isolate:   /' >&2 || true
    # systemd-udevd's worker/manager datagram socket (autobind name): udev ignores messages not sent by root, so it is
    # allowed; recorded here (root view) because only root can see the owner
    sudo ss -xlnpH 2> /dev/null | awk '$5 ~ /^@/ && /systemd-udevd|udev-worker/ {print $5}' | sort -u | sudo tee /run/pheobe-allowed-sockets > /dev/null
    # ---- no cron or at job can outlive the kill ----
    for f in /etc/cron.deny /etc/at.deny; do
        sudo touch "$f"; grep -qx "$PUSER" "$f" 2> /dev/null || echo "$PUSER" | sudo tee -a "$f" > /dev/null
    done
    echo "isolate: user $PUSER ready (groups: $(id -nG "$PUSER"))" >&2
    ;;
egress)
    port="${1:?port}"
    [[ "$port" =~ ^[0-9]+$ ]] || { echo "bad port" >&2; exit 2; }
    sudo iptables -I OUTPUT 1 -m owner --uid-owner "$PUSER" -j REJECT
    sudo iptables -I OUTPUT 1 -m owner --uid-owner "$PUSER" -o lo -p tcp -d 127.0.0.1 --dport "$port" -j ACCEPT
    command -v ip6tables > /dev/null || { echo "::error::ip6tables is missing: IPv6 egress cannot be closed" >&2; exit 1; }
    sudo ip6tables -I OUTPUT 1 -m owner --uid-owner "$PUSER" -j REJECT || { echo "::error::ip6tables rule failed" >&2; exit 1; }
    echo "isolate: $PUSER may reach only 127.0.0.1:$port" >&2
    ;;
drop-sudo)
    # The runner may become pheobe-run (it has to start it) but not root.
    tmp="$(mktemp)"
    printf '%s ALL=(%s) NOPASSWD: ALL\n' "$RUNNER_USER" "$PUSER" > "$tmp"
    sudo visudo -c -q -f "$tmp"
    # one privileged call: removing the old rule first would lock us out before the new one is in
    sudo bash -c 'rm -rf /etc/sudoers-rs /etc/sudoers-rs.d
                  for f in /etc/sudoers.d/*; do [ -e "$f" ] || continue; [ "$(basename "$f")" = README ] || rm -f "$f"; done
                  install -m 0440 -o root -g root "$1" "$2"
                  # the sudo that stays may be executed by the runner group only: pheobe-run cannot run it at all
                  chown root:"$4" "$3" && chmod 4750 "$3"' _ "$tmp" "/etc/sudoers.d/90-$RUNNER_USER-pheobe-only" "$(readlink -f /usr/bin/sudo)" "$(id -g "$RUNNER_USER")"
    rm -f "$tmp"
    sudo -k
    if sudo -n true 2> /dev/null; then echo "::error::$RUNNER_USER can still run sudo as root" >&2; exit 1; fi
    sudo -n -u "$PUSER" true || { echo "::error::cannot start commands as $PUSER" >&2; exit 1; }
    echo "isolate: $RUNNER_USER has no root; it can only run commands as $PUSER" >&2
    ;;
none-left)
    # exit 0 when pheobe-run has no process (as seen by the runner and by pheobe-run itself)
    n="$(count_procs)" || { echo "::error::cannot tell whether $PUSER has processes (ps or the sudo hop failed, or no such user)" >&2; exit 3; }
    [ "$n" = 0 ]
    ;;
kill)
    kill_all || { echo "::error::could not stop every process of $PUSER" >&2; exit 1; }
    ;;
assert)
    port="${1:?port}"
    set +e   # every check reports through bad(); a failing probe command must not end the script early
    fail=0
    ok() { echo "isolate assert ok:   $*" >&2; }
    note() { echo "isolate assert note: $*" >&2; }
    bad() { echo "::error::isolate assert FAILED: $*" >&2; fail=1; }
    if sudo -n true 2> /dev/null; then bad "runner has root"; else ok "runner: sudo -n true fails"; fi
    if as_pheobe /usr/bin/sudo -n true 2> /dev/null; then bad "$PUSER has sudo"; else ok "$PUSER: sudo -n true fails"; fi
    # every sudo implementation on the box (sudo.ws, sudo-rs reads /etc/sudoers-rs), for both users
    for sb in /usr/bin/sudo.ws /usr/bin/sudo-rs /usr/lib/cargo/bin/sudo /usr/bin/sudo; do
        [ -x "$sb" ] || continue
        if "$sb" -n true 2> /dev/null; then bad "$RUNNER_USER: $sb -n true works"; else ok "$RUNNER_USER: $sb -n true fails"; fi
        if as_pheobe "$sb" -n true 2> /dev/null; then bad "$PUSER: $sb -n true works"; else ok "$PUSER: $sb -n true fails"; fi
    done
    # egress: names prove only DNS; literal IPv4 and IPv6 addresses prove the IP path
    for u in https://example.com http://169.254.169.254/ http://127.0.0.1:1/ http://1.1.1.1/ "http://[2606:4700:4700::1111]/"; do
        if as_pheobe /usr/bin/curl -g -sS -m 6 -o /dev/null "$u" 2> /dev/null; then bad "$PUSER reached $u"; else ok "$PUSER cannot reach $u"; fi
    done
    if as_pheobe /usr/bin/python3 -c "import socket;socket.create_connection(('127.0.0.1',$port),3)" 2> /dev/null; then ok "$PUSER can reach the proxy port $port"; else bad "$PUSER cannot reach the proxy port $port"; fi
    for f in "${GITHUB_ENV:-}" "${GITHUB_OUTPUT:-}" "${GITHUB_PATH:-}" "${GITHUB_STEP_SUMMARY:-}"; do
        [ -n "$f" ] || continue
        if as_pheobe sh -c ": >> '$f'" 2> /dev/null; then bad "$PUSER can write $f"; else ok "$PUSER cannot write $(basename "$f")"; fi
    done
    home="$(getent passwd "$RUNNER_USER" | cut -d: -f6)"
    if as_pheobe ls "$home" > /dev/null 2>&1; then bad "$PUSER can list $home"; else ok "$PUSER cannot list the runner home"; fi
    [ "$(cat /proc/sys/kernel/yama/ptrace_scope 2> /dev/null || echo 0)" -ge 1 ] && ok "ptrace_scope >= 1" || bad "ptrace_scope < 1"

    # nothing outside its home and the scratch areas may be writable for pheobe-run (a planted "sudo" in
    # /usr/local/bin would be run by the runner user later)
    home="$(getent passwd "$RUNNER_USER" | cut -d: -f6)"
    wr="$(mktemp)"
    while read -r m; do
        as_pheobe find "$m" -xdev \( "${WRITABLE_PRUNE[@]}" \) -prune -o -writable ! -type l ! -type s -printf '%y %m %p\n' 2> /dev/null
    done < <(local_mounts) > "$wr"
    # field 1 = type, 2 = octal mode, rest = path. Only sticky DIRECTORIES are tolerated (pheobe-run may add names there,
    # not replace other users' files); a sticky bit on a file buys nothing
    nsticky="$(awk '$1 == "d" && length($2) == 4 && (substr($2, 1, 1) % 2) == 1 {n++} END {print n + 0}' "$wr")"
    hard="$(awk '!($1 == "d" && length($2) == 4 && (substr($2, 1, 1) % 2) == 1) {print substr($0, length($1) + length($2) + 3)}' "$wr" | head -30)"
    stickydirs="$(awk '$1 == "d" && length($2) == 4 && (substr($2, 1, 1) % 2) == 1 {print substr($0, length($1) + length($2) + 3)}' "$wr")"
    note "sticky directories pheobe-run can add names to ($nsticky), by top level: $(printf '%s\n' "$stickydirs" | awk -F/ 'NF > 1 {print "/"$2}' | sort | uniq -c | sort -rn | head -8 | tr '\n' ' ')"
    for d in $(echo "$ORIG_PATH" | tr : ' ') "$home"; do
        [ -n "$d" ] || continue
        if printf '%s\n' "$stickydirs" | grep -qxF "$d"; then bad "a sticky directory $PUSER can write into is on the original PATH or is the runner home: $d"; fi
    done
    if [ -n "$hard" ]; then bad "$PUSER can write outside its home and the scratch areas:"; printf '%s\n' "$hard" | head -30 | sed 's/^/    /' >&2; else ok "$PUSER can write nothing outside its home and /tmp /var/tmp /dev/shm /run (sticky dirs it may fill: $nsticky)"; fi
    rm -f "$wr"
    for p in /opt/pheobe /opt/pheobe/pheobe "$PBIN" /usr/local/bin /usr/bin /etc/passwd /etc/sudoers; do
        [ -e "$p" ] || continue
        if as_pheobe sh -c "[ -w '$p' ]"; then bad "$PUSER can write $p"; fi
    done

    # docker (and containerd) are root: neither user may use them
    if [ -x /usr/bin/docker ]; then
        if timeout 15 /usr/bin/docker info > /dev/null 2>&1; then bad "$RUNNER_USER can use docker"; else ok "docker info fails for $RUNNER_USER"; fi
        if as_pheobe timeout 15 /usr/bin/docker info > /dev/null 2>&1; then bad "$PUSER can use docker"; else ok "docker info fails for $PUSER"; fi
    else ok "docker is not installed"; fi
    for sock in $(docker_sockets); do
        for u in "$RUNNER_USER" "$PUSER"; do
            if [ "$(can_connect "$u" "$sock")" = yes ]; then bad "$u can connect to $sock"; else ok "$u cannot connect to $sock"; fi
        done
    done
    if getent group docker | grep -qw "$RUNNER_USER"; then bad "$RUNNER_USER is still a member of the docker group"; fi

    # other root-equivalent paths for the runner user without sudo
    note "runner groups now (a live process keeps its docker gid until restart; harmless: docker is stopped, masked and its sockets are 0600): $(id -nG)"
    bad_groups="$(getent group docker lxd disk shadow kmem sudo admin root 2> /dev/null | awk -F: -v u="$RUNNER_USER" '{n=split($4,a,","); for(i=1;i<=n;i++) if(a[i]==u) print $1}' | tr '\n' ' ')"
    [ -z "$bad_groups" ] && ok "$RUNNER_USER is in no privileged group (docker lxd disk shadow kmem sudo admin root)" || bad "$RUNNER_USER is in: $bad_groups"
    for d in /etc /etc/systemd/system /usr/lib/systemd/system /lib/systemd/system /etc/cron.d /etc/profile.d /etc/ld.so.conf.d /etc/sudoers.d /etc/pam.d /usr/lib /usr/sbin; do
        [ -d "$d" ] || continue
        if [ -w "$d" ]; then bad "$RUNNER_USER can write $d"; fi
    done
    for f in /etc/passwd /etc/shadow /etc/sudoers /etc/ld.so.preload; do
        [ -e "$f" ] || continue
        if [ -w "$f" ]; then bad "$RUNNER_USER can write $f"; fi
    done
    ok "$RUNNER_USER cannot write /etc, the systemd unit dirs, cron.d, profile.d, pam.d, sudoers.d"
    note "setuid-root binaries (not asserted, listed): $(find /usr /bin /sbin /opt -xdev -perm -4000 -user root -type f 2> /dev/null | tr '\n' ' ')"
    note "setuid/setgid files on trees the strip does not cover (squashfs /snap, /var, /home, /root; moot under no_new_privs): $(timeout 90 find /snap /var /home /root -xdev -perm /6000 -type f 2> /dev/null | head -20 | tr '\n' ' ')"
    note "cron/at: $(systemctl is-active cron atd 2> /dev/null | tr '\n' ' ') ; deny files list $PUSER: $(grep -lx "$PUSER" /etc/cron.deny /etc/at.deny 2> /dev/null | tr '\n' ' ')"
    for f in /etc/cron.deny /etc/at.deny; do grep -qx "$PUSER" "$f" 2> /dev/null || bad "$PUSER is not in $f"; done

    # setuid-root binaries: only the sudo that starts pheobe-run may keep the bit
    keep="$(readlink -f /usr/bin/sudo 2> /dev/null || echo /usr/bin/sudo)"
    suid="$(find /usr /bin /sbin /opt -xdev -perm -4000 -type f 2> /dev/null | grep -vxF "$keep" | tr '\n' ' ')"
    [ -z "$suid" ] && ok "no setuid binary left except $keep" || bad "setuid binaries still present: $suid"
    # file capabilities: removed in setup; none may be left runnable by pheobe-run (snap-confine, gst-ptp-helper ...)
    caps="$(getcap -r /usr /opt /bin /sbin 2> /dev/null)"
    runnable=""; kept=""
    while read -r f rest; do
        [ -n "$f" ] || continue
        if as_pheobe sh -c "[ -x '$f' ]"; then runnable="$runnable $f"; else kept="$kept $f"; fi
    done <<< "$caps"
    [ -z "$runnable" ] && ok "no file-capability binary is runnable by $PUSER (left but not executable for it:${kept:- none})" || bad "file-capability binaries runnable by $PUSER:$runnable"
    # the sudo that stays: root:<runner group> 4750, so pheobe-run cannot execute it, the runner still starts pheobe-run
    if [ "$(stat -c '%a %U %g' "$keep" 2> /dev/null)" = "4750 root $(id -g "$RUNNER_USER")" ]; then ok "$keep is root:<runner group> 4750"; else bad "$keep is not root:<runner group> 4750 ($(stat -c '%a %U %g' "$keep" 2> /dev/null))"; fi
    if as_pheobe sh -c "[ -x '$keep' ]"; then bad "$PUSER can execute $keep"; else ok "$PUSER cannot execute $keep"; fi
    if as_pheobe sh -c "[ -x /usr/bin/sudo ]"; then bad "$PUSER can execute /usr/bin/sudo"; else ok "$PUSER cannot execute /usr/bin/sudo"; fi
    if sudo -n -u "$PUSER" true 2> /dev/null; then ok "$RUNNER_USER can still start commands as $PUSER"; else bad "$RUNNER_USER can no longer start commands as $PUSER"; fi
    # RLIMIT_NPROC: lowered (soft and hard) in the run wrapper; the model cannot raise it again
    if [ "$(as_pheobe /usr/bin/bash -c "ulimit -u $NPROC_MAX; ulimit -Hu")" = "$NPROC_MAX" ] && ! as_pheobe /usr/bin/bash -c "ulimit -u $NPROC_MAX; ulimit -u $((NPROC_MAX * 2))" 2> /dev/null; then ok "a lowered process limit ($NPROC_MAX) cannot be raised by $PUSER"; else bad "$PUSER can raise its process limit"; fi
    # sockets: none may have become MORE permissive than it was (owner unchanged; for the runner, pheobe-run and an
    # unrelated uid the write bit, which is what connect() needs, after <= before)
    wacc() { # mode owner group uid gids...  -> 2 when that uid may write, else 0
        local m=$((8#$1)) o=$2 g=$3 u=$4 x; shift 4
        [ "$u" = "$o" ] && { echo $(((m >> 6) & 2)); return; }
        for x in "$@"; do [ "$x" = "$g" ] && { echo $(((m >> 3) & 2)); return; }; done
        echo $((m & 2))
    }
    ru="$(id -u "$RUNNER_USER")"; pu="$(id -u "$PUSER")"; rgs="$(id -G "$RUNNER_USER")"; pgs="$(id -G "$PUSER")"
    nsock=0; nunv=0; nwid=0
    while read -r bm bu bg bn; do
        [ -n "$bn" ] || continue
        cur="$(stat -c '%a %u %g' "$bn" 2> /dev/null)" || { nunv=$((nunv + 1)); continue; }
        read -r am au ag <<< "$cur"
        nsock=$((nsock + 1))
        if [ "$au" != "$bu" ]; then bad "socket $bn changed owner ($bu -> $au)"; nwid=$((nwid + 1)); continue; fi
        for who in "$ru $rgs" "$pu $pgs" "65534 65534"; do
            set -- $who; uid=$1; shift
            b="$(wacc "$bm" "$bu" "$bg" "$uid" "$@")"; a="$(wacc "$am" "$au" "$ag" "$uid" "$@")"
            if [ "$a" -gt "$b" ]; then bad "socket $bn became MORE permissive for uid $uid: $bm $bu:$bg -> $am $au:$ag"; nwid=$((nwid + 1)); fi
        done
    done < /run/pheobe-sockets-before
    [ "$nwid" = 0 ] && ok "no unix socket became more permissive in setup (compared before/after: $nsock; not statable now: $nunv)"
    if [ "$nsock" = 0 ]; then
        if ss -xlnH 2> /dev/null | awk '{print $5}' | grep -q '^/'; then bad "the before-snapshot of the unix sockets is empty or unreadable"; else note "no path unix sockets on this box"; fi
    fi
    # the process check fails closed: no answer is not "0 processes"
    if ISOLATE_PUSER=pheobe-no-such-user /usr/bin/bash "$0" none-left > /dev/null 2>&1; then bad "none-left says 0 for a user that does not exist"; else ok "none-left fails closed when the user does not exist"; fi
    if ISOLATE_PUSER=nobody /usr/bin/bash "$0" none-left > /dev/null 2>&1; then bad "none-left says 0 when the sudo hop fails"; else ok "none-left fails closed when the sudo hop fails"; fi
    if ISOLATE_TEST_HOP_SLEEP=30 ISOLATE_COUNT_TIMEOUT=3 timeout 40 /usr/bin/bash "$0" none-left > /dev/null 2>&1; then bad "none-left says 0 when the hop hangs"; else ok "none-left fails closed when the hop hangs (timeout)"; fi
    # DNS is an egress channel (systemd-resolved sends queries upstream for anyone who can ask it): pheobe-run must
    # not be able to ask, by any route; the runner (the proxy's user) must still resolve names
    if as_pheobe /usr/bin/getent hosts example.com > /dev/null 2>&1; then bad "$PUSER can resolve names (getent)"; else ok "$PUSER: getent hosts example.com fails"; fi
    if as_pheobe /usr/bin/python3 -c "import socket;socket.gethostbyname('example.com')" 2> /dev/null; then bad "$PUSER can resolve names (python)"; else ok "$PUSER: python name lookup fails"; fi
    for rs in /run/systemd/resolve/io.systemd.Resolve /run/systemd/resolve/io.systemd.Resolve.Monitor /run/systemd/userdb/io.systemd.DynamicUser /run/dbus/system_bus_socket; do
        [ -S "$rs" ] || continue
        if [ "$(can_connect "$PUSER" "$rs")" = yes ]; then bad "$PUSER can connect to $rs"; else ok "$PUSER cannot connect to $rs"; fi
    done
    if [ -x /usr/bin/resolvectl ]; then
        if as_pheobe timeout 10 /usr/bin/resolvectl query example.com > /dev/null 2>&1; then bad "$PUSER: resolvectl query works (varlink or D-Bus)"; else ok "$PUSER: resolvectl query fails"; fi
    fi
    if [ -x /usr/bin/busctl ] && [ -S /run/dbus/system_bus_socket ]; then
        if as_pheobe timeout 10 /usr/bin/busctl --system call org.freedesktop.resolve1 /org/freedesktop/resolve1 org.freedesktop.resolve1.Manager ResolveHostname isit 0 example.com 0 0 > /dev/null 2>&1; then bad "$PUSER: D-Bus resolve1.ResolveHostname works"; else ok "$PUSER: D-Bus resolve1.ResolveHostname fails"; fi
    fi
    if [ "${ISOLATE_EXPECT_DNS:-}" = 1 ]; then
        if /usr/bin/python3 -c "import socket;socket.gethostbyname('api.github.com')" 2> /dev/null; then ok "$RUNNER_USER still resolves names (the proxy's upstream lookup)"; else bad "$RUNNER_USER can no longer resolve names"; fi
    fi
    # positive control for the kill check: the check must SEE a live process of pheobe-run, and the kill must remove it,
    # otherwise "no process left" later could be blindness (hidepid) rather than truth
    as_pheobe sh -c 'setsid sleep 300 > /dev/null 2>&1 < /dev/null &'
    sleep 0.5
    if [ "$(count_procs)" -ge 1 ]; then ok "kill check positive control: a live pheobe-run process is seen ($(count_procs))"; else bad "kill check is blind: it does not see a live pheobe-run sleeper"; fi
    if kill_all && [ "$(count_procs)" = 0 ]; then ok "kill check positive control: the sleeper was killed and the check sees none"; else bad "could not kill the pheobe-run sleeper"; fi
    # positive control 2: a ZOMBIE LEADER WITH A LIVE THREAD (the main thread calls SYS_exit, another thread keeps
    # running): plain `ps` shows state Z for the process. The check must count it alive; the kill must stop it.
    as_pheobe tee /tmp/.pheobe-zl.py > /dev/null <<'PYEOF'
import ctypes, threading, time
def w():
    while True:
        with open("/tmp/.pheobe-zl.out", "a") as f: f.write("tick\n")
        time.sleep(0.2)
threading.Thread(target=w).start()
time.sleep(0.3)
ctypes.CDLL(None).syscall(60, 0)
PYEOF
    as_pheobe sh -c 'rm -f /tmp/.pheobe-zl.out; setsid /usr/bin/python3 /tmp/.pheobe-zl.py > /dev/null 2>&1 < /dev/null &'
    sleep 1.5
    note "zombie-leader fixture, ps -o stat of the leader: $(/usr/bin/ps -U "$PUSER" -o stat=,nlwp=,comm= 2> /dev/null | tr '\n' ';')"
    if n="$(count_procs)" && [ "$n" -ge 1 ]; then ok "kill check positive control: a zombie leader with a live thread is counted alive ($n)"; else bad "zombie leader with a live thread is not counted as alive (count: ${n:-failed})"; fi
    kill_all
    s1="$(as_pheobe sh -c "wc -c < /tmp/.pheobe-zl.out" 2> /dev/null || echo x)"; sleep 0.8; s2="$(as_pheobe sh -c "wc -c < /tmp/.pheobe-zl.out" 2> /dev/null || echo y)"
    if [ "$s1" = "$s2" ] && [ "$(count_procs)" = 0 ]; then ok "kill check positive control: the zombie-leader process was killed (heartbeat stopped, none left)"; else bad "the zombie-leader process survived the kill"; fi
    as_pheobe rm -f /tmp/.pheobe-zl.py /tmp/.pheobe-zl.out
    # kill_all must not run anything the model wrote: a .pth in pheobe-run's user site-packages is executed by a plain
    # python3 started with that HOME (sanity-checked first, so this test cannot pass vacuously)
    site="$(as_pheobe /usr/bin/python3 -c 'import site;print(site.getusersitepackages())' 2> /dev/null)"
    as_pheobe sh -c "rm -f /tmp/.pheobe-pth-ran; mkdir -p '$site' && printf 'import os; open(\"/tmp/.pheobe-pth-ran\", \"w\").close()\n' > '$site/zz-plant.pth'"
    as_pheobe /usr/bin/python3 -c 'pass' 2> /dev/null
    if as_pheobe sh -c '[ -e /tmp/.pheobe-pth-ran ]'; then ok "sanity: the planted .pth is run by a plain python3 as $PUSER"; else bad "the planted .pth is not run by a plain python3 (the -I -S test below would be vacuous)"; fi
    as_pheobe rm -f /tmp/.pheobe-pth-ran
    kill_all
    if as_pheobe sh -c '[ -e /tmp/.pheobe-pth-ran ]'; then bad "kill_all executed a .pth the model wrote in its home"; else ok "kill_all does not load the model's site-packages (-I -S): the planted .pth did not run"; fi
    as_pheobe sh -c "rm -f /tmp/.pheobe-pth-ran '$site/zz-plant.pth'"
    # unix sockets are outside iptables: list them, try to connect as pheobe-run, compare with an allowlist
    command -v ss > /dev/null || bad "ss is missing: cannot list unix sockets"
    allow="$SOCK_ALLOW"
    allowed_extra="$(cat /run/pheobe-allowed-sockets 2> /dev/null || true)"
    while read -r sock; do
        [ -n "$sock" ] || continue
        mode="-"; [[ "$sock" == @* ]] || mode="$(stat -c '%a %U' "$sock" 2> /dev/null || echo '?')"
        got="$(can_connect "$PUSER" "$sock")"
        if [ "$got" = yes ] && ! [[ "$sock" =~ $allow ]] && ! grep -qxF "$sock" <<< "$allowed_extra"; then bad "$PUSER can connect to unix socket $sock (mode $mode): $(ss -xlnH 2> /dev/null | awk -v s="$sock" '$5 == s')"
        else note "unix socket $sock mode $mode: $PUSER connect=$got"; fi
    done < <(ss -xlnH 2> /dev/null | awk '{print $5}' | sort -u)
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
    ( cd "$PHOME" && timeout "$secs" /usr/bin/sudo -n -u "$PUSER" env -i HOME="$PHOME" PATH="$PATH_FOR_PHEOBE" LANG=C.UTF-8 \
        PHEOBE_BASE_URL="$PHEOBE_BASE_URL" PHEOBE_MODEL="$PHEOBE_MODEL" PHEOBE_PROVIDER=openai PHEOBE_MEMORY=none \
        PHEOBE_API_KEY="$PHEOBE_API_KEY" PHEOBE_TIMEOUT_SECS="${PHEOBE_TIMEOUT_SECS:-900}" PHEOBE_LEARNING_DIR="$PHOME/learning" \
        /usr/bin/setpriv --no-new-privs /usr/bin/bash -c "ulimit -u $NPROC_MAX && exec \"\$@\"" _ "$PBIN" run "$PHOME/task.json" --json ) > "$out.raw" || rc=$?
    # nothing of the model's may keep running (and rewriting review.md) while we read it. kill(-1) walks
    # the task list under a lock, so a process that keeps forking cannot slip past it. Fail closed.
    killed=0; kill_all && killed=1
    if [ "$killed" = 1 ] && jq -e 'type == "object" and has("ok")' "$out.raw" > /dev/null 2>&1; then jq . "$out.raw" > "$out"
    elif [ "$killed" = 1 ]; then jq -n --argjson rc "$rc" '{ok:false, blocked:("pheobe exited " + ($rc|tostring) + " without a JSON report")}' > "$out"
    else
        echo "::error::could not stop every process of $PUSER; discarding the run" >&2
        jq -n '{ok:false, blocked:"could not stop the pheobe user processes"}' > "$out"; rc=1
    fi
    rm -f "$out.raw"
    echo "isolate: pheobe exit $rc, report $out" >&2
    [ "$killed" = 1 ] || exit 1
    ;;
*)
    sed -n '2,19p' "$0" >&2
    exit 2
    ;;
esac
