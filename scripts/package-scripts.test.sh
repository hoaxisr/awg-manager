#!/usr/bin/env bash
# Скрипты пакета (preinst, postinst, prerm, postrm, S99): статика и прогон копий с путями во временном
# каталоге, с заглушками ядра, df и logger. Порядок вызова их самим opkg — не здесь.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/assert.sh"
. "$ROOT/scripts/lib/pkg-sandbox.sh"
mkdir -p "$HOME/.cache"
T="$(mktemp -d "$HOME/.cache/awgm-pkg-scripts.XXXXXX")"
trap 'rm -rf "$T"' EXIT
R="$T/r" CALLS="$T/calls"
export R CALLS

# Статика: порта, ожиданий, снятия правил и следов 2.x в скриптах нет.
E="$ROOT/entware"
ALL=("$E/control/preinst" "$E/control/postinst" "$E/control/prerm" "$E/control/postrm" "$E/files/etc/init.d/S99awg-manager")
for f in "${ALL[@]}"; do
    sh -n "$f" || fail "${f##*/}: sh -n"
    ! grep -vE '^ *#' "$f" | grep -nE 'sh -c|2222|sleep|iptables|pidof|settings\.json' || fail "${f##*/}: запрещённое выше"
done
! grep -n '/opt/bin/awg-manager' "${ALL[@]:1}" || fail "бинарь 2.x вне preinst"

fresh() { # чистый корень с установленными скриптами и ядром-заглушкой
    rm -rf "$R" "$CALLS"
    pkg_sandbox "$R"
    sed -i 's/^SIZE=@SIZE@$/SIZE=10485761/' "$R/ctl/preinst"
    mkdir -p "$R/opt/bin" "$R/opt/etc/awg-manager" "$R/opt/lib/opkg/info" "$R/var" "$R/etc"
    cp "$ROOT/scripts/testdata/pkg/awgm-core" "$R/opt/bin/"
    sed -i 's/@VERSION@/3.0.0~beta1/' "$R/ctl/postinst" "$R/opt/bin/awgm-core"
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
advised() { # $1 = где: совет переустановить и чем он обернётся
    has "$OUT" "opkg install --force-reinstall awg-manager" "$1: совет"
    has "$OUT" "Компоненты придётся установить заново, настройки сохранятся." "$1: последствия"
}

has_alive() { grep -qF "Запущенное ядро, если оно есть, продолжает работать." <<<"$OUT"; }
s99_cases() {
    local a b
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
        advised "бинарь $a"
        ! grep -q '^core' "$CALLS" || fail "бинарь $a: ядро запущено"
        ! has_alive || fail "бинарь $a: start говорит о запущенном ядре"
        for b in stop restart; do
            run $S99 $b
            eq "бинарь $a: $b" "$RC" 1
            has_alive || fail "бинарь $a: $b молчит о запущенном ядре: $OUT"
        done
    done

    fresh; echo MSK-3 >"$R/var/TZ"; echo UTC0 >"$R/etc/TZ"; run $S99 start
    has "$(cat "$CALLS")" "TZ=MSK-3" "пояс из /var/TZ"
    fresh; echo UTC0 >"$R/etc/TZ"; run $S99 start
    has "$(cat "$CALLS")" "TZ=UTC0" "пояс из /etc/TZ"
}

postinst_cases() {
    fresh; run ctl/postinst configure
    eq "postinst" "$RC $(calls)" "0 core stop;core start;core status;"
    has "$OUT" "вывод status" "postinst: вывод status"
    fresh; FAIL=start; run ctl/postinst configure
    eq "postinst: отказ start" "$RC $(calls)" "0 core stop;"
    has "$OUT" "$R/$S99 restart" "postinst: команда повтора"
    # Прежнее ядро не остановилось — start не зовут: он ответил бы «уже работает».
    fresh; FAIL=stop; run ctl/postinst configure
    eq "postinst: отказ stop" "$RC $(calls)" "0 "
    has "$OUT" "не запустился" "postinst: отказ stop"
    fresh; FAIL=status; run ctl/postinst configure
    eq "postinst: отказ status" "$RC" 0
    fresh; rm "$R/$S99"; run ctl/postinst configure
    eq "postinst: нет S99" "$RC $(calls)" "0 logger -t awgm-core -p daemon.err install incomplete: no $R/$S99;"
    advised "postinst: нет S99"
    fresh; sed -i 's/3.0.0~beta1/2.9.9/' "$R/opt/bin/awgm-core"; run ctl/postinst configure
    eq "postinst: ядро другой версии" "$RC $(calls)" \
        "0 logger -t awgm-core -p daemon.err install incomplete: $R/opt/bin/awgm-core --version is '2.9.9', package is 3.0.0~beta1;"
    advised "postinst: ядро другой версии"
    fresh; FAIL=--version; run ctl/postinst configure
    has "$(calls)" "--version is '', package is" "postinst: ядро не запускается"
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

# Мутации: снимать и при обновлении; `rm -rf` вместо rmdir; без -depth → красный.
postrm_cases() {
    local lib="opt/lib/awg-manager" ui="opt/share/awg-manager"
    fresh; rm -r "$R/$lib"; mkdir -p "$R/$lib/kmod" "$R/$ui/ui/_app/x" "$R/opt/etc/awg-manager/x"
    run ctl/postrm upgrade 3.0.0
    eq "postrm upgrade" "$RC $(cd "$R" && echo $lib/* $ui/ui/_app/*)" "0 $lib/kmod $ui/ui/_app/x"
    mkdir "$R/$lib/modules"; echo x >"$R/$lib/modules/f"
    run ctl/postrm remove
    eq "postrm remove" "$RC $(cd "$R" && find opt/lib/awg-manager opt/share opt/etc/awg-manager | sort | tr '\n' ' ')$OUT" \
        "0 opt/etc/awg-manager opt/etc/awg-manager/x $lib $lib/modules $lib/modules/f opt/share "
    run ctl/postrm remove
    eq "postrm: снимать нечего" "$RC$OUT" 0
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
    # Обновление: прежний пакет вычитается (10485761 - 8388608 Б вверх — 2049 КиБ), запас целиком;
    # больше нового — ноль; числа нет или это не обновление — весь размер.
    was() { fresh; echo "Installed-Size: $1" >"$R/$info/awg-manager.control"; }
    was 8388608; DF=6145; run ctl/preinst upgrade 3.0.0; passed "обновление впритык"
    was 8388608; DF=6144; run ctl/preinst upgrade 3.0.0; refused "обновление, мало места" "нужно 6145 КиБ"
    was 8388608; DEV=/dev/ubi0_0 DF=5119; run ctl/preinst upgrade 3.0.0; refused "обновление на ubifs" "нужно 5120 КиБ"
    was 99999999; DF=4095; run ctl/preinst upgrade 3.0.0; refused "прежний больше" "нужно 4096 КиБ"
    was много; DF=1; run ctl/preinst upgrade 3.0.0; refused "прежний без числа" "нужно $need КиБ"
    was 8388608; DF=1; run ctl/preinst install; refused "не обновление" "нужно $need КиБ"
    fresh; DF=1; run ctl/preinst upgrade 2.22.2; refused "прежний без control" "нужно $need КиБ"
    fresh; DF=-; run ctl/preinst; passed "df непонятен"
    fresh; DF=fail; run ctl/preinst; passed "df отказал"
    fresh; DF=1; : >"$R/$info/awgmautolist.list"; run ctl/preinst
    refused "причина раньше места" "awgmautolist"
    fresh; DF=1; rm "$R/$S99"; run ctl/preinst
    eq "отказ без прежней версии" "$RC $(calls)" "1 "
}

pkg_shells
for SH in "${SHELLS[@]}"; do
    CASE="$SH"
    s99_cases
    postinst_cases
    prerm_cases
    postrm_cases
    preinst_cases
done

[[ "$BAD" == 0 ]] || exit 1
echo "package-scripts: ok (${SHELLS[*]})"
