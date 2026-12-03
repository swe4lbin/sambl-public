#!/bin/sh
# Sambl's runner on a check host (docs/adr/007-remote-check-host.md).
#
# The daemon calls `sh <base>/bin/sambl-remote-<hash>.sh <verb>` over SSH
# and sends `key=value` lines on stdin, ended by an empty line, so no user
# text passes through a shell command line. `run` keeps stdin open after
# them as a lifeline: at EOF (the daemon or its ssh went away) the
# command's unit is killed. The runner's own lines go to stderr with a
# `SAMBL-REMOTE ` prefix; a command's output goes to stdout.
#
# On macOS (`uname -s` = Darwin) there is no systemd: a command runs in a
# process group of its own instead of a scope, the runner enforces its time
# limit, and a soft memory cap samples the group's RSS (ADR-007 section
# 10). Every other system takes the systemd path.
#
# Layout under <base>:
#   bin/                                the runner, by content hash
#   env.sh                              optional, by hand: the commands' env
#   units/<unit>.pgid                   macOS: the process group of a unit
#   cache/                              shared package caches
#   <ws>/mirrors/<repo>.git             bare mirror per workspace repo
#   <ws>/checkouts/<key>/<repo rel>/    worktree of that mirror
#   <ws>/state/<key>/<repo>.setup       last setup that passed
#   <ws>/state/<key>/local              the local checkout it mirrors
#   <ws>/out/<instance>/<check>/<n>/    VERIFY_OUT until `fetch-out`
set -u
verb=${1:-}
base=$(cd "$(dirname "$0")/.." && pwd)

say() { printf 'SAMBL-REMOTE %s\n' "$*" >&2; }

os=$(uname -s 2>/dev/null)
if [ "$os" = Darwin ]; then
    # A login over ssh gets /usr/bin:/bin:/usr/sbin:/sbin: Homebrew's git
    # and node come first.
    for d in /usr/local/bin /opt/homebrew/bin; do
        [ -d "$d" ] && PATH=$d:$PATH
    done
    export PATH
fi
# The host's own environment for its commands, kept by hand in
# <base>/env.sh (`export PATH=/opt/homebrew/opt/node@24/bin:$PATH`, a
# CHROME_BIN): a Mac reads no /etc/environment for an ssh login. Sourced
# before the request is read, so it cannot change the runner's variables;
# its output is dropped and an unset variable in it does not stop us; one
# that does not parse is left out (sourcing it would end this shell).
if [ -f "$base/env.sh" ]; then
    if sh -n "$base/env.sh" 2>/dev/null; then
        set +u
        . "$base/env.sh" </dev/null >/dev/null 2>&1
        set -u
    else
        say "error $base/env.sh does not parse (sh -n): not used"
    fi
fi
units=$base/units

# An id: a single path segment of safe characters.
safe() {
    case $1 in
    '' | . | .. | *[!A-Za-z0-9._-]*)
        say "error bad id '$1'"
        exit 2
        ;;
    esac
}

# A relative path inside the checkout: no `..` and not absolute.
rel_ok() {
    case "/$1/" in
    *'/../'* | '//'*)
        say "error bad path '$1'"
        exit 2
        ;;
    esac
}

ws='' key='' unit='' dir='.' cmd='' check='' mem='' runtime=''
state='' state_value='' instance='' index='' repos='' plan_bases=''
local='' max_kb=0 keep=1 removes='' spares='' cache_days=14 min_free_mb=0
while IFS= read -r line; do
    [ -z "$line" ] && break
    case $line in
    ws=*) ws=${line#ws=} ;;
    key=*) key=${line#key=} ;;
    unit=*) unit=${line#unit=} ;;
    dir=*) dir=${line#dir=} ;;
    cmd=*) cmd=${line#cmd=} ;;
    check=*) check=${line#check=} ;;
    mem=*) mem=${line#mem=} ;;
    runtime=*) runtime=${line#runtime=} ;;
    state=*) state=${line#state=} ;;
    state_value=*) state_value=${line#state_value=} ;;
    instance=*) instance=${line#instance=} ;;
    index=*) index=${line#index=} ;;
    repo=*) repos="$repos${line#repo=}
" ;;
    plan_base=*) plan_bases="$plan_bases${line#plan_base=}
" ;;
    local=*) local=${line#local=} ;;
    max_kb=*) max_kb=${line#max_kb=} ;;
    keep=*) keep=${line#keep=} ;;
    remove=*) removes="$removes${line#remove=}
" ;;
    spare=*) spares="$spares${line#spare=}
" ;;
    cache_days=*) cache_days=${line#cache_days=} ;;
    min_free_mb=*) min_free_mb=${line#min_free_mb=} ;;
    esac
done

# Each `repo=<slug> <sha> <rel>` line ("." = the checkout root).
each_repo() {
    printf '%s' "$repos" | while IFS= read -r entry; do
        [ -z "$entry" ] && continue
        slug=${entry%% *}
        rest=${entry#* }
        sha=${rest%% *}
        rel=${rest#* }
        safe "$slug"
        safe "$sha"
        rel_ok "$rel"
        "$@" "$slug" "$sha" "$rel" || exit 1
    done
}

mirror_of() { printf '%s/%s/mirrors/%s.git' "$base" "$ws" "$1"; }

# A number, else 0.
num() {
    case $1 in
    '' | *[!0-9]*) echo 0 ;;
    *) echo "$1" ;;
    esac
}

free_mb() {
    free_kb=$(df -Pk "$base" 2>/dev/null | awk 'NR == 2 { print $4 }')
    echo $(($(num "$free_kb") / 1024))
}

# Remove remote checkout `<ws> <key>` with its state, and its worktrees
# and last ref from the workspace's mirrors.
remove_checkout() {
    rws=${1%% *}
    rkey=${1#* }
    safe "$rws"
    safe "$rkey"
    [ -d "$base/$rws/checkouts/$rkey" ] || [ -d "$base/$rws/state/$rkey" ] || return 0
    rm -rf "$base/$rws/checkouts/$rkey" "$base/$rws/state/$rkey"
    for m in "$base/$rws"/mirrors/*.git; do
        [ -d "$m" ] || continue
        git -C "$m" worktree prune 2>/dev/null
        git -C "$m" update-ref -d "refs/sambl/last/$rkey" 2>/dev/null
    done
    echo "removed $rws $rkey"
}

# macOS: start "$@" in the background as the leader of a new session, so
# of a process group whose id is `$!`: perl's setsid, else job control.
in_group() {
    if perl -MPOSIX -e 1 >/dev/null 2>&1; then
        perl -MPOSIX -e 'POSIX::setsid(); exec { $ARGV[0] } @ARGV or die "exec $ARGV[0]: $!\n"' "$@" &
    else
        set -m
        "$@" &
        set +m
    fi
}

# macOS: the column $2 (pid, rss) of each process in group $1.
group_ps() {
    ps -A -o pgid=,"$2"= 2>/dev/null | awk -v g="$1" '$1 == g { print $2 }'
}

# macOS: kill process group $1, then any straggler still in it until it
# is empty, at most 5 rounds: a process its members were starting as it
# died can join it a moment later where fork is not atomic (Cygwin), and
# one left behind keeps the run's connection open with its output.
group_kill() {
    kill -KILL -- "-$1" 2>/dev/null || kill -KILL "$1" 2>/dev/null
    for round in 1 2 3 4 5; do
        left=$(group_ps "$1" pid)
        [ -n "$left" ] || return 0
        for p in $left; do
            kill -KILL "$p" 2>/dev/null
        done
        sleep 0.2
    done
}

# macOS: kill unit $1's group, and keep it from starting when it has not
# yet (its run looks for the `.killed` file after writing `.pgid`).
unit_kill() {
    mkdir -p "$units"
    : >"$units/$1.killed"
    g=$(head -n 1 "$units/$1.pgid" 2>/dev/null)
    case $g in '' | *[!0-9]*) return 0 ;; esac
    echo "killed $1"
    group_kill "$g"
}

# macOS: watch unit $1's group (id $2) each second until it is gone: its
# peak RSS (KiB) into `.peak`; above `mem` MiB of RSS it kills the group
# and writes the processes it had into `.oom`; after `runtime` seconds it
# kills the group and writes `.timeout`. One `ps` per sample. It outlives
# a runner that died with its connection, and removes `.pgid` once the
# group is empty, so no later `kill` or `reap` hits a reused group id.
guard() {
    cap_kb=$(($(num "$mem") * 1024))
    limit=$(num "$runtime")
    end=0
    [ "$limit" -gt 0 ] && end=$(($(date +%s) + limit))
    peak=0
    killed=0
    while :; do
        sample=$(ps -A -o pgid=,rss= 2>/dev/null | awk -v g="$2" '$1 == g { n++; kb += $2 } END { print n + 0, kb + 0 }')
        n=$(num "${sample% *}")
        kb=$(num "${sample#* }")
        if [ "$n" -eq 0 ] && ! kill -0 "$2" 2>/dev/null; then
            rm -f "$units/$1.pgid"
            return 0
        fi
        if [ "$kb" -gt "$peak" ]; then
            peak=$kb
            echo "$peak" >"$units/$1.peak"
        fi
        if [ "$killed" = 1 ]; then
            group_kill "$2"
        elif [ "$cap_kb" -gt 0 ] && [ "$kb" -gt "$cap_kb" ]; then
            echo "$n" >"$units/$1.oom"
            group_kill "$2"
            killed=1
        elif [ "$end" -gt 0 ] && [ "$(date +%s)" -ge "$end" ]; then
            : >"$units/$1.timeout"
            group_kill "$2"
            killed=1
        fi
        sleep 1
    done
}

# macOS: run `cmd` in `wd` as unit `unit`, a process group of its own
# under `guard`; the lifeline's EOF kills the group. Sets `code`.
darwin_run() {
    mkdir -p "$units"
    rm -f "$units/$unit.peak" "$units/$unit.oom" "$units/$unit.timeout"
    exec 4<&0
    (
        cat <&4 >/dev/null
        unit_kill "$unit"
    ) >/dev/null 2>&1 &
    watch=$!
    exec 4<&-
    say "unit $unit"
    say "cap soft-rss"
    cd "$wd" || exit 2
    if [ -e "$units/$unit.killed" ]; then
        # Killed before it started: it never does.
        code=137
        kill "$watch" 2>/dev/null
        wait "$watch" 2>/dev/null
        rm -f "$units/$unit.killed"
        return 0
    fi
    in_group sh -c 'sh -c "$1" </dev/null 2>&1' sambl "$cmd" </dev/null
    pid=$!
    echo "$pid" >"$units/$unit.pgid"
    [ -e "$units/$unit.killed" ] && group_kill "$pid"
    guard "$unit" "$pid" >/dev/null 2>&1 </dev/null &
    guarding=$!
    # (Without its "Killed: 9" notice on stderr.)
    wait "$pid" 2>/dev/null
    code=$?
    kill "$guarding" 2>/dev/null
    wait "$guarding" 2>/dev/null
    # What it left running goes with it (a Linux scope keeps it until
    # RuntimeMaxSec).
    group_kill "$pid"
    rm -f "$units/$unit.pgid"
    kill "$watch" 2>/dev/null
    wait "$watch" 2>/dev/null
    kills=$(num "$(head -n 1 "$units/$unit.oom" 2>/dev/null)")
    peak=$(num "$(head -n 1 "$units/$unit.peak" 2>/dev/null)")
    say "oom $kills peak $((peak * 1024))"
    if [ -e "$units/$unit.timeout" ]; then
        say "error the time limit of $runtime s on the host was reached: its process group was killed"
    fi
    rm -f "$units/$unit.peak" "$units/$unit.oom" "$units/$unit.timeout" "$units/$unit.killed"
}

case $verb in
probe)
    echo "runner=ok"
    if [ "$os" = Darwin ]; then
        echo "os=darwin"
        echo "git=$(git --version 2>/dev/null)"
        if ps -A -o pgid=,rss= 2>/dev/null | awk 'NF != 2 || $1 !~ /^[0-9]+$/ || $2 !~ /^[0-9]+$/ { bad = 1 } END { exit bad || NR == 0 }'; then
            echo "ps=ok"
        else
            echo "ps=$(ps -A -o pgid=,rss= 2>&1 | head -n 1)"
        fi
        # A sleep in a group of its own: its group id must be its pid.
        if perl -MPOSIX -e 1 >/dev/null 2>&1; then how=setsid; else how=job-control; fi
        in_group sleep 30 </dev/null >/dev/null 2>&1
        p=$!
        group=
        for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
            group=$(ps -o pgid= -p "$p" 2>/dev/null | tr -d ' ')
            [ "$group" = "$p" ] && break
            sleep 0.1
        done
        kill -KILL -- "-$p" 2>/dev/null || kill -KILL "$p" 2>/dev/null
        wait "$p" 2>/dev/null
        if [ "$group" = "$p" ]; then
            echo "group=$how"
        else
            echo "group=none ($how left process $p in group '$group')"
        fi
        mem_b=$(sysctl -n hw.memsize 2>/dev/null)
        [ -n "$mem_b" ] && echo "mem_mb=$(($(num "$mem_b") / 1048576))"
        free_kb=$(df -Pk "$base" 2>/dev/null | awk 'NR == 2 { print $4 }')
        [ -n "$free_kb" ] && echo "free_mb=$((free_kb / 1024))"
        # A file named in lower case, looked up in upper case.
        t=$base/.sambl-case-$$
        : >"$t-a"
        if [ -e "$t-A" ]; then echo "case_sensitive=no"; else echo "case_sensitive=yes"; fi
        rm -f "$t-a"
        echo "boot_id=$(sysctl -n kern.boottime 2>/dev/null | sed -n 's/^{ sec = \([0-9]*\).*/\1/p')"
        exit 0
    fi
    echo "git=$(git --version 2>/dev/null)"
    if out=$(systemd-run --user --scope --quiet --collect -p MemoryMax=64M true 2>&1); then
        echo "systemd=ok"
    else
        echo "systemd=$(printf '%s' "$out" | head -n 1)"
    fi
    mem_kb=$(sed -n 's/^MemTotal: *\([0-9]*\) kB.*/\1/p' /proc/meminfo 2>/dev/null)
    [ -n "$mem_kb" ] && echo "mem_mb=$((mem_kb / 1024))"
    free_kb=$(df -Pk "$base" 2>/dev/null | awk 'NR == 2 { print $4 }')
    [ -n "$free_kb" ] && echo "free_mb=$((free_kb / 1024))"
    echo "boot_id=$(cat /proc/sys/kernel/random/boot_id 2>/dev/null)"
    ;;
prepare)
    safe "$ws"
    init_mirror() {
        m=$(mirror_of "$1")
        [ -d "$m" ] || git init -q --bare "$m"
    }
    each_repo init_mirror || exit 1
    ;;
checkout)
    safe "$ws"
    safe "$key"
    safe "$check"
    safe "$instance"
    co=$base/$ws/checkouts/$key
    mkdir -p "$co" || exit 1
    touch "$co"
    if [ -n "$local" ]; then
        mkdir -p "$base/$ws/state/$key"
        printf '%s
' "$local" >"$base/$ws/state/$key/local"
    fi
    check_out() {
        m=$(mirror_of "$1")
        if [ "$3" = . ]; then path=$co; else path=$co/$3; fi
        if [ -e "$path/.git" ]; then
            git -C "$path" checkout -q --detach --force "$2" &&
                git -C "$path" clean -q -ffd || return 1
        else
            if [ "$3" != . ]; then rm -rf "$path"; fi
            mkdir -p "$(dirname "$path")"
            git -C "$m" worktree prune
            git -C "$m" worktree add -q --detach --force "$path" "$2" || return 1
        fi
        git -C "$m" update-ref "refs/sambl/last/$key" "$2"
        git -C "$m" update-ref -d "refs/sambl/checks/$instance/$check" 2>/dev/null
        echo "setup $1 $(head -n 1 "$base/$ws/state/$key/$1.setup" 2>/dev/null)"
    }
    each_repo check_out || exit 1
    ;;
run)
    safe "$ws"
    safe "$key"
    safe "$unit"
    safe "$check"
    safe "$instance"
    safe "$index"
    rel_ok "$dir"
    wd=$base/$ws/checkouts/$key
    [ "$dir" != . ] && wd=$wd/$dir
    if [ ! -d "$wd" ]; then
        say "error no folder $dir in the remote checkout"
        exit 2
    fi
    out=$base/$ws/out/$instance/$check/$index
    rm -rf "$out"
    mkdir -p "$out"
    cache=$base/cache
    export SAMBL_CHECK_ID="$check" VERIFY_OUT="$out"
    export XDG_CACHE_HOME="$cache/xdg" npm_config_cache="$cache/npm"
    export npm_config_store_dir="$cache/pnpm-store" YARN_CACHE_FOLDER="$cache/yarn"
    # Each `plan_base=<SAMBL_BASE[_REPO]> <sha> <rel>` line: exported when
    # that commit is in the repo's checkout here, else left unset.
    for name in $(env | sed -n 's/^\(SAMBL_BASE[A-Za-z0-9_]*\)=.*/\1/p'); do
        unset "$name"
    done
    while IFS=' ' read -r bname bsha brel; do
        [ -n "$bname" ] || continue
        case $bname in SAMBL_BASE | SAMBL_BASE_*) ;; *) continue ;; esac
        case $bname in *[!A-Z0-9_]*) continue ;; esac
        case $bsha in '' | *[!0-9a-f]*) continue ;; esac
        rel_ok "$brel"
        bdir=$base/$ws/checkouts/$key
        [ "$brel" != . ] && bdir=$bdir/$brel
        if git -C "$bdir" cat-file -e "$bsha^{commit}" 2>/dev/null; then
            export "$bname=$bsha"
        else
            echo "# $bname is not set: commit $bsha is not in $brel on this host"
        fi
    done <<EOF
$plan_bases
EOF
    if [ "$os" = Darwin ]; then
        darwin_run
        if [ "$code" -eq 0 ] && [ -n "$state" ]; then
            safe "$state"
            mkdir -p "$base/$ws/state/$key"
            printf '%s\n' "$state_value" >"$base/$ws/state/$key/$state.setup"
        fi
        say "exit $code"
        exit 0
    fi
    set -- -p MemorySwapMax=0
    case $mem in '' | 0) ;; *) set -- "$@" -p "MemoryMax=${mem}M" ;; esac
    case $runtime in '' | 0) ;; *) set -- "$@" -p "RuntimeMaxSec=$runtime" ;; esac
    # The lifeline: the rest of stdin (on fd 4: a background job's own
    # stdin is /dev/null). At EOF the unit goes.
    exec 4<&0
    (
        cat <&4 >/dev/null
        systemctl --user kill -s KILL "$unit.scope"
    ) >/dev/null 2>&1 &
    watch=$!
    exec 4<&-
    say "unit $unit"
    cd "$wd" || exit 2
    # The command in a capped scope. Before it exits, the scope's shell
    # reports the scope's OOM kills and memory peak on fd 3 (stderr).
    systemd-run --user --scope --quiet --collect --unit="$unit" "$@" -- sh -c '
        sh -c "$1" </dev/null 2>&1
        code=$?
        cg=$(sed -n "s/^0:://p" /proc/self/cgroup 2>/dev/null)
        if [ -n "$cg" ] && [ -r "/sys/fs/cgroup$cg/memory.events" ]; then
            oom=$(sed -n "s/^oom_kill //p" "/sys/fs/cgroup$cg/memory.events")
            peak=$(cat "/sys/fs/cgroup$cg/memory.peak" 2>/dev/null)
            printf "SAMBL-REMOTE oom %s peak %s\n" "${oom:-0}" "${peak:-0}" >&3
        fi
        exit $code' sambl "$cmd" 3>&2 2>&1 </dev/null
    code=$?
    kill "$watch" 2>/dev/null
    wait "$watch" 2>/dev/null
    # VERIFY_OUT stays for `fetch-out`.
    if [ "$code" -eq 0 ] && [ -n "$state" ]; then
        safe "$state"
        mkdir -p "$base/$ws/state/$key"
        printf '%s\n' "$state_value" >"$base/$ws/state/$key/$state.setup"
    fi
    say "exit $code"
    ;;
fetch-out)
    # A command's VERIFY_OUT as tar on stdout (nothing when it is empty or
    # `keep=0`), then removed.
    safe "$ws"
    safe "$check"
    safe "$instance"
    safe "$index"
    out=$base/$ws/out/$instance/$check/$index
    code=0
    if [ "$keep" = 1 ] && [ -d "$out" ] && [ -n "$(ls -A "$out" 2>/dev/null)" ]; then
        size_kb=$(num "$(du -sk "$out" 2>/dev/null | awk '{ print $1 }')")
        max_kb=$(num "$max_kb")
        if [ "$max_kb" -gt 0 ] && [ "$size_kb" -gt "$max_kb" ]; then
            say "too-big $((size_kb / 1024))"
            code=3
        else
            # COPYFILE_DISABLE: no `._*` files from macOS's tar.
            COPYFILE_DISABLE=1 tar -C "$out" -cf - . || code=$?
        fi
    fi
    rm -rf "$out"
    rmdir "$base/$ws/out/$instance/$check" 2>/dev/null
    exit $code
    ;;
list)
    # Each remote checkout: `checkout <ws> <key> <seconds since its last
    # checkout> <local checkout or nothing>`, then the free space.
    now=$(date +%s)
    for co in "$base"/*/checkouts/*; do
        [ -d "$co" ] || continue
        lkey=${co##*/}
        lws=${co%/checkouts/*}
        lws=${lws##*/}
        at=$(num "$(stat -c %Y "$co" 2>/dev/null || stat -f %m "$co" 2>/dev/null)")
        lpath=$(head -n 1 "$base/$lws/state/$lkey/local" 2>/dev/null)
        echo "checkout $lws $lkey $((now - at)) $lpath"
    done
    echo "free_mb=$(free_mb)"
    ;;
trim)
    # Remove the `remove=<ws> <key>` checkouts, then `spare=` ones (least
    # recently used first) while under `min_free_mb` free, package cache
    # files unused for `cache_days`, VERIFY_OUT folders left two days ago;
    # then report the disk.
    printf '%s' "$removes" | while IFS= read -r entry; do
        [ -n "$entry" ] && remove_checkout "$entry"
    done
    printf '%s' "$spares" | while IFS= read -r entry; do
        [ -n "$entry" ] || continue
        [ "$(free_mb)" -ge "$(num "$min_free_mb")" ] && break
        remove_checkout "$entry"
    done
    days=$(num "$cache_days")
    if [ "$days" -gt 0 ] && [ -d "$base/cache" ]; then
        gone=$(find "$base/cache" -type f -atime +$((days - 1)) -mtime +$((days - 1)) -print -exec rm -f {} + 2>/dev/null | wc -l)
        find "$base/cache" -mindepth 1 -type d -empty -delete 2>/dev/null
        echo "cache_removed=$(num "$(echo $gone)")"
    fi
    for o in "$base"/*/out; do
        [ -d "$o" ] && find "$o" -mindepth 2 -maxdepth 2 -type d -mmin +2880 -exec rm -rf {} + 2>/dev/null
    done
    # macOS: kill marks of units that never ran.
    [ -d "$units" ] && find "$units" -type f -name '*.killed' -mmin +2880 -exec rm -f {} + 2>/dev/null
    echo "used_mb=$(($(num "$(du -sk "$base" 2>/dev/null | awk '{ print $1 }')") / 1024))"
    echo "free_mb=$(free_mb)"
    ;;
kill)
    safe "$unit"
    if [ "$os" = Darwin ]; then
        unit_kill "$unit"
        exit 0
    fi
    systemctl --user kill -s KILL "$unit.scope" 2>&1
    exit 0
    ;;
reap)
    safe "$instance"
    if [ "$os" = Darwin ]; then
        for f in "$units/sambl-$instance-"*.pgid; do
            [ -e "$f" ] || continue
            u=${f##*/}
            unit_kill "${u%.pgid}" >/dev/null
            rm -f "$f" "$units/${u%.pgid}.killed"
        done
    else
        systemctl --user kill -s KILL "sambl-$instance-*" >/dev/null 2>&1
    fi
    for w in "$base"/*/out/"$instance"; do
        [ -d "$w" ] && rm -rf "$w"
    done
    exit 0
    ;;
*)
    say "error unknown verb '$verb'"
    exit 2
    ;;
esac
