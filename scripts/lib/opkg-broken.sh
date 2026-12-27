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
sed -i '$d' "$T/new/control/preinst"
cat >>"$T/new/control/preinst" <<'S'
[ -e /freed ] || dd if=/dev/zero of=/opt/etc/чужое bs=1024 count=$(($(df -kP /opt | awk 'NR == 2 { print $4 }') - 128)) 2>/dev/null
S
repack new full

begin interrupted:enospc-clean full "${DEPS[@]}"
box 12582912 <<'S'
opkg update
opkg install ip-full wireguard-tools
opkg list-installed >/before
step opkg install awg-manager
: >/freed
rm /opt/etc/чужое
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
rm /opt/etc/чужое
cp /opt/bin/awgm-core /cut
: >"\$CALLS.start"
CALLS="\$CALLS.start" step /opt/etc/init.d/S99awg-manager start
step opkg upgrade awg-manager
S
eq "S99 на обрезанном ядре" "$(cut -d' ' -f1-5 "$R/calls.start")" "\$ /opt/etc/init.d/S99awg-manager start
logger -t awgm-core -p daemon.err
  код 1"
note "ядро: $(stat -c %s "$R/cut") байт из $(stat -c %s "$ROOT/prebuilt/bin/awg-mipsle"); opkg: $(opkg_has)"
