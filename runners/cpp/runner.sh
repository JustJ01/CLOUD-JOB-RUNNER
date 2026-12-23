#!/bin/sh
set -eu

# Phase 3: Runner Result Contract
# Runner distinguishes its own success/failure from user program results
# Outputs structured JSON to /result.json

# Linux uptime is monotonic across Docker VM wall-clock corrections.
# /proc/uptime reports centiseconds. Strip the decimal point without floating point.
uptime_ms() {
    read -r uptime_value _ < /proc/uptime
    printf '%s%s0' "${uptime_value%.*}" "${uptime_value#*.}"
}
START_TIME=$(uptime_ms)
RESULT_FILE="/result.json"

workdir="$(mktemp -d /work/job.XXXXXX)"
trap 'rm -rf "$workdir"' EXIT

# Write user code
printf '%s' "$JOB_CODE" > "$workdir/main.cpp"

# Attempt compilation
COMPILE_OUT=$(mktemp)
COMPILE_ERR=$(mktemp)
trap 'rm -rf "$workdir" "$COMPILE_OUT" "$COMPILE_ERR"' EXIT

if g++ -std=c++20 -O2 "$workdir/main.cpp" -o "$workdir/program" >"$COMPILE_OUT" 2>"$COMPILE_ERR"; then
    COMPILATION_SUCCESS=true
else
    COMPILATION_SUCCESS=false
fi

# If compilation failed, output result and exit with runner success (exit 0)
# The user's code failed to compile, but the RUNNER executed successfully
if [ "$COMPILATION_SUCCESS" = false ]; then
    END_TIME=$(uptime_ms)
    EXEC_TIME=$((END_TIME - START_TIME))
    
    RESULT_JSON=$(cat <<EOF
{
  "runner_status": "success",
  "compilation_failed": true,
  "user_exit_code": null,
  "stdout": "",
  "stderr": $(cat "$COMPILE_OUT" "$COMPILE_ERR" | tail -c 65536 | jq -Rs .),
  "execution_time_ms": $EXEC_TIME,
  "metadata": {
    "language": "cpp",
    "job_id": "${JOB_ID:-unknown}"
  }
}
EOF
)
    # Best effort: also persist to /result.json for future S3-based runners.
    # The worker parses this JSON from our stdout (primary channel).
    printf '%s' "$RESULT_JSON" 2>/dev/null > "$RESULT_FILE" || true
    printf '%s\n' "$RESULT_JSON"
    exit 0
fi

# Run user program and capture output
USER_OUT=$(mktemp)
USER_ERR=$(mktemp)
trap 'rm -rf "$workdir" "$COMPILE_OUT" "$COMPILE_ERR" "$USER_OUT" "$USER_ERR"' EXIT

set +e
if [ "${CJR_STREAM:-}" = 1 ]; then
    mkfifo "$workdir/stream"
    tee "$USER_OUT" <"$workdir/stream" >&2 &
    reader=$!
    cjr-meter "$workdir/program" 3>"$workdir/usage" >"$workdir/stream" 2>"$USER_ERR"
    USER_EXIT=$?
    wait "$reader"
else
    "$workdir/program" >"$USER_OUT" 2>"$USER_ERR"
    USER_EXIT=$?
fi
set -e

END_TIME=$(uptime_ms)
EXEC_TIME=$((END_TIME - START_TIME))

# Output structured result to stdout (parsed by the worker) and,
# best effort, to /result.json for future S3-based runners.
RESULT_JSON=$(cat <<EOF
{
  "runner_status": "success",
  "compilation_failed": false,
  "user_exit_code": $USER_EXIT,
  "usage": $(if [ -s "$workdir/usage" ]; then cat "$workdir/usage"; else printf null; fi),
  "output_truncated": $(if [ "$(wc -c < "$USER_OUT")" -gt 65536 ]; then printf true; else printf false; fi),
  "stdout": $(tail -c 65536 "$USER_OUT" | jq -Rs .),
  "stderr": $(tail -c 65536 "$USER_ERR" | jq -Rs .),
  "execution_time_ms": $EXEC_TIME,
  "metadata": {
    "language": "cpp",
    "job_id": "${JOB_ID:-unknown}"
  }
}
EOF
)
printf '%s' "$RESULT_JSON" 2>/dev/null > "$RESULT_FILE" || true
printf '%s\n' "$RESULT_JSON"

exit 0
