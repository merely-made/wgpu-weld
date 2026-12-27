#!/usr/bin/env bash
set -u

REPO="$(cd "$(dirname "$0")/.." && pwd)"

case "$(uname -s)" in
MINGW* | MSYS* | CYGWIN*) PROBES="file:///$(cygpath -m "$REPO")/testing" ;;
*) PROBES="file://$REPO/testing" ;;
esac

OUT="${WELD_BATTERY_OUT:-$REPO/target/battery}"

CASE_SECS="${WELD_CASE_SECS:-34}"
SKIP_LIST="$REPO/scripts/parity-skips.tsv"
HOST_KIND="$(uname -s)-$(uname -m)"
SKIP_CASES="${WELD_SKIP_CASES:-}"
if [ -z "${WELD_IGNORE_SKIP_LIST:-}" ]; then
  SKIP_CASES="$SKIP_CASES $(awk -F'\t' -v host="$HOST_KIND" '$1 == host { print $2 }' "$SKIP_LIST" | tr -d '\r' | tr '\n' ' ')"
fi
skip_reason() {
  reason="$(awk -F'\t' -v host="$HOST_KIND" -v name="$1" '$1 == host && $2 == name { print $3 }' "$SKIP_LIST" | tr -d '\r')"
  printf '%s' "${reason:-requested through WELD_SKIP_CASES}"
}

: "${RUN_CMD:?set RUN_CMD to the demo invocation}"
: "${CEF_PATH:?set CEF_PATH to the CEF binary distribution}"
export CEF_PATH

export RUST_LOG="${RUST_LOG:-info}"

mkdir -p "$OUT"
DOWNLOADS="$OUT/downloads-$$"
if [ -n "${WELD_CACHE_ROOT:-}" ]; then
  mkdir -p "$WELD_CACHE_ROOT"
elif [ -n "${WELD_PROFILE:-}" ]; then
  mkdir -p "$(dirname "$WELD_PROFILE")"
fi
echo "battery: $RUN_CMD"
echo "cef:     $CEF_PATH"
echo "out:     $OUT"
echo

pass=0
live=0
skip=0
fail=0

run_case() {
  name="$1"
  expect="$2"
  shift 2
  log="$OUT/$name.log"

  case " $SKIP_CASES " in
  *" $name "*)
    skip=$((skip + 1))
    printf '  %-11s SKIP  %s\n' "$name" "$(skip_reason "$name")"
    return
    ;;
  esac

  profile_env=()
  if [ -n "${WELD_CACHE_ROOT:-}" ]; then
    process_root="$WELD_CACHE_ROOT"
    case "$(uname -s)" in
    MINGW* | MSYS* | CYGWIN*) process_root="$(cygpath -w "$WELD_CACHE_ROOT")" ;;
    esac
    case_profile="$process_root/$name"
    profile_env=("WELD_CACHE_ROOT=$process_root" "WELD_PROFILE=$case_profile")
  elif [ -n "${WELD_PROFILE:-}" ]; then
    process_profile="$WELD_PROFILE"
    case "$(uname -s)" in
    MINGW* | MSYS* | CYGWIN*) process_profile="$(cygpath -w "$WELD_PROFILE")" ;;
    esac
    profile_env=("WELD_PROFILE=$process_profile")
  fi

  if [ -n "${WELD_MAC_APP:-}" ]; then
    : >"$log"
    launch_env=()
    for key in $(compgen -e); do
      case "$key" in
      WELD_* | WGPU_* | CEF_PATH | RUST_LOG)
        launch_env+=("$key=${!key}")
        ;;
      esac
    done
    for assignment in "$@" "${profile_env[@]}" "WELD_TIMEOUT_SECS=$CASE_SECS"; do
      launch_env+=("$assignment")
    done
    bash "$REPO/scripts/run-weld-mac.sh" \
      "$WELD_MAC_APP" "$log" "$log" "$((CASE_SECS + 10))" \
      "${launch_env[@]}"
    code=$?
    if [ "$code" -eq 0 ] && ! grep -q 'creating CEF browser' "$log" 2>/dev/null; then
      printf '  %-11s RETRY LaunchServices did not reach CEF browser creation\n' "$name"
      sleep "${WELD_MAC_RETRY_SETTLE_SECS:-2}"
      bash "$REPO/scripts/run-weld-mac.sh" \
        "$WELD_MAC_APP" "$log" "$log" "$((CASE_SECS + 10))" \
        "${launch_env[@]}"
      code=$?
    fi
  else
    env "$@" "${profile_env[@]}" WELD_TIMEOUT_SECS="$CASE_SECS" $RUN_CMD >"$log" 2>&1
    code=$?
  fi

  if grep 'LoadError' "$log" 2>/dev/null | grep -qv 'ERR_ABORTED'; then
    fail=$((fail + 1))
    printf '  %-11s FAIL  page did not load %s\n' \
      "$name" "$(grep -ohE 'error_text: "[^"]*"' "$log" | grep -v ERR_ABORTED | head -1)"
    return
  fi

  if grep -q 'Cannot create profile' "$log" 2>/dev/null; then
    fail=$((fail + 1))
    printf '  %-11s FAIL  CEF rejected the named profile and fell back to Default\n' "$name"
    return
  fi

  if [ "$name" = "devtools" ]; then
    refusal_line=$(grep -n 'open_devtools_window() failed:.*DevTools windows are disabled for windowless CEF' "$log" 2>/dev/null | tail -1 | cut -d: -f1)
    post_refusal_frame=""
    if [ -n "$refusal_line" ]; then
      post_refusal_frame=$(tail -n "+$((refusal_line + 1))" "$log" | grep -m1 -E 'imported (reusable )?frame #' 2>/dev/null)
    fi
    if [ "$code" -eq 0 ] && \
       [ -n "$post_refusal_frame" ] && \
       ! grep -q 'open_devtools_window() ok' "$log" 2>/dev/null; then
      pass=$((pass + 1))
      printf '  %-11s PASS  refusal followed by imported frame\n' "$name"
    else
      fail=$((fail + 1))
      printf '  %-11s FAIL  expected safe DevTools refusal, exit=%s\n' "$name" "$code"
    fi
    return
  fi

  if [ "$name" = "message-new" ]; then
    if [ "$code" -eq 0 ] && sed '1,/recovering from/d' "$log" 2>/dev/null | grep -q 'verdict:PASS'; then
      pass=$((pass + 1))
      printf '  %-11s PASS  verdict:PASS from the replacement renderer\n' "$name"
    else
      fail=$((fail + 1))
      printf '  %-11s FAIL  no verdict after recovery, exit=%s\n' "$name" "$code"
    fi
    return
  fi

  if [ "$name" = "crash" ]; then
    if [ "$code" -eq 0 ] && \
       sed -n '/weld demo: recovering from/,$p' "$log" | grep -q 'imported .*frame #'; then
      pass=$((pass + 1))
      printf '  %-11s PASS  frames resumed after the renderer died\n' "$name"
    else
      fail=$((fail + 1))
      printf '  %-11s FAIL  no frame after a recovery, exit=%s\n' "$name" "$code"
    fi
    return
  fi

  failed=$({
    grep -ohE 'weld demo: [^:]*failed[^;]*' "$log" 2>/dev/null
    grep -ohE 'VALIDATION FAIL[^;]*|PIXEL FIXTURE FAIL[^;]*|pixel-fixture: FAIL[^;]*' "$log" 2>/dev/null
  } | sort -u | cut -c1-90 | tr '\n' ';')
  if [ -n "$failed" ] || [ "$code" -ne 0 ]; then
    fail=$((fail + 1))
    printf '  %-11s FAIL  exit=%s %s\n' "$name" "$code" "${failed:-(no failure line)}"
    return
  fi

  if [ "$expect" = "-" ]; then
    live=$((live + 1))
    printf '  %-11s LIVE  ran clean, no receipt of its own\n' "$name"
    return
  fi

  got=$(grep -ohE "$expect" "$log" 2>/dev/null | sort -u | tail -2 | tr '\n' ';' | cut -c1-110)
  if [ -n "$got" ]; then
    pass=$((pass + 1))
    printf '  %-11s PASS  %s\n' "$name" "$got"
  else
    fail=$((fail + 1))
    printf '  %-11s FAIL  expected /%s/, absent\n' "$name" "$expect"
  fi
}

run_case import 'PIXEL FIXTURE PASS|VALIDATION PASS|pixel-fixture: PASS' \
  WELD_PIXEL_FIXTURE=1 WELD_EXIT_AFTER_FRAMES=2

run_case input 'title: "(key|wheel):[^"]*"' \
  WELD_URL="$PROBES/weld_input_probe.html" \
  WELD_CLICK_AT=120,120 WELD_WHEEL=400 WELD_KEY=a

run_case popup 'imported popup' WELD_URL="$PROBES/weld_select_probe.html" WELD_CLICK_AT=60,40
run_case find 'weld demo: find ' WELD_URL="$PROBES/weld_find_probe.html" WELD_FIND=needle
run_case zoom 'zoom level now|title: "w:[0-9]+"' WELD_URL="$PROBES/weld_zoom_probe.html" WELD_ZOOM=1
run_case ime 'title: "(value|textinput|cend):weld"' WELD_URL="$PROBES/weld_ime_probe.html" WELD_IME=weld
run_case context 'scripted right-click at' WELD_URL="$PROBES/weld_context_probe.html" WELD_RIGHT_CLICK_AT=60,40
run_case touch 'scripted touch at' WELD_URL="$PROBES/weld_drag_touch_probe.html" WELD_TOUCH_AT=120,120

run_case drag 'page drag finished as copy|title: "PAGE_DRAG:started"' \
  WELD_URL="$PROBES/weld_drag_touch_probe.html" \
  WELD_SCALE=1 WELD_PAGE_DRAG=520,370,620,420 WELD_FINISH_PAGE_DRAG=1

run_case download 'DownloadProgress \{[^}]*bytes_received' \
  WELD_URL="$PROBES/weld_download_probe.html" \
  WELD_CLICK_AT=60,40 WELD_DOWNLOAD_DIR="$DOWNLOADS"

case " $SKIP_CASES " in
*" download "*)
  skip=$((skip + 1))
  printf '  %-11s SKIP  download case was skipped\n' "dl-file"
  ;;
*)
  if ls "$DOWNLOADS"/* >/dev/null 2>&1; then
    pass=$((pass + 1))
    printf '  %-11s PASS  %s\n' "dl-file" "$(ls "$DOWNLOADS" | head -1)"
  else
    fail=$((fail + 1))
    printf '  %-11s FAIL  bytes arrived but no file was written\n' "dl-file"
  fi
  ;;
esac

run_case api 'print_to_pdf|title: "script:2"' \
  WELD_URL="$PROBES/weld_anim_probe.html" \
  WELD_SCRIPT='document.title = "script:" + (1 + 1)' \
  WELD_PDF="$OUT/api.pdf" \
  WELD_UA_PRODUCT=weld-battery \
  WELD_HISTORY=1

run_case script-id 'SCRIPT #4294967296|script #4294967296' \
  WELD_URL="$PROBES/weld_anim_probe.html" \
  WELD_SCRIPT='({title: document.title, n: 2+2})'

run_case cookie-id 'COOKIES #4294967297|cookies #4294967297' \
  WELD_URL="$PROBES/weld_anim_probe.html" \
  WELD_COOKIE_URL="https://example.com/"

run_case cdp 'CDP <- .*"result"' \
  WELD_URL="$PROBES/weld_anim_probe.html" WELD_CDP=Browser.getVersion

run_case message 'web message from file:[^ ]*weld_message_probe.html: "verdict:PASS"' \
  WELD_URL="$PROBES/weld_message_probe.html" WELD_PAGE_MESSAGES=1
run_case message-off 'title: "ipc:undefined"' \
  WELD_URL="$PROBES/weld_message_probe.html"
run_case message-new 'recovering from' \
  WELD_URL="$PROBES/weld_message_probe.html" WELD_PAGE_MESSAGES=1 \
  WELD_CRASH_AFTER_SECS=4 WELD_RECOVER=1
run_case visibility 'set_visible' \
  WELD_URL="$PROBES/weld_anim_probe.html" WELD_HIDE_CYCLE=1
if [ "$(uname -s)" = "Linux" ]; then
  run_case print 'print #1 spooled "weld print probe"' \
    WELD_URL="$PROBES/weld_print_probe.html" WELD_PRINT=1 WELD_PRINT_SPOOL=true
fi
run_case devtools 'open_devtools_window' \
  WELD_URL="$PROBES/weld_anim_probe.html" WELD_DEVTOOLS=1
run_case scheme 'title: "scheme: PASS [0-9]+"' WELD_SCHEME=1 WELD_URL=weldapp://main/scheme

OPENER="WELD_SCHEME=1 WELD_URL=weldapp://main/opener WELD_CLICK_AT=60,60"
run_case pop-report 'NewWindowRequested \{[^}]*weldapp://main/popup' $OPENER
run_case pop-block 'title: "popup: refused"' $OPENER WELD_POPUPS=block
run_case pop-place 'title: "popup: page opener=false' $OPENER WELD_POPUPS=in-place
run_case pop-surface 'popup surface #1 closed after [1-9][0-9]* frames' \
  $OPENER WELD_POPUPS=surface
run_case message-pop 'popup surface #1 web message from weldapp://main/popup: "hello from the popup"' \
  $OPENER WELD_POPUPS=surface WELD_PAGE_MESSAGES=1
run_case pop-left 'popup surface #1 left with its opener' \
  $OPENER WELD_POPUPS=surface WELD_POPUPS_LEAVE=1

run_case crash 'recovering from' WELD_CRASH_AFTER_SECS=4 WELD_RECOVER=1

echo
printf 'battery: %s pass, %s live, %s skip, %s fail\n' "$pass" "$live" "$skip" "$fail"
echo "logs in $OUT"
[ "$fail" -eq 0 ]
