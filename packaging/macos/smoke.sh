#!/bin/bash
# Runtime smoke test for Nib.app on a GitHub macOS runner (testhooks build).
# usage: smoke.sh <Nib.app> <out dir>. Every external step runs under a watchdog (TCC prompts must not hang the job).
# Writes PASS/FAIL/BLOCKED lines to <out>/smoke.txt. Never exits non-zero because of a check.
set +e
APP="$1"; OUT="$2"
BIN="$APP/Contents/MacOS/nib"
mkdir -p "$OUT"; OUT="$(cd "$OUT" && pwd)"
RES="$OUT/smoke.txt"; : > "$RES"
CFG="$HOME/Library/Application Support/Nib"
W="$OUT/work"; mkdir -p "$W"

say() { echo "$*" | tee -a "$RES"; }
# run_to <secs> <cmd...>: command under a watchdog; rc 124 on timeout
run_to() {
  local s=$1; shift
  "$@" & local p=$!
  ( sleep "$s"; kill -9 "$p" 2>/dev/null; touch "$W/.to.$p" ) & local w=$!
  wait "$p"; local rc=$?
  kill "$w" 2>/dev/null
  if [ -e "$W/.to.$p" ]; then rm -f "$W/.to.$p"; return 124; fi
  return $rc
}
nibpids() { pgrep -x nib; }
killnib() { pkill -x nib 2>/dev/null; sleep 1; pkill -9 -x nib 2>/dev/null; sleep 1; }
settheme() { mkdir -p "$CFG"; printf 'theme=%s\nwidth=1200\nheight=760\n' "$1" > "$CFG/settings.ini"; }
shot() { # shot <name>
  run_to 20 screencapture -x "$OUT/$1.png"; local rc=$?
  if [ -s "$OUT/$1.png" ]; then say "INFO shot $1.png $(wc -c < "$OUT/$1.png") bytes"; else say "INFO shot $1.png FAILED rc=$rc"; fi
}
waitfile() { # waitfile <file> <secs>
  local i=0; while [ $i -lt $(( $2 * 2 )) ]; do [ -s "$1" ] && return 0; sleep 0.5; i=$((i+1)); done; return 1
}
# many dumps in a row (the same file is rewritten every 2 s) so a shell action at any time is seen
dumps() { local f=$1 n=${2:-25} s=""; local i=0; while [ $i -lt $n ]; do s="$s;wait:2000;dump:$f"; i=$((i+1)); done; echo "${s#;}"; }

# ---- fixture repo ----
P="$W/proj"; rm -rf "$P"; mkdir -p "$P/src"; cd "$P" || exit 0
git init -q -b main; git config user.email a@b.c; git config user.name T
printf 'fn main() {\n    println!("hello");\n}\n' > src/main.rs
printf '# Title\n\nsome text\n' > README.md
printf 'victim\n' > victim.txt
git add -A; git commit -qm init
printf 'fn main() {\n    println!("hello world");\n    // changed\n}\n' > src/main.rs
echo 'x = 1' > src/new.py
cd "$W"
say "== env"; { sw_vers; uname -m; echo "SHELL=$SHELL"; } 2>&1 | tee -a "$RES"
run_to 20 system_profiler SPDisplaysDataType > "$OUT/displays.txt" 2>&1
killnib

# ---- a. launch, edit through the hook, save; screenshots ----
launch_direct() { # launch_direct <log> <args...>; sets LPID
  local log=$1; shift
  "$BIN" "$@" > "$log" 2>&1 & LPID=$!
}
for th in dark light; do
  settheme $th; killnib
  cp "$P/src/main.rs" "$W/main.rs.bak"
  rm -f "$W/ready-$th.txt"
  launch_direct "$OUT/a-editor-$th.log" "$P" "--script=open:src/main.rs;wait:800;goto:1;type:// edited\\n;save;wait:1000;dump:$W/ready-$th.txt;wait:40000"
  if waitfile "$W/ready-$th.txt" 40; then sleep 2; shot "a-editor-$th"; say "PASS a.window-hook-ran ($th): script reached dump"; else say "FAIL a.window-hook-ran ($th): no dump in 40 s (see a-editor-$th.log)"; fi
  if [ "$th" = dark ]; then
    if head -c 10 "$P/src/main.rs" | grep -q '^// edited$'; then say "PASS a.edit-save: file on disk starts with '// edited'"; else say "FAIL a.edit-save: $(head -c 30 "$P/src/main.rs" | od -c | head -2)"; fi
    grep '^tab ' "$W/ready-$th.txt" > "$OUT/a-tabs.txt"
  fi
  kill -9 $LPID 2>/dev/null; killnib
  cp "$W/main.rs.bak" "$P/src/main.rs"
  # Git diff tab
  rm -f "$W/gready-$th.txt"
  launch_direct "$OUT/a-git-$th.log" "$P" "--script=git;wait:1500;diff:0;wait:1000;dump:$W/gready-$th.txt;wait:40000"
  if waitfile "$W/gready-$th.txt" 40; then sleep 2; shot "a-gitdiff-$th"; say "PASS a.git-diff ($th): script reached dump"; else say "FAIL a.git-diff ($th): no dump"; fi
  kill -9 $LPID 2>/dev/null; killnib
  # terminal (login zsh): SHELL and PATH visible
  rm -f "$W/tready-$th.txt"
  # dark = the runner's own $SHELL (bash), light = SHELL=/bin/zsh (what a normal Mac user has)
  zs=$SHELL; [ "$th" = light ] && zs=/bin/zsh
  SHELL=$zs launch_direct "$OUT/a-term-$th.log" "$P" "--script=term;tsend:echo SHELL_IS=\$SHELL\n;wait:1500;tdump:$W/tdumpS-$th.txt;tsend:echo PATH_IS=\$PATH\n;wait:2500;tdump:$W/tdump-$th.txt;dump:$W/tready-$th.txt;wait:40000"
  if waitfile "$W/tready-$th.txt" 40; then sleep 1; shot "a-term-$th"; fi
  cp "$W/tdump-$th.txt" "$OUT/a-tdump-$th.txt" 2>/dev/null; cp "$W/tdumpS-$th.txt" "$OUT/a-tdumpS-$th.txt" 2>/dev/null
  if grep -q '^SHELL_IS=/' "$W/tdumpS-$th.txt" 2>/dev/null; then say "PASS a.terminal ($th): $(grep '^SHELL_IS=' "$W/tdumpS-$th.txt" | tail -1) ; PATH lines: $(grep -c 'PATH_IS=' "$W/tdump-$th.txt"), homebrew in PATH: $(grep -c 'homebrew' "$W/tdump-$th.txt")"; else say "FAIL a.terminal ($th): no SHELL_IS output line in tdump"; fi
  kill -9 $LPID 2>/dev/null; killnib
done

# ---- b. Open With: warm and cold ----
settheme dark; killnib
echo "warm file" > "$W/warm.txt"; echo "cold file" > "$W/cold.txt"
rm -f "$W/b-warm.txt"
run_to 30 open -n -a "$APP" --stdout "$OUT/b-warm.log" --stderr "$OUT/b-warm.log" --args "$P" "--script=$(dumps "$W/b-warm.txt" 30)"
sleep 6
run_to 30 open -a "$APP" "$W/warm.txt"; say "INFO open -a warm.txt rc=$?"
i=0; ok=0; while [ $i -lt 40 ]; do grep -q 'warm.txt' "$W/b-warm.txt" 2>/dev/null && { ok=1; break; }; sleep 1; i=$((i+1)); done
shot "b-openwith-warm"
cp "$W/b-warm.txt" "$OUT/b-warm-dump.txt" 2>/dev/null
if [ $ok = 1 ]; then say "PASS b.open-with-warm: warm.txt is a tab (on_open_urls) after ${i}s"; else say "FAIL b.open-with-warm: warm.txt not in tab list"; fi
killnib
rm -f "$W/b-cold.txt"
run_to 30 open -n -a "$APP" "$W/cold.txt" --stdout "$OUT/b-cold.log" --stderr "$OUT/b-cold.log" --args "--script=$(dumps "$W/b-cold.txt" 30)"
say "INFO cold open rc=$?"
i=0; ok=0; while [ $i -lt 40 ]; do grep -q 'cold.txt' "$W/b-cold.txt" 2>/dev/null && { ok=1; break; }; sleep 1; i=$((i+1)); done
shot "b-openwith-cold"
cp "$W/b-cold.txt" "$OUT/b-cold-dump.txt" 2>/dev/null
if [ $ok = 1 ]; then say "PASS b.open-with-cold: cold.txt is a tab after ${i}s"; else say "FAIL b.open-with-cold: cold.txt not in tab list"; fi
killnib

# ---- c. Quit veto ----
echo "dirty" > "$W/q.txt"
rm -f "$W/c-dirty.txt"
run_to 30 open -n -a "$APP" --stdout "$OUT/c-dirty.log" --stderr "$OUT/c-dirty.log" --args "$P" "--script=open:$W/q.txt;wait:800;goto:1;type:X;$(dumps "$W/c-dirty.txt" 30)"
i=0; while [ $i -lt 40 ]; do grep -q 'dirty true' "$W/c-dirty.txt" 2>/dev/null && break; sleep 1; i=$((i+1)); done
if grep -q 'dirty true' "$W/c-dirty.txt" 2>/dev/null; then say "INFO c.dirty tab ready"; else say "FAIL c.setup: no dirty tab"; fi
run_to 20 osascript -e 'tell application id "vn.nib.editor" to quit' > "$OUT/c-quit-dirty-osascript.txt" 2>&1; rc=$?
say "INFO c.osascript quit (dirty) rc=$rc: $(tr '\n' ' ' < "$OUT/c-quit-dirty-osascript.txt")"
sleep 5
if [ -n "$(nibpids)" ]; then say "PASS c.quit-veto: process alive 5 s after Apple Event quit with a dirty tab"; else say "FAIL c.quit-veto: process exited (rc=$rc)"; fi
shot "c-quit-veto"
killnib
rm -f "$W/c-clean.txt"
run_to 30 open -n -a "$APP" --stdout "$OUT/c-clean.log" --stderr "$OUT/c-clean.log" --args "$P" "--script=open:src/main.rs;$(dumps "$W/c-clean.txt" 30)"
waitfile "$W/c-clean.txt" 40
run_to 20 osascript -e 'tell application id "vn.nib.editor" to quit' > "$OUT/c-quit-clean-osascript.txt" 2>&1; rc=$?
say "INFO c.osascript quit (clean) rc=$rc: $(tr '\n' ' ' < "$OUT/c-quit-clean-osascript.txt")"
i=0; while [ $i -lt 10 ] && [ -n "$(nibpids)" ]; do sleep 1; i=$((i+1)); done
if [ -z "$(nibpids)" ]; then say "PASS c.quit-clean: process exited within ${i}s"; else say "FAIL c.quit-clean: still running after 10 s"; fi
killnib

# ---- d. real key events through System Events ----
printf 'start\n' > "$W/k.txt"
rm -f "$W/d-ready.txt"
run_to 30 open -n -a "$APP" --stdout "$OUT/d.log" --stderr "$OUT/d.log" --args "$P" "--script=open:$W/k.txt;wait:25000;goto:1;save;wait:1500;dump:$W/d-ready.txt;wait:40000"
sleep 8
run_to 20 osascript -e 'tell application "System Events" to keystroke "abc"' > "$OUT/d-keystroke.txt" 2>&1; krc=$?
say "INFO d.keystroke abc rc=$krc: $(tr '\n' ' ' < "$OUT/d-keystroke.txt")"
sleep 1
run_to 20 osascript -e 'tell application "System Events" to keystroke "e" using option down' -e 'delay 0.3' -e 'tell application "System Events" to keystroke "e"' > "$OUT/d-option.txt" 2>&1; orc=$?
say "INFO d.option-e rc=$orc: $(tr '\n' ' ' < "$OUT/d-option.txt")"
shot "d-typing"
waitfile "$W/d-ready.txt" 45
sleep 2
cp "$W/k.txt" "$OUT/d-k.txt" 2>/dev/null
if [ $krc -ne 0 ]; then say "BLOCKED-BY-RUNNER d.keystroke: osascript refused (TCC / Accessibility)"
elif head -c 3 "$W/k.txt" | grep -q '^abc'; then say "PASS d.keystroke: 'abc' typed once at line start ($(od -c "$W/k.txt" | head -1))"
else say "FAIL d.keystroke: osascript rc=0 but file is $(od -c "$W/k.txt" | head -2 | tr '\n' ' ')"; fi
if [ $krc -eq 0 ]; then
  if grep -q 'é' "$W/k.txt"; then say "PASS d.option-e: é present in file"; else say "FAIL d.option-e: no é; file=$(od -c "$W/k.txt" | head -2 | tr '\n' ' ')"; fi
fi
killnib

# ---- e. Trash through the tree menu (fsys::trash -> Finder osascript) ----
settheme dark
rm -f "$W/e-ready.txt"
launch_direct "$OUT/e.log" "$P" "--script=wait:1500;tmenu:victim.txt;tact:delete;wait:800;dump:$W/e-dlg.txt;dlgok;wait:3000;dump:$W/e-ready.txt;wait:40000"
waitfile "$W/e-ready.txt" 45
grep '^dialog' "$W/e-dlg.txt" "$W/e-ready.txt" > "$OUT/e-dialogs.txt" 2>&1
shot "e-trash"
if [ ! -e "$P/victim.txt" ]; then
  say "PASS e.trash: victim.txt gone from the folder; in ~/.Trash: $(ls ~/.Trash 2>&1 | tr '\n' ' ')"
else
  say "FAIL e.trash: victim.txt still present; $(grep '^dialog' "$W/e-ready.txt" | head -1)"
  run_to 30 osascript -e 'tell application "Finder" to get name of startup disk' > "$OUT/e-finder.txt" 2>&1; say "INFO e.finder automation rc=$?: $(tr '\n' ' ' < "$OUT/e-finder.txt")"
fi
kill -9 $LPID 2>/dev/null; killnib
say "== done"
exit 0
