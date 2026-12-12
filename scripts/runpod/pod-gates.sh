#!/usr/bin/env bash
# Runs on the pod. Runs the full local matrix, the cheap checks first, and continues after a failure.
# Usage: pod-gates.sh [step ...]   (default: all steps)
# Each step writes <step>.log in /root/jobs/gates; the last line of the output is GATES_FAIL=<count>.
set -uo pipefail

SOURCE=/root/horizon
OUT=/root/jobs/gates
ALL_STEPS=(fmt maintainability mcp-skills clippy-blocking clippy-strict tests)

# shellcheck disable=SC1091
. "$HOME/.cargo/env"
cd "$SOURCE" || exit 2
mkdir -p "$OUT"
# Some checks read the file list from Git. The source arrives without its .git folder.
git config --global --get-all safe.directory | grep -qx "$SOURCE" \
    || git config --global --add safe.directory "$SOURCE"
if ! git rev-parse HEAD >/dev/null 2>&1; then
    git init -q
    git add -A
    git -c user.email=pod@example.invalid -c user.name=pod commit -qm sync
else
    git add -A
fi

step_command() {
    case "$1" in
        fmt) cargo fmt --all -- --check ;;
        maintainability) ./scripts/check-maintainability.sh ;;
        mcp-skills) python3 scripts/check-horizon-mcp-skills.py ;;
        clippy-blocking) cargo clippy --locked --all-targets --features trace-profiling -- -D warnings ;;
        clippy-strict)
            cargo clippy --locked --workspace --lib --bins --examples -- \
                -D warnings -D clippy::unwrap_used -D clippy::expect_used
            ;;
        tests) RUSTFLAGS="-D warnings" cargo nextest run --locked --workspace --no-fail-fast ;;
        *) echo "unknown step: $1" >&2; return 2 ;;
    esac
}

steps=("$@")
[ ${#steps[@]} -eq 0 ] && steps=("${ALL_STEPS[@]}")
failed=0
for step in "${steps[@]}"; do
    start=$(date +%s)
    step_command "$step" >"$OUT/$step.log" 2>&1
    rc=$?
    printf '== %-16s rc=%s %4s s\n' "$step" "$rc" "$(($(date +%s) - start))"
    if [ "$rc" -ne 0 ]; then
        failed=$((failed + 1))
        tail -40 "$OUT/$step.log" | cut -c1-240
    fi
done
if [ "$failed" -eq 0 ] && [ ${#steps[@]} -eq ${#ALL_STEPS[@]} ]; then
    "$SOURCE/scripts/runpod/pod-snapshot.sh" --if-stale || echo "snapshot: failed, the gates result stands"
fi
echo "GATES_FAIL=$failed"
[ "$failed" -eq 0 ]
