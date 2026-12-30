D=$(dirname "$0")/../..
case "$1" in
-V) echo >> "$D/asked"; echo 'shoes 0.3.8-awgm.4+gtest' ;;
check)
  if [ -f "$D/pause" ]; then mv "$D/pause" "$D/paused"; while [ -f "$D/paused" ]; do sleep 0.02; done; fi
  if [ -f "$D/refuse" ]; then cat "$D/refuse" >&2; exit 1; fi ;;
*)
  echo $$ >> "$D/starts"
  if [ -f "$D/run/selections.json" ]; then cp "$D/run/selections.json" "$D/given"; else : > "$D/given"; fi
  if [ -f "$D/fail" ] && [ $(wc -l <"$D/starts") -lt 10 ]; then cat "$D/fail"; exit 1; fi
  trap 'echo >> "$D/hups"; [ -f "$D/unsaved" ] && cat "$D/unsaved"; if [ -f "$D/reject" ]; then cat "$D/reject"; else echo "Servers ready"; fi' HUP
  trap 'cat "$D/say"' USR1
  trap '[ -z "$S" ] || kill $S; echo TERM >> "$D/calls"; exit 0' TERM
  if [ -f "$D/slow" ]; then : > "$D/slowed"; fi
  while [ -f "$D/slow" ]; do sleep 0.02; done
  echo 'Servers ready'; printf 1 >"/dev/fd/$3"
  while :; do sleep 30 >/dev/null 2>&1 & S=$!; wait $S; kill $S 2>/dev/null; done ;;
esac