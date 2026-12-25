#!/usr/bin/env bash
# Compare ferrodisc bench avg_mb_s against fio (io_uring + direct I/O) within ±5%.
# Parity target: fio --ioengine=io_uring --direct=1
# Usage: scripts/parity_linux.sh [target-dir] [size] [runtime-seconds]
set -euo pipefail

TARGET_DIR="${1:-target/parity-linux}"
SIZE="${2:-1G}"
RUNTIME_SECS="${3:-5}"
COOLDOWN_SECS=12
TOLERANCE_PCT=5
WRITE_ROUNDS="${PARITY_ROUNDS:-2}"
if [[ ! "$WRITE_ROUNDS" =~ ^[1-9][0-9]*$ ]]; then
  echo "parity_linux: PARITY_ROUNDS must be a positive integer (got '${WRITE_ROUNDS}')." >&2
  exit 2
fi

if ! command -v fio >/dev/null 2>&1; then
  echo "parity_linux: fio not found in PATH; skipping parity comparison (NOT RUN)." >&2
  exit 0
fi

if ! command -v python3 >/dev/null 2>&1; then
  echo "parity_linux: python3 is required to parse JSON output." >&2
  exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

BIN=""
for candidate in \
  "${FERRODISC_BIN:-}" \
  "$REPO_ROOT/target/release/ferrodisc" \
  "$REPO_ROOT/target/debug/ferrodisc"
do
  if [[ -n "$candidate" && -x "$candidate" ]]; then
    BIN="$candidate"
    break
  fi
done
if [[ -z "$BIN" ]] && command -v ferrodisc >/dev/null 2>&1; then
  BIN="$(command -v ferrodisc)"
fi
if [[ -z "$BIN" ]]; then
  echo "parity_linux: ferrodisc binary not found (build target/release/ferrodisc or set FERRODISC_BIN)." >&2
  exit 1
fi

mkdir -p "$TARGET_DIR"
WORK_DIR="$(mktemp -d)"
FIO_FILE="$TARGET_DIR/fio_parity_$$_${RANDOM}.tmp"
cleanup() {
  rm -rf "$WORK_DIR"
  rm -f "$FIO_FILE"
}
trap cleanup EXIT

cooldown() {
  echo "[cooldown] sleeping ${COOLDOWN_SECS}s..." >&2
  sleep "$COOLDOWN_SECS"
}

run_ferrodisc() {
  local json_out="$1"
  echo "[ferrodisc] bench $TARGET_DIR (preset=default, size=$SIZE, passes=1, duration=${RUNTIME_SECS}s, warmup=0s)" >&2
  "$BIN" bench "$TARGET_DIR" \
    --preset default \
    --size "$SIZE" \
    --passes 1 \
    --duration-s "$RUNTIME_SECS" \
    --warmup-s 0 \
    --json "$json_out" >/dev/null
}

run_fio() {
  local mode="$1"
  local json_out="$2"
  local rw="read"
  if [[ "$mode" == "write" ]]; then
    rw="write"
  fi
  echo "[fio] $rw bs=1M iodepth=8 numjobs=1 ioengine=io_uring direct=1 size=$SIZE runtime=${RUNTIME_SECS}s" >&2
  fio \
    --name="parity-${mode}" \
    --filename="$FIO_FILE" \
    --rw="$rw" \
    --bs=1M \
    --iodepth=8 \
    --numjobs=1 \
    --ioengine=io_uring \
    --direct=1 \
    --size="$SIZE" \
    --runtime="$RUNTIME_SECS" \
    --time_based \
    --group_reporting \
    --output-format=json \
    --output="$json_out" >/dev/null 2>&1
}

extract_ferrodisc_avg_mb_s() {
  python3 - "$1" "$2" <<'PY'
import json
import sys

path, phase_idx = sys.argv[1], int(sys.argv[2])
with open(path, encoding="utf-8") as handle:
    report = json.load(handle)
print(f"{float(report['phases'][phase_idx]['avg_mb_s']):.6f}")
PY
}

extract_fio_mb_s() {
  python3 - "$1" "$2" <<'PY'
import json
import sys

path, mode = sys.argv[1], sys.argv[2]
with open(path, encoding="utf-8") as handle:
    data = json.load(handle)
section = data["jobs"][0].get(mode, {})
if "bw_bytes" in section:
    bytes_per_sec = float(section["bw_bytes"])
else:
    # Older fio versions report `bw` in KiB/s.
    bytes_per_sec = float(section.get("bw", 0.0)) * 1024.0
print(f"{bytes_per_sec / 1_000_000.0:.6f}")
PY
}

compare_values() {
  local label="$1"
  local ferro="$2"
  local fio_val="$3"
  python3 - "$label" "$ferro" "$fio_val" "$TOLERANCE_PCT" <<'PY'
import sys

label = sys.argv[1]
ferro = float(sys.argv[2])
fio_val = float(sys.argv[3])
tolerance = float(sys.argv[4])
denom = max(abs(fio_val), 1e-9)
diff_pct = abs(ferro - fio_val) / denom * 100.0
passed = diff_pct <= tolerance
status = "PASS" if passed else "FAIL"
print(
    f"{label}: ferrodisc={ferro:.2f} MB/s fio={fio_val:.2f} MB/s "
    f"diff={diff_pct:.2f}% (tolerance ±{tolerance:.1f}%) -> {status}"
)
sys.exit(0 if passed else 1)
PY
}

# Pre-fill the fio test file once so read parity is not measuring sparse holes.
echo "[fio] preparing test file $FIO_FILE" >&2
fio \
  --name=parity-prep \
  --filename="$FIO_FILE" \
  --rw=write \
  --bs=1M \
  --iodepth=8 \
  --numjobs=1 \
  --ioengine=io_uring \
  --direct=1 \
  --size="$SIZE" \
  --output=/dev/null >/dev/null 2>&1

OVERALL=0

# Read parity: default preset phase 0 is SEQ1M Q8T1 Read.
cooldown
run_ferrodisc "$WORK_DIR/read-ferrodisc.json"
FERRO_READ="$(extract_ferrodisc_avg_mb_s "$WORK_DIR/read-ferrodisc.json" 0)"
cooldown
run_fio read "$WORK_DIR/read-fio.json"
FIO_READ="$(extract_fio_mb_s "$WORK_DIR/read-fio.json" read)"
if ! compare_values "seq-read 1M Q8T1" "$FERRO_READ" "$FIO_READ"; then
  OVERALL=1
fi

# Write parity: default preset phase 1 is SEQ1M Q8T1 Write.
# Alternate run order between rounds and keep a 12 s cooldown between every run.
for ((round = 0; round < WRITE_ROUNDS; round++)); do
  FERRO_JSON="$WORK_DIR/write-ferrodisc-${round}.json"
  FIO_JSON="$WORK_DIR/write-fio-${round}.json"
  if ((round % 2 == 0)); then
    echo "[write round $((round + 1))] order: ferrodisc -> fio" >&2
    cooldown
    run_ferrodisc "$FERRO_JSON"
    FERRO_WRITE="$(extract_ferrodisc_avg_mb_s "$FERRO_JSON" 1)"
    cooldown
    run_fio write "$FIO_JSON"
    FIO_WRITE="$(extract_fio_mb_s "$FIO_JSON" write)"
  else
    echo "[write round $((round + 1))] order: fio -> ferrodisc" >&2
    cooldown
    run_fio write "$FIO_JSON"
    FIO_WRITE="$(extract_fio_mb_s "$FIO_JSON" write)"
    cooldown
    run_ferrodisc "$FERRO_JSON"
    FERRO_WRITE="$(extract_ferrodisc_avg_mb_s "$FERRO_JSON" 1)"
  fi
  if ! compare_values "seq-write 1M Q8T1 round $((round + 1))" "$FERRO_WRITE" "$FIO_WRITE"; then
    OVERALL=1
  fi
done

if [[ "$OVERALL" -ne 0 ]]; then
  echo "parity_linux: one or more comparisons exceeded ±${TOLERANCE_PCT}%." >&2
  exit 1
fi
echo "parity_linux: all comparisons within ±${TOLERANCE_PCT}%." >&2
