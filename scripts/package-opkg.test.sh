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
# Начало сценария: стоит 3.0 с данными и модулем.
UP='step opkg update
step opkg install /repo/beta.ipk
mkdir -p /opt/lib/awgm/modules/firc /opt/etc/awgm
echo bin >/opt/lib/awgm/modules/firc/awgm-mod-firc
echo "{}" >/opt/etc/awgm/core.json
: >"$CALLS"'
KEPT='opt/etc/awgm/core.json
opt/lib/awgm/modules/firc/awgm-mod-firc'
# Что при удалении снимает настоящий cleanup: модули, а при сломанном списке opkg — и файлы пакета.
CLEAN='rm -r /opt/lib/awgm/modules'
CLEAN_ALL="$CLEAN /opt/lib/awgm/kmod /opt/share/awgm/ui
rm $(files "$T/beta/data" opt | grep -v '/kmod/\|/ui/' | sed 's|^|/|' | tr '\n' ' ')"
# Терминал панели: проверка из panel-terminal.sh подменяется на «да».
TERM_ON='mkdir /term
echo ". /opt/lib/awgm/panel-terminal.sh; awgm_from_panel_terminal() { return 0; }" >/term/panel-terminal.sh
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
step opkg install awgm
S
calls_are <<LIST
\$ opkg update
  код 0
\$ opkg install awgm
$BETA preinst install (диск: -, список: нет)
$(started "$BETA")
LIST
left_is beta
eq "список opkg" "$(sort "$R/opt/lib/opkg/info/awgm.list")" "$(files "$T/beta/data" opt | sed 's|^|/|')"

begin upgrade_3_to_3 beta new "${DEPS[@]}"
box <<S
$UP
step opkg upgrade awgm
S
calls_are <<LIST
\$ opkg upgrade awgm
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
step opkg remove awgm
S
calls_are <<LIST
\$ opkg remove awgm
$BETA prerm remove (диск: $BETA, список: 9)
core stop
core cleanup
$BETA postrm remove (диск: -, список: нет)
  код 0
LIST
eq "остались данные" "$(ours)" "${KEPT%%$'\n'*}"
eq "opkg" "$(opkg_has)" "список: нет"
eq "каталоги" "$(dirs)" "opt/etc/awgm "

# prerm remove идёт раньше распаковки: удали cleanup устанавливаемый файл — пакета не останется. Его имя в
# эту минуту — в аргументах opkg, по ним cleanup его и оставляет.
IPK=/opt/tmp/awgm_$NEW.ipk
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

# Места нет и за вычетом прежнего пакета: он маленький, новый — 5 МБ.
begin preinst_refuses:space beta big2 "${DEPS[@]}"
box 33554432 <<S
$UP
snap before
step opkg upgrade awgm
snap after
rm /opt/fill
S
calls_are <<LIST
\$ opkg upgrade awgm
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
step opkg upgrade awgm
rm /opt/fill
S
calls_are <<LIST
\$ opkg upgrade awgm
$BETA prerm upgrade $NEW (диск: $BETA, список: 9)
core stop
$NEW preinst upgrade $BETA (диск: $BETA, список: 9)
$BETA postrm upgrade $NEW (диск: $BETA, список: 9)
$(started "$NEW")
LIST
left_is big2 "$KEPT"
eq "содержимое" "$(cd "$T/big2/data" && find . -type f ! -exec cmp -s {} "$R/{}" \; -print)" ""

# Отказ prerm в терминале панели: ничего не остановлено, но список файлов у opkg испорчен — в нём только
# то, чего нет в новой версии. По этому признаку cleanup удаляет файлы пакета сам (B21).
begin prerm_upgrade_fails beta new "${DEPS[@]}"
box <<S
$UP
$TERM_ON
step opkg upgrade awgm
S
calls_are <<LIST
\$ opkg upgrade awgm
$BETA prerm upgrade $NEW (диск: $BETA, список: 9)
  код 255
LIST
left_is beta "$KEPT"
eq "список opkg" "$(cat "$R/opt/lib/opkg/info/awgm.list")" /opt/share/awgm/ui/old.js
note "opkg: $(opkg_has)"
cp -a "$R" "$T/refused"
CASE=prerm_upgrade_fails:remove
box <<S
echo '$CLEAN_ALL' >/cleanup
step opkg remove awgm
S
calls_are <<LIST
\$ opkg remove awgm
$BETA prerm remove (диск: $BETA, список: 1)
core stop
core cleanup
$BETA postrm remove (диск: -, список: нет)
  код 0
LIST
eq "остались данные" "$(ours) $(dirs)" "${KEPT%%$'\n'*} opt/etc/awgm "
note "opkg: $(opkg_has)"
rm -rf "$R"
mv "$T/refused" "$R"
CASE=prerm_upgrade_fails:upgrade
box <<'S'
step opkg upgrade awgm
S
has "$GOT" "$(started "$NEW" | head -1)" "повтор обновления"
left_is new "$KEPT"
eq "opkg" "$(opkg_has)" "$NEW install user installed список: 9"

begin prerm_remove_fails beta "${DEPS[@]}"
box <<S
$UP
$TERM_ON
step opkg remove awgm
S
calls_are <<LIST
\$ opkg remove awgm
$BETA prerm remove (диск: $BETA, список: 9)
  код 255
LIST
left_is beta "$KEPT"
note "opkg: $(opkg_has)"

. "$ROOT/scripts/lib/opkg-2x.sh"
. "$ROOT/scripts/lib/opkg-broken.sh"
. "$ROOT/scripts/lib/opkg-install.sh"
. "$ROOT/scripts/lib/opkg-info.sh"
. "$ROOT/scripts/lib/opkg-self.sh"

begin missing_dependency beta ip-full
box <<'S'
step opkg update
step opkg install awgm
S
has "$OUT" 'cannot find dependency wireguard-tools' "причина"
eq "файлы" "$(ours)" ""
note "opkg: $(opkg_has)"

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
