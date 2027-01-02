#!/usr/bin/env bash
# Строки shoes, которые ищет модуль, — с настоящего движка, под RUST_LOG модуля (awgm-mod-shoes, B9):
# record-shoes-lines.sh <команда запуска shoes…>, например `… qemu-aarch64-static build/x/bin/shoes`.
# Пишет src/engine_lines.txt модуля. Переснять — с новым выпуском (fetch-shoes.sh) и с другим RUST_LOG.
# Нужны python3, iproute2 и пространства имён пользователя; root не нужен и мешает: каталог без права записи ему открыт.
set -euo pipefail

if [[ "${1:-}" == --route ]]; then
  # Первый старт, сервер списка за закрытым маршрутом. Движок ждёт маршрута 15 с.
  way=$2; shift 2
  ip link set lo up
  ip tuntap add opkgtun0 mode tun
  ip addr add 172.18.0.1/30 dev opkgtun0
  ip link set opkgtun0 up
  if [[ $way == refused ]]; then ip route add unreachable 203.0.113.0/24; else ip route add 203.0.113.0/24 dev opkgtun0; fi
  cat >"$way.yaml" <<Y
- device_name: "opkgtun0"
  external_configuration: true
  mtu: 1500
  rules:
    - conditions: {name: "$way", url: "http://203.0.113.9/a.srs", format: srs, download: {client_chain: {protocol: {type: direct}}, bootstrap_url: system}}
      action: block
Y
  timeout 40 "$@" --no-reload "$way.yaml" >"$way.log" 2>&1 && exit 1
  exit 0
fi

(( $# )) || { sed -n '2,5s/^# //p' "$0" >&2; exit 2; }
(( EUID )) || { echo "$0: не от root" >&2; exit 1; }
self="$(realpath "$0")"
crate="$(dirname "$self")/../rust/crates/awgm-mod-shoes/src"
RUST_LOG="$(sed -n 's/^const LOG_LEVELS: &str = "\(.*\)";$/\1/p' "$crate/process.rs")"
[[ -n $RUST_LOG ]] || { echo "$0: LOG_LEVELS не найден" >&2; exit 1; }
export RUST_LOG
shoes=("${@:1:$#-1}" "$(realpath "${!#}")")
work="$(mktemp -d)"
trap 'kill $(jobs -p) 2>/dev/null || :; chmod -f 700 "$work/cache" || :; rm -rf "$work"' EXIT
cd "$work"

for way in refused looped; do unshare -Urn "$self" --route "$way" "${shoes[@]}" & routes+=($!); done

mkdir -m 700 www cache
echo '{"version":1,"rules":[{"domain_suffix":["a.example"]}]}' >www/ads.json
python3 -u -m http.server -b 127.0.0.1 -d www 0 >http 2>/dev/null &
# wait_for <файл> <образец> <сколько>: до 20 с.
wait_for() {
  for _ in {1..200}; do (( $(grep -cE "$2" "$1" || :) >= $3 )) && return; sleep .1; done
  echo "$0: в $1 нет «$2» ($3)" >&2; cat "$1" >&2; exit 1
}
wait_for http 'port [0-9]+' 1
port="$(sed -n 's/.* port \([0-9]*\) .*/\1/p' http)"
config() {
  cat >shoes.yaml <<Y
- global_settings:
    rule_cache_dir: "$work/cache"
- path: $work/socks.sock
  protocol: {type: socks}
  rules:
    - conditions: {name: "$1", url: "http://127.0.0.1:$port/$1.json", format: singbox_json, download: {client_chain: {protocol: {type: direct}}, bootstrap_url: system}}
      action: block
Y
}
# Каталог копий без права записи; свою блокировку движок в нём уже имеет.
install -m 600 /dev/null cache/owner.lock
chmod 500 cache
config ads
"${shoes[@]}" --no-reload shoes.yaml >served.log 2>&1 &
pid=$!
wait_for served.log '^Servers ready' 1
config missing; kill -HUP "$pid"
wait_for served.log '^Reload rejected' 1
config ads; kill -HUP "$pid"
wait_for served.log '^Servers ready' 2
kill "$pid"
for route in "${routes[@]}"; do wait "$route"; done

{
  echo "# $("${shoes[@]}" -V)"
  echo "# RUST_LOG=$RUST_LOG"
  cat served.log refused.log looped.log
} | sed "s|$work|/w|g" >"$crate/engine_lines.txt"
