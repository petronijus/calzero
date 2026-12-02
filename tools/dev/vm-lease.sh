#!/usr/bin/env bash
# vm-lease.sh — borrows an on-demand build VM on a Proxmox host for one
# build, and gives everything back afterwards (`just package-macos` uses it
# for the macOS VM when the release is not cut on a Mac).
#
#   tools/dev/vm-lease.sh up     make room, start the VM, wait for its ssh
#   tools/dev/vm-lease.sh down   shut the VM down, start what up stopped
#   tools/dev/vm-lease.sh status
#
# `up` checks the host's available memory against what the VM is given
# (plus a reserve) and, while it does not fit, shuts down the VMs the
# configuration allows, one at a time, in its order — never one with a
# passed-through device, never one it was not allowed. What it stopped, and
# whether it started the VM itself, is written to a state file, so `down`
# restores exactly that, even from another shell after a failed build. A VM
# that was already running before `up` is left running by `down`.
#
# The configuration (the owner's homelab: hosts, VM ids, which VMs may make
# room) is not in this repository: $CALZERO_VM_CONFIG, else
# private/build-vm.sh, a shell file that sets
#   PVE_SSH          ssh destination of the Proxmox host (root@…)
#   VMID             the build VM's id
#   VM_SSH           ssh destination of the build VM (user@…)
#   MAKE_ROOM        VM ids that may be shut down for it, in order ("104 103")
#   RESERVE_MB       memory to leave the host besides the VM (default 2048)
#   VM_MEMORY_MB     optional: start the VM with this much memory for the
#                    build instead of its configured amount, which is put
#                    back once it runs (it applies at the next start only)
set -euo pipefail

repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
config=${CALZERO_VM_CONFIG:-$repo/private/build-vm.sh}
if [[ ! -f $config ]]; then
    echo "vm-lease: no build VM configuration ($config)" >&2
    exit 2
fi
# shellcheck source=/dev/null
source "$config"
: "${PVE_SSH:?vm-lease: PVE_SSH not set in $config}" "${VMID:?}" "${VM_SSH:?}"
MAKE_ROOM=${MAKE_ROOM:-}
RESERVE_MB=${RESERVE_MB:-2048}
VM_MEMORY_MB=${VM_MEMORY_MB:-}

state_dir=${XDG_STATE_HOME:-$HOME/.local/state}/calzero
state="$state_dir/vm-lease-$VMID"

pve() { ssh -o BatchMode=yes -o ConnectTimeout=10 "$PVE_SSH" "$@"; }
status_of() { pve "qm status $1" | awk '{ print $2 }'; }
available_mb() { pve "awk '/^MemAvailable:/ { print int(\$2 / 1024) }' /proc/meminfo"; }
configured_mb() { pve "qm config $1" | awk -F': ' '$1 == "memory" { print $2 }'; }

wait_for() { # <vmid> <status> <seconds>
    local i
    for ((i = 0; i < $3; i += 5)); do
        [[ $(status_of "$1") == "$2" ]] && return 0
        sleep 5
    done
    return 1
}

up() {
    if [[ -f $state ]]; then
        echo "vm-lease: a lease of VM $VMID is open ($state); run \`down\` first" >&2
        exit 1
    fi
    mkdir -p "$state_dir"
    if [[ $(status_of "$VMID") == running ]]; then
        echo "vm-lease: VM $VMID already runs; it is left running afterwards"
        printf 'started=no\nstopped=\n' >"$state"
        wait_ssh
        return
    fi

    local memory need have stopped="" vm
    memory=${VM_MEMORY_MB:-$(configured_mb "$VMID")}
    need=$((memory + RESERVE_MB))
    printf 'started=no\nstopped=\n' >"$state"
    have=$(available_mb)
    for vm in $MAKE_ROOM; do
        ((have < need)) || break
        [[ $(status_of "$vm") == running ]] || continue
        if pve "qm config $vm" | grep -q '^hostpci'; then
            echo "vm-lease: VM $vm has a passed-through device; not stopping it" >&2
            continue
        fi
        echo "vm-lease: ${have} MB free, the VM needs ${need}: shutting VM $vm down"
        pve "qm shutdown $vm --timeout 120" || pve "qm stop $vm"
        wait_for "$vm" stopped 30 || pve "qm stop $vm"
        stopped+="$vm "
        printf 'started=no\nstopped=%s\n' "$stopped" >"$state"
        sleep 5
        have=$(available_mb)
    done
    if ((have < need)); then
        echo "vm-lease: only ${have} MB free with everything allowed stopped; VM $VMID needs ${need}" >&2
        down
        exit 1
    fi

    echo "vm-lease: starting VM $VMID (${memory} MB; ${have} MB free)"
    if [[ -n $VM_MEMORY_MB ]]; then
        local configured
        configured=$(configured_mb "$VMID")
        pve "qm set $VMID --memory $VM_MEMORY_MB >/dev/null && qm start $VMID; rc=\$?; qm set $VMID --memory $configured >/dev/null; exit \$rc"
    else
        pve "qm start $VMID"
    fi
    printf 'started=yes\nstopped=%s\n' "$stopped" >"$state"
    wait_ssh
}

wait_ssh() {
    local i
    for ((i = 0; i < 300; i += 5)); do
        if ssh -o BatchMode=yes -o ConnectTimeout=5 "$VM_SSH" true 2>/dev/null; then
            echo "vm-lease: VM $VMID answers on ssh"
            return 0
        fi
        sleep 5
    done
    echo "vm-lease: VM $VMID does not answer on ssh after 5 minutes" >&2
    return 1
}

down() {
    if [[ ! -f $state ]]; then
        echo "vm-lease: no open lease of VM $VMID"
        return 0
    fi
    local started stopped vm failed=0
    started=$(sed -n 's/^started=//p' "$state")
    stopped=$(sed -n 's/^stopped=//p' "$state")
    if [[ $started == yes && $(status_of "$VMID") != stopped ]]; then
        # No guest agent answers an ACPI shutdown on every build VM (macOS
        # has none): the guest shuts itself down, a hard stop is the fallback.
        echo "vm-lease: shutting VM $VMID down"
        ssh -o BatchMode=yes -o ConnectTimeout=10 "$VM_SSH" 'sudo -n shutdown -h now' >/dev/null 2>&1 || true
        if ! wait_for "$VMID" stopped 120; then
            echo "vm-lease: VM $VMID did not shut down; stopping it"
            pve "qm stop $VMID"
        fi
    fi
    if [[ $started == yes && $(status_of "$VMID") != stopped ]]; then
        echo "vm-lease: VM $VMID still runs; the VMs it made room with stay stopped: $stopped" >&2
        return 1
    fi
    for vm in $stopped; do
        echo "vm-lease: starting VM $vm again"
        pve "qm start $vm" || true
        if ! wait_for "$vm" running 60; then
            echo "vm-lease: VM $vm did not start; start it by hand (qm start $vm)" >&2
            failed=1
        fi
    done
    if ((failed)); then
        return 1
    fi
    rm -f "$state"
    echo "vm-lease: VM $VMID returned"
}

status() {
    echo "VM $VMID: $(status_of "$VMID"); host: $(available_mb) MB available"
    if [[ -f $state ]]; then
        echo "open lease: $(tr '\n' ' ' <"$state")"
    fi
}

case ${1:-} in
    up) up ;;
    down) down ;;
    status) status ;;
    *)
        echo "usage: tools/dev/vm-lease.sh up|down|status" >&2
        exit 2
        ;;
esac
