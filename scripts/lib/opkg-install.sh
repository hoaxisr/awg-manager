# install.sh под opkg (package-opkg.test.sh подключает после opkg-broken.sh: нужен пакет panel): source.
# Репозиторий скрипта внутри корня недоступен — пакет берётся из /repo.
CONF=opt/etc/opkg/awgm.conf OURS='src/gz awgm http://repo.hoaxisr.ru/beta/mipsel-k3.4'
CONF2=opt/etc/opkg/awg_manager.conf STABLE2='src/gz hoaxisr http://repo.hoaxisr.ru/mipsel-k3.4'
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
echo 'src/gz awgm http://repo.hoaxisr.ru/old' >/$CONF
echo stale >/opt/var/opkg-lists/awgm
# От удалённой 2.x остались настройки и источник: 2.x это не считается, источник не трогается.
mkdir -p /opt/etc/awg-manager
echo {} >/opt/etc/awg-manager/settings.json
echo '$STABLE2' >/$CONF2
step sh /repo/install.sh
[ -e /opt/var/opkg-lists/awgm ] && echo "прежний индекс остался" >>"\$CALLS"
step sh /repo/install.sh
S
calls_are <<LIST
\$ sh /repo/install.sh
$BETA preinst install (диск: -, список: нет)
$(started "$BETA")
\$ sh /repo/install.sh
  код 0
LIST
eq "репозиторий" "$(cat "$R/$CONF")" "$OURS"
eq "репозиторий 2.x" "$(cat "$R/$CONF2")" "$STABLE2"
has "$OUT" 'вывод status' "вывод postinst"
has "$OUT" "Установлено: $BETA" "итог"
has "$OUT" "Версия не изменилась: $BETA" "повторный запуск"

# Отказ до любых изменений: 2.x работает, источник бет не появился. awgmautolist в совете — только если стоит.
installer install_sh:over_2x 2x beta awgmautolist "${DEPS[@]}"
box <<S
$UP2
$KN
echo '$STABLE2' >/$CONF2
snap before
step sh /repo/install.sh
snap after
echo ---
opkg install awgmautolist
step sh /repo/install.sh
/opt/etc/init.d/S99awg-manager status
S
calls_are <<LIST
\$ sh /repo/install.sh
  код 1
\$ sh /repo/install.sh
  код 1
LIST
has "$OUT" "Стоит awg-manager $OLD" "причина отказа"
has "$OUT" 'скачайте .conf туннелей' "совет"
has "$OUT" 'сервер вместе с клиентами' "что сотрёт удаление"
has "$OUT" 'opkg remove awg-manager' "совет"
eq "совет про awgmautolist" "$(sed '/^---$/,$d' <<<"$OUT" | grep -c 'opkg remove awgmautolist' || true) $(sed '1,/^---$/d' <<<"$OUT" | grep -c 'opkg remove awgmautolist')" "0 1"
still_2x "отказ"

# opkg занят другой установкой — не «2.x не стоит».
installer install_sh:opkg_silent 2x beta "${DEPS[@]}"
box <<S
$UP2
$KN
snap before
mkdir /fake
printf '#!/bin/sh\nexit 255\n' >/fake/opkg
chmod 755 /fake/opkg
PATH=/fake:\$PATH step sh /repo/install.sh
snap after
S
has "$GOT" '  код 1' "код"
has "$OUT" 'opkg не ответил' "причина отказа"
eq "файлы" "$(cat "$R/after")" "$(cat "$R/before")"

installer install_sh:incomplete panel "${DEPS[@]}"
box 33554432 <<S
$KN
step sh /repo/install.sh
rm /opt/fill
S
has "$GOT" '  код 1' "код"
has "$OUT" 'awgm установлен не полностью' "причина"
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
has "$OUT" 'awgm установлен не полностью' "причина"
