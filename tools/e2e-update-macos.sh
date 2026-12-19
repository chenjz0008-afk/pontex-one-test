#!/usr/bin/env bash
# 自动更新真机测试的 macOS 部分（只给 .github/workflows/pontex-update-e2e.yml 用）。
#   click：用户点了「立即更新」；quiet：以 --hidden 打开、不点任何东西，等后台安静更新（装好仍只留在菜单栏）。
# 两种都开着一个媒体 MCP 桥接进程（像 Agent 里那样），要求更新前后它都在、都能应答。
set -u
mode=$1
app="/Applications/PonteX One.app"
bin="$app/Contents/MacOS/pontex-one"
log="$HOME/.pontex-one/logs/pontex-one.log"
say() { echo "[$mode] $*" | tee -a out/report.txt; }
version() { /usr/libexec/PlistBuddy -c "Print :CFBundleShortVersionString" "$app/Contents/Info.plist" 2>/dev/null; }
running_app() { pgrep -fl "MacOS/pontex-one" | grep -v -- --pontex-mcp; }

fifo="$RUNNER_TEMP/bridge-$mode.in"
rm -f "$fifo"; mkfifo "$fifo"
"$bin" --pontex-mcp < "$fifo" > "out/bridge-$mode.out" 2>&1 &
bridge=$!
exec 3>"$fifo"
echo '{"jsonrpc":"2.0","id":1,"method":"ping"}' >&3
sleep 2
grep -q '"id":1' "out/bridge-$mode.out" && say "bridge $bridge answered before" || { say "FAIL: bridge did not answer"; exit 1; }

if [ "$mode" = click ]; then
  PONTEX_UPDATE_ENDPOINT=http://127.0.0.1:8765/stable.json PONTEX_UPDATE_E2E_INSTALL=1 "$bin" > "out/old-$mode.log" 2>&1 &
else
  PONTEX_UPDATE_ENDPOINT=http://127.0.0.1:8765/stable.json "$bin" --hidden > "out/old-$mode.log" 2>&1 &
fi

ok=0
for i in $(seq 1 150); do
  if [ "$(version)" = "$NEW" ] && running_app >/dev/null; then say "updated to $NEW and running after $((i * 2))s"; ok=1; break; fi
  sleep 2
done
sleep 8
screencapture -x "out/after-$mode.png" || true
say "app: $(running_app | tr '\n' ';')"
echo '{"jsonrpc":"2.0","id":2,"method":"ping"}' >&3
sleep 2
alive=0; kill -0 "$bridge" 2>/dev/null && grep -q '"id":2' "out/bridge-$mode.out" && alive=1
say "bridge after: alive=$alive"
mkdir -p "out/$mode"; cp ~/.pontex-one/logs/*.log "out/$mode/" 2>/dev/null || true
quiet=0; grep -q '安静地装上' "$log" 2>/dev/null && quiet=1
hidden=0; grep -q '安静更新后重开' "$log" 2>/dev/null && hidden=1
say "quiet-install log line: $quiet; relaunched hidden: $hidden"
exec 3>&-

failed=0
[ $ok = 1 ] || { say "FAIL: not updated"; failed=1; }
[ $alive = 1 ] || { say "FAIL: the media MCP bridge did not survive the update"; failed=1; }
if [ "$mode" = quiet ]; then
  [ $quiet = 1 ] || { say "FAIL: no quiet install in the log"; failed=1; }
  [ $hidden = 1 ] || { say "FAIL: not relaunched hidden"; failed=1; }
fi
[ $failed = 0 ] && say PASS
exit $failed
