#!/usr/bin/env bash
# Скрипты пакета под настоящим opkg из Entware (mipsel, qemu) в корне, отделённом от машины.
# Скрипты и раскладка — настоящие, бинари — заглушки (testdata/pkg), пакет 2.x — выпуск 2.22.2:
# его скрипты, control и список файлов. Печатает по каждому сценарию порядок вызовов и коды opkg;
# «запись:» — поведение opkg, которое здесь не требуется, а только фиксируется.
# Нужны bwrap и qemu-mipsel в binfmt; сеть — один раз, за пакетами Entware.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PKG="$ROOT/scripts/testdata/pkg"
mkdir -p "$HOME/.cache"
T="$(mktemp -d "$HOME/.cache/awgm-pkg-opkg.XXXXXX")"
trap 'rm -rf "$T"' EXIT
for l in assert ipk-tree opkg-box opkg-repo opkg-scenario; do . "$ROOT/scripts/lib/$l.sh"; done
opkg_box_ready
bash "$ROOT/scripts/opkg-root.sh" "$T/base"
pack3 "$BETA" beta old.js
pack3 "$NEW" new new.js
# Большие: из 5 МБ — 5 МБ. Перед проверкой места в новом остаётся 4500 КиБ — меньше самого файла.
pack3 "$BETA" big1 big.js 5000000
pack3 "$NEW" big2 big.js 5000000
leaves "$T/big2/control/preinst" 2 4500
repack big2
pack2
for d in "${DEPS[@]}"; do stub_ipk "$P" "$d"; done
stub_ipk "$P" awgmautolist 'awg-manager (>= 2.20.2)' opt/bin/awgmautolist
stub_ipk "$P" awgm-route '' opt/sbin/fircd
# Начала сценариев: стоит 3.0 с данными и модулем; стоит и работает 2.x с данными.
UP='step opkg update
step opkg install /repo/beta.ipk
mkdir -p /opt/lib/awg-manager/modules/firc /opt/etc/awg-manager
echo bin >/opt/lib/awg-manager/modules/firc/awgm-mod-firc
echo "{}" >/opt/etc/awg-manager/core.json
: >"$CALLS"'
KEPT='opt/etc/awg-manager/core.json
opt/lib/awg-manager/modules/firc/awgm-mod-firc'
# Что при удалении снимает настоящий cleanup: модули, а при сломанном списке opkg — и файлы пакета.
CLEAN='rm -r /opt/lib/awg-manager/modules'
CLEAN_ALL="$CLEAN /opt/lib/awg-manager/kmod /opt/share/awg-manager/ui
rm $(files "$T/beta/data" opt | grep -v '/kmod/\|/ui/' | sed 's|^|/|' | tr '\n' ' ')"
UP2='step opkg update
step opkg install /repo/2x.ipk
mkdir -p /opt/etc/awg-manager/tunnels
echo "{\"port\": 2222}" >/opt/etc/awg-manager/settings.json
echo key >/opt/etc/awg-manager/tunnels/t.conf
: >"$CALLS"'
KEPT2='opt/etc/awg-manager/settings.json
opt/etc/awg-manager/tunnels/t.conf'
# Терминал панели: проверка из panel-terminal.sh подменяется на «да».
TERM_ON='mkdir /term
echo ". /opt/lib/awg-manager/panel-terminal.sh; awgm_from_panel_terminal() { return 0; }" >/term/panel-terminal.sh
export AWGM_LIB=/term'
# Файлы под /opt — ровно пакет $1 и перечисленное дальше.
left_is() { eq "файлы" "$(ours)" "$({ files "$T/$1/data" opt; [[ -z "${2:-}" ]] || echo "$2"; } | sort)"; }
started() { # $1 = версия: конец удачной установки
    echo "$1 postinst configure (диск: $1, список: 9)"
    printf '%s\n' 'core stop' 'core start' 'core status' '  код 0'
}

has "$(opkg_box "$T" steps 2>&1 || true)" 'не корень opkg-root.sh' "запуск в чужом каталоге"

begin clean_install beta "${DEPS[@]}"
box <<'S'
step opkg update
step opkg install awg-manager
S
calls_are <<LIST
\$ opkg update
  код 0
\$ opkg install awg-manager
$BETA preinst install (диск: -, список: нет)
$(started "$BETA")
LIST
left_is beta
eq "список opkg" "$(sort "$R/opt/lib/opkg/info/awg-manager.list")" "$(files "$T/beta/data" opt | sed 's|^|/|')"

begin upgrade_3_to_3 beta new "${DEPS[@]}"
box <<S
$UP
step opkg upgrade awg-manager
S
calls_are <<LIST
\$ opkg upgrade awg-manager
$BETA prerm upgrade $NEW (диск: $BETA, список: 9)
core stop
$NEW preinst upgrade $BETA (диск: $BETA, список: 9)
$BETA postrm upgrade $NEW (диск: $BETA, список: 9)
$(started "$NEW")
LIST
left_is new "$KEPT"
eq "opkg" "$(opkg_has)" "$NEW install user installed список: 9"

begin remove beta "${DEPS[@]}"
box <<S
$UP
echo '$CLEAN' >/cleanup
step opkg remove awg-manager
S
calls_are <<LIST
\$ opkg remove awg-manager
$BETA prerm remove (диск: $BETA, список: 9)
core stop
core cleanup
$BETA postrm remove (диск: -, список: нет)
  код 0
LIST
eq "остались данные" "$(ours)" "${KEPT%%$'\n'*}"
eq "opkg" "$(opkg_has)" "список: нет"
eq "каталоги" "$(dirs)" "opt/etc/awg-manager "

# prerm remove идёт раньше распаковки: удали cleanup устанавливаемый файл — пакета не останется. Его имя в
# эту минуту — в аргументах opkg, по ним cleanup его и оставляет.
IPK=/opt/tmp/awg-manager_$NEW.ipk
reinstall_from_file() { # $1 = сценарий, $2 = что ещё делает cleanup
    begin "$1" beta new "${DEPS[@]}"
    box <<S
$UP
cp /repo/new.ipk $IPK
cat >/cleanup <<'C'
$CLEAN
for p in /proc/[0-9]*; do tr '\0' '\n' <\$p/cmdline | grep -qx $IPK && echo "файл назван процессом" >>"\$CALLS" && break; done
$2
C
step opkg install --force-reinstall $IPK
S
}
reinstall_from_file reinstall_from_file ''
calls_are <<LIST
\$ opkg install --force-reinstall $IPK
$BETA prerm remove (диск: $BETA, список: 9)
core stop
core cleanup
файл назван процессом
$BETA postrm remove (диск: -, список: нет)
$NEW preinst install (диск: -, список: нет)
$(started "$NEW")
LIST
left_is new "${KEPT%%$'\n'*}
${IPK#/}"
reinstall_from_file reinstall_file_erased "rm $IPK"
eq "без файла пакета нет" "$(ours)" "${KEPT%%$'\n'*}"
note "opkg: $(opkg_has); код:$(tail -1 <<<"$GOT")"

# Поверх 2.x: отказ до распаковки, 2.x снова работает, файлы и данные прежние.
refused_over_2x() { # $1 = сценарий, $2 = образец отказа, $3 = пакет — причина отказа (есть не всегда)
    begin "$1" 2x beta ${3:+"$3"} "${DEPS[@]}"
    box <<S
$UP2
${3:+opkg install $3}
snap before
step opkg upgrade awg-manager
snap after
step /opt/etc/init.d/S99awg-manager status
S
    calls_are <<LIST
\$ opkg upgrade awg-manager
$OLD prerm upgrade $BETA (диск: -, список: 28)
2.x остановлен
$BETA preinst upgrade $OLD (диск: -, список: 28)
2.x -data-dir /opt/etc/awg-manager
  код 255
\$ /opt/etc/init.d/S99awg-manager status
  код 0
LIST
    has "$OUT" "$2" "причина отказа"
    eq "файлы и данные 2.x" "$(cat "$R/after")" "$(cat "$R/before")"
    has "$(opkg_has)" "$OLD " "версия у opkg"
    note "opkg: $(opkg_has)"
}
refused_over_2x upgrade_2x_to_3 'cp -a /opt/etc/awg-manager /opt/etc/awg-manager.2x'
refused_over_2x preinst_refuses:awgm-route 'стоит встроенный рантайм AWGM Route' awgm-route
refused_over_2x preinst_refuses:awgmautolist 'opkg remove awgmautolist' awgmautolist

# Места нет и за вычетом прежнего пакета: он маленький, новый — 5 МБ.
begin preinst_refuses:space beta big2 "${DEPS[@]}"
box 33554432 <<S
$UP
snap before
step opkg upgrade awg-manager
snap after
rm /opt/fill
S
calls_are <<LIST
\$ opkg upgrade awg-manager
$BETA prerm upgrade $NEW (диск: $BETA, список: 9)
core stop
$NEW preinst upgrade $BETA (диск: $BETA, список: 9)
core start
  код 255
LIST
has "$OUT" 'мало места: свободно 4500 КиБ, нужно 89' "причина отказа"
eq "файлы 3.0" "$(cat "$R/after")" "$(cat "$R/before")"
note "opkg: $(opkg_has)"

# Те же 4500 КиБ, но прежний пакет такой же большой: opkg заменяет файлы по одному, места хватает.
begin upgrade_tight_space big1 big2 "${DEPS[@]}"
box 33554432 <<S
${UP/beta.ipk/big1.ipk}
step opkg upgrade awg-manager
rm /opt/fill
S
calls_are <<LIST
\$ opkg upgrade awg-manager
$BETA prerm upgrade $NEW (диск: $BETA, список: 9)
core stop
$NEW preinst upgrade $BETA (диск: $BETA, список: 9)
$BETA postrm upgrade $NEW (диск: $BETA, список: 9)
$(started "$NEW")
LIST
left_is big2 "$KEPT"
eq "содержимое" "$(cd "$T/big2/data" && find . -type f ! -exec cmp -s {} "$R/{}" \; -print)" ""

# Совет из отказа: удалить 2.x и поставить 3.0. settings.json после удаления остаётся и не мешает.
begin remove_2x_then_3 2x beta "${DEPS[@]}"
box <<S
$UP2
opkg upgrade awg-manager
: >"\$CALLS"
step opkg remove awg-manager
ls /opt/bin /opt/sbin /opt/etc/init.d >/left
step opkg install awg-manager
S
calls_are <<LIST
\$ opkg remove awg-manager
$OLD prerm remove (диск: -, список: 26)
2.x остановлен
2.x --cleanup
  код 0
\$ opkg install awg-manager
$BETA preinst install (диск: -, список: нет)
$(started "$BETA")
LIST
eq "файлы 2.x после remove" "$(grep awg "$R/left" || true)" ""
left_is beta "${KEPT2%%$'\n'*}"

# Для импортёра: пропусти preinst обновление с 2.x — opkg удалит файлы, которых в 3.0 нет, не тронув данных.
sed -i '3i exit 0' "$T/beta/control/preinst"
repack beta open
begin obsolete_2x 2x open "${DEPS[@]}"
box <<S
$UP2
step opkg upgrade awg-manager
S
calls_are <<LIST
\$ opkg upgrade awg-manager
$OLD prerm upgrade $BETA (диск: -, список: 28)
2.x остановлен
$BETA preinst upgrade $OLD (диск: -, список: 28)
$(started "$BETA")
LIST
left_is beta "$KEPT2"
note "каталоги: $(dirs)"

# Отказ prerm в терминале панели: ничего не остановлено, но список файлов у opkg испорчен — в нём только
# то, чего нет в новой версии. По этому признаку cleanup удаляет файлы пакета сам (B21).
begin prerm_upgrade_fails beta new "${DEPS[@]}"
box <<S
$UP
$TERM_ON
step opkg upgrade awg-manager
S
calls_are <<LIST
\$ opkg upgrade awg-manager
$BETA prerm upgrade $NEW (диск: $BETA, список: 9)
  код 255
LIST
left_is beta "$KEPT"
eq "список opkg" "$(cat "$R/opt/lib/opkg/info/awg-manager.list")" /opt/share/awg-manager/ui/old.js
note "opkg: $(opkg_has)"
cp -a "$R" "$T/refused"
CASE=prerm_upgrade_fails:remove
box <<S
echo '$CLEAN_ALL' >/cleanup
step opkg remove awg-manager
S
calls_are <<LIST
\$ opkg remove awg-manager
$BETA prerm remove (диск: $BETA, список: 1)
core stop
core cleanup
$BETA postrm remove (диск: -, список: нет)
  код 0
LIST
eq "остались данные" "$(ours) $(dirs)" "${KEPT%%$'\n'*} opt/etc/awg-manager "
note "opkg: $(opkg_has)"
rm -rf "$R"
mv "$T/refused" "$R"
CASE=prerm_upgrade_fails:upgrade
box <<'S'
step opkg upgrade awg-manager
S
has "$GOT" "$(started "$NEW" | head -1)" "повтор обновления"
left_is new "$KEPT"
eq "opkg" "$(opkg_has)" "$NEW install user installed список: 9"

begin prerm_remove_fails beta "${DEPS[@]}"
box <<S
$UP
$TERM_ON
step opkg remove awg-manager
S
calls_are <<LIST
\$ opkg remove awg-manager
$BETA prerm remove (диск: $BETA, список: 9)
  код 255
LIST
left_is beta "$KEPT"
note "opkg: $(opkg_has)"

. "$ROOT/scripts/lib/opkg-broken.sh"
. "$ROOT/scripts/lib/opkg-install.sh"

begin missing_dependency beta ip-full
box <<'S'
step opkg update
step opkg install awg-manager
S
has "$OUT" 'cannot find dependency wireguard-tools' "причина"
eq "файлы" "$(ours)" ""
note "opkg: $(opkg_has)"

begin downgrade_3_to_2x 2x beta "${DEPS[@]}"
box <<S
$UP
step opkg install --force-downgrade /repo/2x.ipk
S
note "opkg: $(opkg_has); от 3.0 осталось:" $(ours | grep -vxFf <(files "$T/2x/data" opt))

begin version_order beta "${DEPS[@]}"
box <<'S'
v=2.22.2
for next in 3.0.0~beta1 3.0.0~beta1+r5 3.0.0~beta2 3.0.0 3.0.0+r5 3.0.1; do
    step opkg compare-versions $v '<<' $next
    v=$next
done
step opkg compare-versions 3.0.0 '<<' 3.0.0-beta.1
S
eq "порядок версий" "$(grep -c '^  код 0$' <<<"$GOT")" 7

[[ "$BAD" == 0 ]] || exit 1
echo
echo "package-opkg: ok"
