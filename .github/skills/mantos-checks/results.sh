# The lock of heavy runs, and running and counting the checks. check.sh sources this
# file after it has set C (where the logs go).

here=$(dirname "$(realpath "${BASH_SOURCE[0]}")")
fail=0
warnings=()

# One heavy run at a time on this PC: more overload it, and the emulators miss their
# time limits. Older copies of check.sh take any one of the three slot locks, so a run
# takes all of them. Only the run which has the queue lock waits for slots, and nobody
# else waits while it has one, so there is no deadlock. The locks end with the script.
take_place() {
  local name fd said=
  for name in heavy-queue heavy-3 heavy-2 heavy; do
    exec {fd}> "${MANTOS_LOCK_DIR:-/tmp}/mantos-$name.lock" || { echo "FAIL  cannot open the lock $name"; exit 1; }
    flock -n $fd && continue
    [ -n "$said" ] || echo "waiting for another check (one heavy run at a time on this PC)"
    said=1
    flock $fd || { echo "FAIL  cannot take the lock $name"; exit 1; }
  done
}

log_of() { echo "$C.$(printf '%s' "$1" | tr ' /' '__').log"; }

passed() {
  echo "ok    $1 $(awk '/test result/ {p += $4} END {if (p) print p " passed"}' "$2")" \
    "$(grep 'scenarios passed' "$2")"
}

failed() {
  echo "FAIL  $1"
  grep -E -A9 '^error|panicked|FAILED|Error:' "$2" | head -40
  tail -5 "$2"
  cp "$2" "$C.failed.log"
  fail=1
}

# run NAME COMMAND...
run() {
  local name=$1 log
  shift
  log=$(log_of "$name")
  rm -f "${log%.log}.first.log"
  if "$@" > "$log" 2>&1; then passed "$name" "$log"; else failed "$name" "$log"; fi
}

# emulated KIND FOLDER NAME COMMAND...   A check of an emulator, with time limits by the
# clock of this PC. On this PC, one which only timed out (classify.py) is repeated once;
# if it only times out again, it warns. FOLDER is where the command saves what it saw.
# In the CI this is `run`.
emulated() {
  local kind=$1 folder=$2 name=$3 log first reason status
  shift 3
  if [ -n "${GITHUB_ACTIONS:-}" ]; then run "$name" "$@"; return; fi
  log=$(log_of "$name")
  first=${log%.log}.first.log
  # What is found in the folder afterwards belongs to this run.
  rm -rf "$first" "${folder:?}" "$folder.first"
  "$@" > "$log" 2>&1
  status=$?
  if [ $status = 0 ]; then passed "$name" "$log"; return; fi
  if ! reason=$(python3 "$here/classify.py" "$kind" $status "$log" "$folder"); then
    failed "$name" "$log"
    return
  fi
  mv "$log" "$first"
  [ ! -d "$folder" ] || mv "$folder" "$folder.first"
  echo "      $name only timed out: $reason"
  echo "      repeating it once"
  "$@" > "$log" 2>&1
  status=$?
  if [ $status = 0 ]; then
    passed "$name" "$log"
    echo "      at the second attempt; the first one timed out: $first"
  elif reason=$(python3 "$here/classify.py" "$kind" $status "$log" "$folder"); then
    echo "WARN  $name: $reason"
    warnings+=("$name: $reason (logs: $first and $log)")
  else
    failed "$name" "$log"
    echo "      the first attempt only timed out: $first"
  fi
}

# The last lines, and the end of the script.
finish() {
  if [ ${#warnings[@]} != 0 ]; then
    echo "Only timeouts, also when repeated:"
    printf 'WARN  %s\n' "${warnings[@]}"
  fi
  if [ $fail != 0 ]; then
    echo "SOME CHECKS FAILED (log: $C.failed.log)"
  elif [ ${#warnings[@]} != 0 ]; then
    echo "PASSED WITH ${#warnings[@]} WARNING(S): not settled here, the CI decides"
  else
    echo "ALL OK"
  fi
  exit $fail
}
