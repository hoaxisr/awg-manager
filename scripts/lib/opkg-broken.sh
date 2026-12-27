# Оборванная установка под opkg (package-opkg.test.sh подключает как часть прогона): source.
# Код opkg и его учёт здесь только записываются, требования — к скриптам пакета. Ядро — настоящий
# статический ELF: обрезанный, он не запускается.
cp "$ROOT/prebuilt/bin/awg-mipsle" "$T/new/data/opt/bin/awgm-core"
repack new elf
half() { truncate -s "$(($(stat -c %s "$1") / 2))" "$1"; }

# Недокачанный пакет opkg узнаёт по индексу и по разбору — до единого скрипта.
begin interrupted:download beta elf "${DEPS[@]}"
half "$R/repo/elf.ipk"
box <<S
$UP
step opkg upgrade awg-manager
step opkg install /repo/elf.ipk
S
eq "скриптов и ядра не звали" "$(grep -v '^\$\|^  код' <<<"$GOT" || true)" ""
eq "opkg" "$(opkg_has)" "$BETA install user installed список: 9"
left_is beta "$KEPT"

# Цел пакет, но не data.tar.gz внутри: S99 до диска не дошёл, повторять нечем.
unpacked_partly() { has "$OUT" 'opkg install --force-reinstall awg-manager' "совет"; has "$GOT" 'logger -t awgm-core' "syslog"; }
begin interrupted:data beta "${DEPS[@]}"
mkdir "$T/w"
tar -xzf "$P/elf.ipk" -C "$T/w"
half "$T/w/data.tar.gz"
tar -czf "$R/repo/elf.ipk" -C "$T/w" ./debian-binary ./data.tar.gz ./control.tar.gz
box <<S
$UP
step opkg install /repo/elf.ipk
S
unpacked_partly
note "opkg: $(opkg_has); на диске:" $(ours)

# Место кончилось уже после проверки в preinst: на распаковку осталось 128 КиБ.
leaves "$T/new/control/preinst" "$(($(wc -l <"$T/new/control/preinst") - 1))" 128
repack new full

begin interrupted:enospc-clean full "${DEPS[@]}"
box 12582912 <<'S'
opkg update
opkg install ip-full wireguard-tools
opkg list-installed >/before
step opkg install awg-manager
: >/freed
rm /opt/fill
opkg list-installed >/installed
step opkg install --force-reinstall awg-manager
S
unpacked_partly
note "opkg помнит пакетов: до $(wc -l <"$R/before"), после обрыва $(wc -l <"$R/installed")"
left_is new

# Поверх 3.0 прежний S99 цел: обрезанное ядро он не запускает и пишет об этом в syslog (B15).
begin interrupted:enospc-upgrade beta full "${DEPS[@]}"
box 12582912 <<S
$UP
step opkg upgrade awg-manager
: >/freed
rm /opt/fill
cp /opt/bin/awgm-core /cut
: >"\$CALLS.start"
CALLS="\$CALLS.start" step /opt/etc/init.d/S99awg-manager start
step opkg upgrade awg-manager
S
eq "S99 на обрезанном ядре" "$(cut -d' ' -f1-5 "$R/calls.start")" "\$ /opt/etc/init.d/S99awg-manager start
logger -t awgm-core -p daemon.err
  код 1"
has "$GOT" "logger -t awgm-core -p daemon.err install incomplete: /opt/bin/awgm-core --version is '', package is $NEW" "syslog postinst"
note "ядро: $(stat -c %s "$R/cut") байт из $(stat -c %s "$ROOT/prebuilt/bin/awg-mipsle"); opkg: $(opkg_has)"

# Не поместился файл панели: до ядра, последнего в архиве, распаковка не дошла. У opkg новая версия,
# на диске — прежнее ядро, его не запускаем.
pack3 "$NEW" panel big.js 5000000
leaves "$T/panel/control/preinst" "$(($(wc -l <"$T/panel/control/preinst") - 1))" 128
repack panel
begin interrupted:enospc-panel beta panel "${DEPS[@]}"
box 33554432 <<S
$UP
step opkg upgrade awg-manager
rm /opt/fill
S
calls_are <<LIST
\$ opkg upgrade awg-manager
$BETA prerm upgrade $NEW (диск: $BETA, список: 9)
core stop
$NEW preinst upgrade $BETA (диск: $BETA, список: 9)
$BETA postrm upgrade $NEW (диск: $BETA, список: 9)
$NEW postinst configure (диск: $NEW, список: 0)
logger -t awgm-core -p daemon.err install incomplete: /opt/bin/awgm-core --version is '$BETA', package is $NEW
  код 0
LIST
unpacked_partly
note "opkg: $(opkg_has)"
