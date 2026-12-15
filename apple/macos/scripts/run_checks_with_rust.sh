#!/bin/bash
# Exercise the production Rust engine and direct Apple codec backend.
# Build the production native-tests driver first.
set -o pipefail
cd "$(dirname "$0")/../../.."
[[ -x .build/gui/native-tests ]] || { echo 'Run apple/macos/scripts/build_gui_tests.sh first' >&2; exit 2; }
jobs="${JOBS:-4}"
checks=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --jobs|-j)
      [[ $# -ge 2 ]] || { echo "Missing value for $1" >&2; exit 2; }
      jobs="$2"; shift 2 ;;
    --jobs=*)
      jobs="${1#*=}"; shift ;;
    --help|-h)
      echo "Usage: $0 [--jobs N] [check_script.py ...] (default: JOBS=${JOBS:-4}, --jobs 1 for serial)"
      exit 0 ;;
    --)
      shift
      while [[ $# -gt 0 ]]; do checks+=("$1"); shift; done ;;
    -*)
      echo "Unknown option: $1" >&2; exit 2 ;;
    *)
      checks+=("$1"); shift ;;
  esac
done
if ! [[ "$jobs" =~ ^[1-9][0-9]*$ ]]; then
  echo "Invalid --jobs value: $jobs" >&2
  exit 2
fi
if [[ ${#checks[@]} -eq 0 ]]; then
  checks=(check_gui_engine.py check_android_transfer.py check_apple_hdr.py check_auxiliary.py
    check_batch_performance.py check_cover_candidates.py check_existing_output.py check_extended.py
    check_honor_orientation.py check_honor_private_hdr.py check_huawei.py
    check_multi_import.py check_optional_data_and_vendor.py check_output_names.py check_reverse.py
    check_reverse_heic.py check_samsung_heic.py check_vendors.py check_video_metadata.py
    check_workspace.py check_xiaomi.py)
fi
passed=(); skipped=(); failed=()
if [[ "$jobs" -eq 1 || ${#checks[@]} -le 1 ]]; then
  for check in "${checks[@]}"; do
    echo "== $check"
    args=()
    [[ "$check" == check_huawei.py ]] && args=(--driver .build/gui/native-tests)
    # Bash 3.2 treats an empty array as unset under nounset; this runner does
    # not use nounset and passes zero arguments for ordinary checks.
    python3 "apple/macos/scripts/$check" "${args[@]}"
    status=$?
    if [[ $status -eq 0 ]]; then
      passed+=("$check")
    elif [[ $status -eq 77 ]]; then
      skipped+=("$check")
    else
      failed+=("$check")
    fi
  done
else
  tmp_dir="$(mktemp -d "${TMPDIR:-/tmp}/momentstays-checks.XXXXXX")"
  trap 'rm -rf "$tmp_dir"' EXIT
  running_pids=()
  for idx in "${!checks[@]}"; do
    while [[ ${#running_pids[@]} -ge "$jobs" ]]; do
      next_pids=()
      for pid in "${running_pids[@]}"; do
        if kill -0 "$pid" 2>/dev/null; then
          next_pids+=("$pid")
        fi
      done
      running_pids=("${next_pids[@]}")
      [[ ${#running_pids[@]} -ge "$jobs" ]] && sleep 0.05
    done
    check="${checks[$idx]}"
    (
      args=()
      [[ "$check" == check_huawei.py ]] && args=(--driver .build/gui/native-tests)
      python3 "apple/macos/scripts/$check" "${args[@]}" >"$tmp_dir/$idx.log" 2>&1
      echo $? >"$tmp_dir/$idx.rc"
    ) &
    running_pids+=($!)
  done
  wait
  for idx in "${!checks[@]}"; do
    check="${checks[$idx]}"
    echo "== $check"
    [[ -f "$tmp_dir/$idx.log" ]] && cat "$tmp_dir/$idx.log"
    status="$(cat "$tmp_dir/$idx.rc" 2>/dev/null || echo 1)"
    if [[ "$status" -eq 0 ]]; then
      passed+=("$check")
    elif [[ "$status" -eq 77 ]]; then
      skipped+=("$check")
    else
      failed+=("$check")
    fi
  done
fi
echo "passed (${#passed[@]}): ${passed[*]}"
echo "skipped (${#skipped[@]}): ${skipped[*]}"
echo "failed (${#failed[@]}): ${failed[*]}"
[[ ${#failed[@]} -eq 0 ]]
