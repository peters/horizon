#!/usr/bin/env bash
# Runs on the workstation. Job steps for a Horizon pod that the shared RunPod tool rented.
# Usage:
#   lane.sh prepare <lease> [worktree]      copy the source, install the tools, restore the build cache
#   lane.sh gates   <lease> [worktree] [--write-cache]
#                                           copy the source, run the full local matrix, wait for it;
#                                           --write-cache (trusted source only) updates the build cache
#   lane.sh run     <lease> <job> <command> run one command in /root/horizon, wait for it
#   lane.sh wait    <lease> <job>           wait for a job that already runs
#   lane.sh sync    <lease> [worktree]      copy the source only
# The exit code of gates, run and wait is the exit code of the job; 3 means that the pod did not answer.
set -euo pipefail

POD_TOOL="${RUNPOD_TOOL:-$HOME/.agents/company/skills/runpod-renting/pod.py}"
SOURCE=/root/horizon
POLL_SECONDS=15

usage() { sed -n '3,11p' "$0" | cut -c3-; exit 2; }
[ $# -ge 2 ] || usage
command="$1"
lease="$(realpath "$2")"
shift 2
[ -f "$lease/lease.json" ] || { echo "no lease.json in $lease" >&2; exit 2; }

pod() { "$POD_TOOL" ssh "$lease" "$@"; }

sync_source() {
    local worktree route
    worktree="$(realpath "${1:-.}")"
    [ -f "$worktree/Cargo.lock" ] || { echo "$worktree is not a Horizon checkout" >&2; exit 2; }
    route="$(python3 -c 'import json,sys; r=json.load(open(sys.argv[1]))["route"]; print(r["ip"], r["port"])' "$lease/lease.json")"
    rsync -a --no-owner --no-group --delete --exclude /target --exclude /.git \
        -e "ssh -p ${route#* } -i $HOME/.runpod/ssh/RunPod-Key-Go -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes -o UserKnownHostsFile=$lease/known_hosts" \
        "$worktree/" "root@${route% *}:$SOURCE/"
}

check_job_name() {
    [[ "$1" =~ ^[a-z0-9_-]{1,64}$ ]] || { echo "job name must match [a-z0-9_-]{1,64}" >&2; exit 2; }
}

start_job() {
    local job="$1" script="$2"
    if pod tmux has-session -t "=$job" 2>/dev/null; then
        pod test -f "/root/jobs/$job.rc" || { echo "job $job runs now: use 'lane.sh wait'" >&2; exit 2; }
        pod tmux kill-session -t "=$job"
    fi
    pod bash -c "mkdir -p /root/jobs && rm -f /root/jobs/$job.rc && cat > /root/jobs/$job.sh" <<<"$script"
    pod tmux -u new-session -d -s "$job" \
        "tmux -u set-option -p @horizon_state working; cd $SOURCE && bash /root/jobs/$job.sh 2>&1 | tee /root/jobs/$job.out; echo \${PIPESTATUS[0]} > /root/jobs/$job.rc; tmux -u set-option -p @horizon_state done; exec bash"
}

wait_job() {
    local job="$1" misses=0 rc
    while true; do
        if rc="$(pod cat "/root/jobs/$job.rc" 2>/dev/null)"; then
            pod tail -60 "/root/jobs/$job.out" | cut -c1-240
            echo "job $job: exit code $rc"
            exit "$rc"
        fi
        if pod true 2>/dev/null; then
            misses=0
        else
            misses=$((misses + 1))
            [ "$misses" -lt 8 ] || { echo "job $job: the pod does not answer" >&2; exit 3; }
        fi
        sleep "$POLL_SECONDS"
    done
}

case "$command" in
    sync) sync_source "${1:-.}" ;;
    prepare)
        sync_source "${1:-.}"
        pod bash "$SOURCE/scripts/runpod/pod-setup.sh"
        ;;
    gates)
        write_cache=0
        worktree=.
        for argument in "$@"; do
            case "$argument" in
                --write-cache) write_cache=1 ;;
                *) worktree="$argument" ;;
            esac
        done
        sync_source "$worktree"
        start_job gates "HORIZON_POD_WRITE_CACHE=$write_cache bash $SOURCE/scripts/runpod/pod-gates.sh"
        wait_job gates
        ;;
    run)
        [ $# -eq 2 ] || usage
        check_job_name "$1"
        start_job "$1" "$2"
        wait_job "$1"
        ;;
    wait)
        [ $# -eq 1 ] || usage
        check_job_name "$1"
        wait_job "$1"
        ;;
    *) usage ;;
esac
