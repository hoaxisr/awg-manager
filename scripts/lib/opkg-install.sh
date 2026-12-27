# install.sh под opkg (package-opkg.test.sh подключает после opkg-broken.sh: нужен пакет panel): source.
# Репозиторий скрипта внутри корня недоступен — пакет берётся из /repo.
CONF=opt/etc/opkg/awg_manager.conf STABLE='src/gz hoaxisr http://repo.hoaxisr.ru/mipsel-k3.4'
# Архитектуру с суффиксом _kn добавляет opkg.conf роутера.
KN="echo 'arch mipsel-3.4_kn 200' >>/opt/etc/opkg.conf
mkdir -p /opt/etc/opkg"
installer() { # как begin, и скрипт в /repo
    begin "$@"
    cp "$ROOT/scripts/install.sh" "$R/repo/"
}

installer install_sh:clean beta "${DEPS[@]}"
box <<S
$KN
echo '$STABLE' >/$CONF
echo stale >/opt/var/opkg-lists/hoaxisr
step sh /repo/install.sh
[ -e /opt/var/opkg-lists/hoaxisr ] && echo "индекс 2.x остался" >>"\$CALLS"
step sh /repo/install.sh
S
calls_are <<LIST
\$ sh /repo/install.sh
$BETA preinst install (диск: -, список: нет)
$(started "$BETA")
\$ sh /repo/install.sh
  код 0
LIST
eq "репозиторий" "$(cat "$R/$CONF")" 'src/gz hoaxisr http://repo.hoaxisr.ru/beta/mipsel-k3.4'
has "$OUT" 'вывод status' "вывод postinst"
has "$OUT" "Установлено: $BETA" "итог"
has "$OUT" "Версия не изменилась: $BETA" "повторный запуск"

installer install_sh:over_2x 2x beta "${DEPS[@]}"
box <<S
$UP2
$KN
echo '$STABLE' >/$CONF
snap before
step sh /repo/install.sh
snap after
S
calls_are <<LIST
\$ sh /repo/install.sh
  код 1
LIST
has "$OUT" 'Стоит awg-manager 2.x' "причина отказа"
eq "репозиторий 2.x" "$(cat "$R/$CONF")" "$STABLE"
eq "файлы 2.x" "$(cat "$R/after")" "$(cat "$R/before")"

installer install_sh:incomplete panel "${DEPS[@]}"
box 33554432 <<S
$KN
step sh /repo/install.sh
rm /opt/fill
S
has "$GOT" '  код 1' "код"
has "$OUT" 'awg-manager установлен не полностью' "причина"
! grep -q 'Установлено:' <<<"$OUT" || fail "оборванная установка названа удачной: $OUT"

# Версия у opkg есть, а на диске другое ядро: повторный запуск не называет это удачей.
installer install_sh:stale_core beta "${DEPS[@]}"
box <<S
$UP
$KN
sed -i 's/$BETA/old/' /opt/bin/awgm-core
step sh /repo/install.sh
S
has "$GOT" '  код 1' "код"
has "$OUT" 'awg-manager установлен не полностью' "причина"
