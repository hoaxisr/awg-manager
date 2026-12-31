# Обновление из панели (B32) под opkg: source из package-opkg.test.sh. Сценарий установки запущен из файла прежнего
# ядра; opkg снимают посреди распаковки. От этих ответов зависят `awgm-core self-update` и признак `incomplete`.
pack3 "$NEW" cut cut.js 40000000

# Файл прежнего ядра открыт, как у идущего процесса: opkg кладёт новый рядом, а не пишет поверх.
begin self_update:running_core beta new "${DEPS[@]}"
box <<S
$UP
exec 8</opt/bin/awgm-core
step opkg install /repo/new.ipk
cat <&8 >/held
S
calls_are <<LIST
\$ opkg install /repo/new.ipk
$BETA prerm upgrade $NEW (диск: $BETA, список: 9)
core stop
$NEW preinst upgrade $BETA (диск: $BETA, список: 9)
$BETA postrm upgrade $NEW (диск: $BETA, список: 9)
$(started "$NEW")
LIST
cmp "$R/held" "$T/beta/data/opt/bin/awgm-core" || fail "прежний файл изменился под работающим ядром"
cmp "$R/opt/bin/awgm-core" "$T/new/data/opt/bin/awgm-core" || fail "нового ядра нет на месте"

# info <когда> — версия в awgm.control и у ядра на диске.
INFO='info() { echo "$1: control $(sed -n "s/^Version: //p" /opt/lib/opkg/info/awgm.control), ядро $(/opt/bin/awgm-core --version)" >>"$CALLS"; }'
# Остановка посреди файла панели: ядро в архиве последним, до него не дошло.
cut_opkg() { # $1 = сигнал
    begin "self_update:$1" beta cut "${DEPS[@]}"
    box <<S
$UP
$INFO
info до
opkg install /repo/cut.ipk &
p=\$!
while [ ! -s /opt/share/awgm/ui/cut.js ] && kill -0 \$p; do :; done
kill -STOP \$p
info посреди
step opkg install /repo/cut.ipk
kill -$1 \$p
kill -CONT \$p
wait \$p
echo "opkg: \$?" >>"\$CALLS"
info после
step opkg install /repo/cut.ipk
info повтор
S
    has "$OUT" 'Could not lock' "второй opkg"
    BEGUN="до: control $BETA, ядро $BETA
$BETA prerm upgrade $NEW (диск: $BETA, список: 9)
core stop
$NEW preinst upgrade $BETA (диск: $BETA, список: 9)
$BETA postrm upgrade $NEW (диск: $BETA, список: 9)
посреди: control $NEW, ядро $BETA
\$ opkg install /repo/cut.ipk
  код 255"
}

# Пропало питание или SIGKILL: ядро прежнее, awgm.control уже новый — `incomplete`. Установка того же файла чинит.
cut_opkg KILL
calls_are <<LIST
$BEGUN
opkg: 137
после: control $NEW, ядро $BETA
\$ opkg install /repo/cut.ipk
$NEW prerm upgrade $NEW (диск: $NEW, список: нет)
core stop
$NEW preinst upgrade $BETA (диск: $NEW, список: нет)
$NEW postrm upgrade $NEW (диск: $NEW, список: нет)
$(started "$NEW")
повтор: control $NEW, ядро $NEW
LIST

# SIGINT по сроку: распаковка доходит до конца, а postinst не зовётся — ядро остаётся не запущенным.
cut_opkg INT
calls_are <<LIST
$BEGUN
opkg: 130
после: control $NEW, ядро $NEW
\$ opkg install /repo/cut.ipk
$(started "$NEW")
повтор: control $NEW, ядро $NEW
LIST

# Отказ prerm или preinst версию в awgm.control не меняет: целой прежней версии `incomplete` не приписан.
sed -i '1a exit 1' "$T/new/control/preinst"
repack new refused
begin self_update:refused beta new refused "${DEPS[@]}"
box <<S
$UP
$INFO
(
    $TERM_ON
    step opkg install /repo/new.ipk
)
info prerm
step opkg install /repo/refused.ipk
info preinst
S
calls_are <<LIST
\$ opkg install /repo/new.ipk
$BETA prerm upgrade $NEW (диск: $BETA, список: 9)
  код 255
prerm: control $BETA, ядро $BETA
\$ opkg install /repo/refused.ipk
$BETA prerm upgrade $NEW (диск: $BETA, список: 1)
core stop
  код 255
preinst: control $BETA, ядро $BETA
LIST
