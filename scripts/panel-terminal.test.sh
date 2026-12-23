#!/usr/bin/env bash
# Отказ операций пакета из терминала панели: функция — на подменном дереве /proc,
# prerm и S99 — с заглушкой вместо неё. `prerm remove` здесь не запускается (в нём
# настоящие rm -rf по /opt): его прогон в изоляции — scripts/dev/prerm-loop.sh.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LIB="$ROOT/entware/files/lib/awg-manager/panel-terminal.sh"
PRERM="$ROOT/entware/control/prerm"
S99="$ROOT/entware/files/etc/init.d/S99awg-manager"
REFUSAL='Команда запущена из терминала панели и оборвёт сама себя. Выполните по SSH.'
MOD=/opt/lib/awg-manager/modules/terminal/3.0.0/awgm-mod-terminal

# prerm и S99 зовут /opt по полному пути: рядом с настоящей панелью тест остановил бы её.
for f in /opt/bin/awg-manager /opt/etc/init.d/S99awg-manager; do
    [[ ! -e "$f" ]] || { echo "есть $f: тест не для роутера" >&2; exit 1; }
done
mkdir -p "$HOME/.cache"
T="$(mktemp -d "$HOME/.cache/awgm-panel-terminal.XXXXXX")"
trap 'rm -rf "$T"' EXIT
P="$T/proc"

BAD=0
fail() { echo "FAIL: [$SH] $*" >&2; BAD=1; }
has() { grep -qF -- "$2" <<<"$1"; }

proc() { # $1 = pid, $2 = имя, $3 = родитель, $4 = сеанс, $5 = бинарь
    mkdir -p "$P/$1"
    echo "$1 ($2) S $3 $4 $4 34816 $1 4194560 100 0 0 0 1 2 0 0 20 0 1 0 5000" >"$P/$1/stat"
    ln -sfn "${5:-/bin/busybox}" "$P/$1/exe"
}
is() { # $1 = что, $2 = ответ, $3 = pid
    local rc=0
    # shellcheck disable=SC2016
    timeout 20 $SH -c '. "$1"; awgm_from_panel_terminal "$2" "$3"' sh "$LIB" "$P" "$3" >"$T/out" 2>&1 || rc=$?
    [[ "$rc" == "$2" ]] || fail "$1: код $rc, нужно $2: $(cat "$T/out")"
    [[ ! -s "$T/out" ]] || fail "$1: вывод: $(cat "$T/out")"
}
call() { # $1 = каталог AWGM_LIB, дальше — скрипт с аргументами; вывод — OUT, код — RC
    RC=0
    rm -f "$T/called"
    OUT="$(AWGM_LIB="$1" timeout 20 $SH "${@:2}" 2>&1 </dev/null)" || RC=$?
}

for v in yes no; do
    mkdir -p "$T/$v"
    [[ $v == yes ]] && rc=0 || rc=1
    echo "awgm_from_panel_terminal() { echo \"\$1 \$2\" >'$T/called'; return $rc; }" >"$T/$v/panel-terminal.sh"
done
mkdir -p "$T/empty"

function_cases() {
    rm -rf "$P"
    proc 50 awgm-mod-termin 40 50 "$MOD"
    proc 90 login 50 90
    proc 100 opkg 90 90
    is "сеанс терминала" 0 100
    is "сам лидер" 0 90
    proc 50 awgm-mod-termin 40 50 "$MOD (deleted)"
    is "бинарь модуля обновлён" 0 100

    proc 280 script 90 90
    proc 290 sh 280 290
    proc 300 opkg 290 290
    is "вложенный псевдотерминал" 0 300

    proc 60 dropbear 1 60 /opt/sbin/dropbear
    proc 61 sh 60 61
    proc 62 opkg 61 61
    is "SSH" 1 62
    proc 1 init 0 1 "$MOD"
    is "выше pid 1 не ищем" 1 62

    proc 91 '(a) b)' 50 91
    proc 101 'c) S 1 1 1 (d' 91 91
    is "скобки и пробелы в имени" 0 101

    proc 102 opkg 999 999
    is "лидера уже нет" 1 102
    is "самого процесса нет" 1 998
    proc 0 swapper 50 0
    proc 103 kworker 2 0
    is "сеанс 0" 1 103

    proc 70 sh 71 70
    proc 71 sh 70 70
    is "цикл родителей" 1 70
}

real_proc() { # настоящее ядро: формат stat, ссылка exe живого и удалённого бинаря
    local rc
    cp "$(readlink -f "$(command -v sh)")" "$T/awgm-mod-terminal"
    for gone in : 'rm "$0"'; do
        rc=0
        # shellcheck disable=SC2016
        LIB="$LIB" SH="$SH" timeout 20 "$T/awgm-mod-terminal" -c "$gone"'
            setsid $SH -c ". \"\$LIB\"; awgm_from_panel_terminal /proc \$\$"
            exit $?' "$T/awgm-mod-terminal" </dev/null >"$T/out" 2>&1 || rc=$?
        [[ "$rc" == 0 ]] || fail "настоящий /proc ($gone): код $rc: $(cat "$T/out")"
    done
}

caller_cases() {
    call "$T/yes" "$PRERM" upgrade
    [[ "$RC" == 1 ]] || fail "prerm upgrade из терминала: код $RC"
    has "$OUT" "$REFUSAL" || fail "prerm upgrade из терминала: нет текста: $OUT"
    ! has "$OUT" Upgrading || fail "prerm upgrade из терминала: дошёл до работы"
    [[ "$(cat "$T/called" 2>/dev/null)" =~ ^/proc\ [0-9]+$ ]] || fail "prerm: аргументы проверки"
    for a in stop restart; do
        call "$T/yes" "$S99" $a
        [[ "$RC" == 1 ]] || fail "S99 $a из терминала: код $RC"
        [[ "$OUT" == "$REFUSAL" ]] || fail "S99 $a из терминала: вывод: $OUT"
    done
    for a in start status; do
        call "$T/yes" "$S99" $a
        [[ ! -e "$T/called" ]] || fail "S99 $a зовёт проверку"
        ! has "$OUT" "$REFUSAL" || fail "S99 $a отказал"
    done

    call "$T/no" "$PRERM" upgrade
    [[ "$RC" == 0 && -e "$T/called" ]] || fail "prerm upgrade не из терминала: код $RC"
    has "$OUT" Upgrading || fail "prerm upgrade не из терминала: $OUT"
    call "$T/no" "$S99" stop
    [[ "$RC" == 0 && -e "$T/called" && -z "$OUT" ]] || fail "S99 stop не из терминала: код $RC: $OUT"

    call "$T/empty" "$PRERM" upgrade
    [[ "$RC" == 0 ]] || fail "prerm upgrade без файла проверки: код $RC: $OUT"
    has "$OUT" Upgrading || fail "prerm upgrade без файла проверки: $OUT"
    for a in stop restart; do
        call "$T/empty" "$S99" $a
        [[ "$RC" == 0 && -z "$OUT" ]] || fail "S99 $a без файла проверки: код $RC: $OUT"
    done
}

SH=-
SHELLS=(sh)
for s in dash "busybox sh"; do
    if command -v "${s%% *}" >/dev/null; then
        SHELLS+=("$s")
    elif [[ -n "${CI:-}" ]]; then
        fail "в CI нет ${s%% *}"
    fi
done
for SH in "${SHELLS[@]}"; do
    function_cases
    real_proc
    caller_cases
done

# Первая команда prerm — проверка: она одна на обе ветки, до неё только присваивания.
SH=-
awk '/^[[:space:]]*(#|$)/ || /^[A-Z]+=[^ ]*$/ { next } { exit !/awgm_from_panel_terminal \/proc \$\$/ }' "$PRERM" ||
    fail "prerm: проверка стоит не первой командой"

[[ "$BAD" == 0 ]] || exit 1
echo "ok: ${SHELLS[*]}"
