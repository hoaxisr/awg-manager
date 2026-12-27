#!/usr/bin/env bash
# Скрипты пакета (preinst, postinst, prerm, S99): статика и прогон копий с путями во временном
# каталоге, с заглушками ядра, df и logger. Порядок вызова их самим opkg — не здесь.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/pkg-sandbox.sh"
mkdir -p "$HOME/.cache"
T="$(mktemp -d "$HOME/.cache/awgm-pkg-scripts.XXXXXX")"
trap 'rm -rf "$T"' EXIT
R="$T/r" CALLS="$T/calls" SH=-
export R CALLS

BAD=0
fail() { echo "FAIL: [$SH] $*" >&2; BAD=1; }
eq() { [[ "$2" == "$3" ]] || fail "$1: '$2', нужно '$3'"; }
has() { grep -qF -- "$2" <<<"$1" || fail "$3: нет '$2' в: $1"; }

# Статика: порта, ожиданий, снятия правил и следов 2.x в скриптах нет.
E="$ROOT/entware"
ALL=("$E/control/preinst" "$E/control/postinst" "$E/control/prerm" "$E/files/etc/init.d/S99awg-manager")
for f in "${ALL[@]}"; do
    sh -n "$f" || fail "${f##*/}: sh -n"
    ! grep -vE '^ *#' "$f" | grep -nE 'sh -c|2222|sleep|iptables|pidof|settings\.json' || fail "${f##*/}: запрещённое выше"
done
! grep -n '/opt/bin/awg-manager' "${ALL[@]:1}" || fail "бинарь 2.x вне preinst"

# Заглушка ядра: FAIL — подкоманды с отказом; HUP — stop шлёт скрипту HUP (закрылся терминал).
core_stub() {
    cat >"$R/opt/bin/awgm-core" <<'STUB'
#!/bin/sh
case " $FAIL " in *" $1 "*) exit 3 ;; esac
[ "$1" = --version ] && exit 0
echo "core $*" >>"$CALLS"
[ "$1" = start ] && echo "TZ=$TZ" >>"$CALLS"
[ "$1$HUP" = stop1 ] && kill -HUP $PPID
echo "вывод $1"
STUB
    chmod 755 "$R/opt/bin/awgm-core"
}
fresh() { # чистый корень с установленными скриптами и ядром-заглушкой
    rm -rf "$R" "$CALLS"
    pkg_sandbox "$R"
    sed -i 's/^SIZE=@SIZE@$/SIZE=10485761/' "$R/ctl/preinst"
    mkdir -p "$R/opt/bin" "$R/opt/etc/awg-manager" "$R/opt/lib/opkg/info" "$R/var" "$R/etc"
    core_stub
    printf '#!/bin/sh\necho "logger $*" >>"$CALLS"\n' >"$R/stubs/logger"
    cat >"$R/stubs/df" <<'STUB'
#!/bin/sh
[ "$DF" = fail ] && exit 1
echo "Filesystem 1024-blocks Used Available Capacity Mounted on"
echo "${DEV:-/dev/sda1} 999999 1 ${DF:-999999} 1% /opt"
STUB
    chmod 755 "$R/stubs"/*
    : >"$CALLS"
    export FAIL='' HUP='' DF='' DEV=''
}
run() { # $1 = скрипт от корня $R, дальше аргументы; вывод — OUT, код — RC
    RC=0
    OUT="$(timeout 20 $SH "$R/$1" "${@:2}" 2>&1 </dev/null)" || RC=$?
}
calls() { grep -v '^TZ=' "$CALLS" | tr '\n' ';' || true; }
S99=opt/etc/init.d/S99awg-manager

s99_cases() {
    local a
    for a in start stop status; do
        fresh; run $S99 $a
        eq "S99 $a" "$RC $(calls)" "0 core $a;"
        fresh; FAIL=$a; run $S99 $a
        eq "S99 $a: код ядра" "$RC" 3
    done
    fresh; run $S99 restart
    eq "restart" "$RC $(calls)" "0 core stop;core start;"
    fresh; FAIL=stop; run $S99 restart
    eq "restart при отказе stop" "$RC $(calls)" "1 "
    fresh; HUP=1; run $S99 restart
    eq "restart переживает HUP" "$RC $(calls)" "0 core stop;core start;"
    fresh; run $S99 reload
    eq "чужая команда" "$RC $(calls)" "1 "

    fresh; rm "$R/opt/bin/awgm-core"; run $S99 start
    eq "нет бинаря" "$RC $(calls)$OUT" "0 "
    for a in empty noexec broken; do
        fresh
        case $a in
            empty) : >"$R/opt/bin/awgm-core" ;;
            noexec) chmod 644 "$R/opt/bin/awgm-core" ;;
            broken) FAIL=--version ;;
        esac
        run $S99 start
        eq "бинарь $a: код" "$RC" 1
        has "$(calls)" "logger -t awgm-core" "бинарь $a: syslog"
        ! grep -q '^core' "$CALLS" || fail "бинарь $a: ядро запущено"
    done

    fresh; echo MSK-3 >"$R/var/TZ"; echo UTC0 >"$R/etc/TZ"; run $S99 start
    has "$(cat "$CALLS")" "TZ=MSK-3" "пояс из /var/TZ"
    fresh; echo UTC0 >"$R/etc/TZ"; run $S99 start
    has "$(cat "$CALLS")" "TZ=UTC0" "пояс из /etc/TZ"
}

postinst_cases() {
    fresh; run ctl/postinst configure
    eq "postinst" "$RC $(calls)" "0 core start;core status;"
    has "$OUT" "вывод status" "postinst: вывод status"
    fresh; FAIL=start; run ctl/postinst configure
    eq "postinst: отказ start" "$RC $(calls)" "0 "
    has "$OUT" "$R/$S99 start" "postinst: команда повтора"
    fresh; FAIL=status; run ctl/postinst configure
    eq "postinst: отказ status" "$RC" 0
}

prerm_cases() {
    fresh; run ctl/prerm upgrade
    eq "prerm upgrade" "$RC $(calls)" "0 core stop;"
    fresh; run ctl/prerm remove
    eq "prerm remove" "$RC $(calls)" "0 core stop;core cleanup;"
    has "$OUT" "вывод cleanup" "prerm remove: вывод cleanup"
    fresh; FAIL=cleanup; run ctl/prerm remove
    eq "prerm remove: отказ cleanup" "$RC" 0
    has "$OUT" "Снято не всё" "prerm remove: отказ cleanup"
}

refused() { # $1 = что, $2 = образец отказа; прежняя версия поднята
    eq "$1: код" "$RC" 1
    has "$OUT" "$2" "$1"
    eq "$1: прежняя версия" "$(calls)" "core start;"
}
passed() { eq "$1" "$RC $(calls)$OUT" "0 "; }
preinst_cases() {
    local data="opt/etc/awg-manager" info="opt/lib/opkg/info" need=14337 # 10485761 Б вверх + 4 МиБ
    fresh; run ctl/preinst; passed "чистая установка"
    fresh; : >"$R/$info/awgm-route.list"; run ctl/preinst; refused "AWGM Route" "AWGM Route"
    fresh; : >"$R/$info/awgmautolist.list"; run ctl/preinst; refused "awgmautolist" "opkg remove awgmautolist"
    fresh; : >"$R/opt/bin/awg-manager"; run ctl/preinst; refused "поверх 2.x" "opkg remove awg-manager"
    fresh; echo '{"schemaVersion":42}' >"$R/$data/settings.json"; run ctl/preinst; passed "после удаления 2.x"
    fresh; DF=$((need - 1)); run ctl/preinst; refused "мало места" "свободно $((need - 1)) КиБ, нужно $need КиБ"
    fresh; DF=$need; run ctl/preinst; passed "места впритык"
    # ubifs сжимает: половина размера, 4 МиБ запаса — целиком.
    fresh; DEV=/dev/ubi0_0 DF=9216; run ctl/preinst; passed "ubifs впритык"
    fresh; DEV=/dev/ubi0_0 DF=9215; run ctl/preinst; refused "ubifs мало" "нужно 9216 КиБ"
    fresh; DF=-; run ctl/preinst; passed "df непонятен"
    fresh; DF=fail; run ctl/preinst; passed "df отказал"
    fresh; DF=1; : >"$R/$info/awgmautolist.list"; run ctl/preinst
    refused "причина раньше места" "awgmautolist"
    fresh; DF=1; rm "$R/$S99"; run ctl/preinst
    eq "отказ без прежней версии" "$RC $(calls)" "1 "
}

pkg_shells
for SH in "${SHELLS[@]}"; do
    s99_cases
    postinst_cases
    prerm_cases
    preinst_cases
done

[[ "$BAD" == 0 ]] || exit 1
echo "package-scripts: ok (${SHELLS[*]})"
