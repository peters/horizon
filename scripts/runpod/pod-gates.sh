#!/usr/bin/env bash
# Runs on the pod. Runs the full local matrix, the cheap checks first, and continues after a failure.
# Usage: pod-gates.sh [step ...]   (default: all steps)
# HORIZON_POD_WRITE_CACHE=1 writes the build cache to the network volume after a full run without a
# failure. Set it only for trusted source: each later pod restores that cache and runs its content.
# Each step writes <step>.log in /root/jobs/gates; the last line of the output is GATES_FAIL=<count>.
set -uo pipefail

SOURCE=/root/horizon
OUT=/root/jobs/gates
ALL_STEPS=(fmt maintainability mcp-skills clippy-blocking clippy-strict tests doctests)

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
        # nextest runs no doctests. CI runs the same pass.
        doctests) RUSTFLAGS="-D warnings" cargo test --locked --workspace --exclude horizon-ui --doc ;;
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
if [ "${HORIZON_POD_WRITE_CACHE:-0}" = 1 ] && [ "$failed" -eq 0 ] && [ "${steps[*]}" = "${ALL_STEPS[*]}" ]; then
    "$SOURCE/scripts/runpod/pod-snapshot.sh" --if-stale || echo "snapshot: failed, the gates result stands"
fi
echo "GATES_FAIL=$failed"
[ "$failed" -eq 0 ]
