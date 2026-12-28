# 2.x (пакет awg-manager) и 3.0 на одном роутере (package-opkg.test.sh подключает как часть прогона): source.
stub_ipk "$P" awgmautolist 'awg-manager (>= 2.20.2)' opt/bin/awgmautolist

# Начало сценария: стоит и работает 2.x с данными.
UP2='step opkg update
step opkg install /repo/2x.ipk
mkdir -p /opt/etc/awg-manager/tunnels
echo "{\"port\": 2222}" >/opt/etc/awg-manager/settings.json
echo key >/opt/etc/awg-manager/tunnels/t.conf
: >"$CALLS"'
HAS2="$OLD install user installed список: 28"
still_2x() { # $1 = что было: те же файлы и данные, версия у opkg и работающий демон
    eq "$1: файлы и данные 2.x" "$(cat "$R/after")" "$(cat "$R/before")"
    eq "$1: opkg" "$(opkg_has awg-manager)" "$HAS2"
    has "$OUT" 'AWG Manager running (PID' "$1: 2.x работает"
}

# opkg отказывает до prerm: 2.x не останавливается. Мутация: убрать Conflicts → preinst 3.0 позван, красный.
begin over_2x 2x beta "${DEPS[@]}"
box <<S
$UP2
snap before
step opkg install awgm
snap after
step /opt/etc/init.d/S99awg-manager status
S
calls_are <<'LIST'
$ opkg install awgm
  код 255
$ /opt/etc/init.d/S99awg-manager status
  код 0
LIST
has "$OUT" 'The following packages conflict with awgm' "причина отказа"
still_2x "отказ"
eq "3.0 у opkg" "$(opkg_has)" "список: нет"

# Обе версии в одном источнике: обновление 2.x не предлагает 3.0. Мутация: прежнее имя пакета → красный.
begin upgrade_all_on_2x 2x beta "${DEPS[@]}"
box <<S
$UP2
snap before
step opkg upgrade
step opkg upgrade awg-manager
snap after
/opt/etc/init.d/S99awg-manager status
S
calls_are <<'LIST'
$ opkg upgrade
  код 0
$ opkg upgrade awg-manager
  код 0
LIST
still_2x "opkg upgrade"

# Порядок из отказа install.sh: awgmautolist, 2.x, потом 3.0. Каталог данных 2.x остаётся и не трогается.
# Мутация: postinst 3.0 чистит /opt/etc/awg-manager → красный.
begin remove_2x_then_3 2x beta awgmautolist "${DEPS[@]}"
box <<S
$UP2
opkg install awgmautolist
step opkg remove awg-manager
step opkg remove awgmautolist
step opkg remove awg-manager
snap before /opt/etc/awg-manager
step opkg install awgm
snap after /opt/etc/awg-manager
S
calls_are <<LIST
\$ opkg remove awg-manager
  код 255
\$ opkg remove awgmautolist
  код 0
\$ opkg remove awg-manager
$OLD prerm remove (диск: -, список: 28)
2.x остановлен
2.x --cleanup
  код 0
\$ opkg install awgm
$BETA preinst install (диск: -, список: нет)
$(started "$BETA")
LIST
eq "остатки 2.x" "$(cat "$R/after")" "$(cat "$R/before")"
left_is beta opt/etc/awg-manager/settings.json

# --force-depends снимает Conflicts, но общий файл /opt/sbin/awg opkg всё равно не отдаёт: код 255.
begin force_depends_over_2x 2x beta "${DEPS[@]}"
box <<S
$UP2
snap before
step opkg install --force-depends awgm
snap after
/opt/etc/init.d/S99awg-manager status
S
calls_are <<LIST
\$ opkg install --force-depends awgm
$BETA preinst install (диск: -, список: нет)
  код 255
LIST
has "$OUT" 'wants to install file /opt/sbin/awg' "причина отказа"
still_2x "отказ"

# 2.x о 3.0 не знает (у выпущенных пакетов Conflicts нет): держит тот же общий файл.
begin 2x_over_3 2x beta "${DEPS[@]}"
box <<S
$UP
snap before
step opkg install awg-manager
snap after
opkg list-installed >/installed
S
calls_are <<'LIST'
$ opkg install awg-manager
  код 255
LIST
has "$OUT" 'wants to install file /opt/sbin/awg' "причина отказа"
eq "файлы 3.0" "$(cat "$R/after")" "$(cat "$R/before")"
eq "opkg" "$(opkg_has)" "$BETA install user installed список: 9"
# По этому списку install.sh узнаёт 2.x.
! grep '^awg-manager ' "$R/installed" || fail "непоставленная 2.x — в list-installed"

# С --force-overwrite ставится и рядом, и работают обе версии. Здесь это только записывается.
forced() { # $1 = сценарий, $2 = начало, $3 = чем ставить второй, $4 = его пакет
    begin "$1" 2x beta "${DEPS[@]}"
    box <<S
$2
step opkg install $3 $4
/opt/etc/init.d/S99awg-manager status
/opt/etc/init.d/S99awgm status
step opkg remove $4
S
    note "$3: $(grep 'running (PID' <<<"$OUT" || true); $(grep -c '^core status' <<<"$GOT") × core status;" \
        "после opkg remove $4: /opt/sbin/awg — $([[ -e "$R/opt/sbin/awg" ]] && echo есть || echo нет)"
}
forced forced_3_over_2x "$UP2" '--force-depends --force-overwrite' awgm
forced forced_2x_over_3 "$UP" --force-overwrite awg-manager
