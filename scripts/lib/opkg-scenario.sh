# Сценарии пакета под opkg: source после assert, ipk-tree, opkg-box, opkg-repo. Нужны T (рабочий каталог)
# и PKG (testdata/pkg); корень-образец — $T/base, корень сценария — R.
OLD=2.22.2 BETA='3.0.0~beta1' NEW=3.0.0
R="$T/r" P="$T/ipk"
mkdir -p "$P"

# Первой строкой в каждый скрипт пакета — запись вызова: версия, скрипт, аргументы opkg; дальше — что
# в эту минуту на диске: ядро какой версии (build-mark заготовки — это она) и сколько строк в списке
# файлов пакета у opkg.
traced() { # $1 = каталог control, $2 = версия, $3 = пакет
    local s now='диск: $(cat /opt/lib/awgm/build-mark 2>/dev/null || echo -), список: $(wc -l 2>/dev/null </opt/lib/opkg/info/'"$3"'.list || echo нет)'
    for s in "$1"/{preinst,postinst,prerm,postrm}; do
        [[ ! -e "$s" ]] || sed -i "1a echo \"$2 ${s##*/} \$* ($now)\" >>\"\$CALLS\"" "$s"
    done
}
pack3() { # $1 = версия, $2 = имя, $3 = файл ui, $4 = его размер; каталог дерева остаётся в $T/$2
    local in="$T/in" t="$T/$2"
    rm -rf "$in"
    mkdir -p "$in/ui"
    sed "s/@VERSION@/$1/" "$PKG/awgm-core" >"$in/awgm-core"
    echo fetch >"$in/awgm-fetch"
    echo awg >"$in/awg"
    echo ko >"$in/amneziawg-KN-1810.ko"
    echo page >"$in/ui/index.html.gz"
    head -c "${4:-3}" /dev/urandom >"$in/ui/$3"
    ipk_tree "$t/data" "$t/control" mipsel-3.4 "$1" "$in" "$in/awg" "$in/ui" "$in/amneziawg-KN-1810.ko"
    printf %s "$1" >"$t/data/opt/lib/awgm/build-mark" # версия для трассы: в настоящем пакете файла нет
    traced "$t/control" "$1" awgm
    repack "$2"
}
repack() { bash "$ROOT/scripts/ipk-pack.sh" "$T/$1/data" "$T/$1/control" "$P/${2:-$1}.ipk"; } # $2 = имя, если другое
leaves() { # $1 = preinst, $2 = после какой строки, $3 — сколько КиБ оставить на /opt; /freed отключает
    sed -i "$2a [ -e /freed ] || dd if=/dev/zero of=/opt/fill bs=1024 count=\$((\$(df -kP /opt | awk 'NR == 2 { print \$4 }') - $3)) 2>/dev/null" "$1"
}
pack2() {
    local t="$T/2x" mode f
    mkdir -p "$t/control"
    while read -r mode f; do
        mkdir -p "$t/data/${f%/*}"
        case "$mode" in
            '->'*) ln -s "${mode#->}" "$t/data/$f" ;;
            *) echo "$f" >"$t/data/$f"; chmod "$mode" "$t/data/$f" ;;
        esac
    done <"$PKG/2.x/files"
    cp "$PKG/2.x/awg-manager" "$t/data/opt/bin/"
    cp --no-preserve=mode "$PKG/2.x/S99awg-manager" "$t/data/opt/etc/init.d/"
    cp "$PKG/2.x"/{control,postinst,prerm} "$t/control/"
    chmod 755 "$t/control"/p*
    traced "$t/control" "$OLD" awg-manager
    repack 2x
}

DEPS=(ip-full wireguard-tools iptables conntrack ipset)

# begin <сценарий> <пакеты…> — чистый корень; пакеты лежат в /repo и в индексе источника.
begin() {
    local p
    CASE="$1"
    shift
    rm -rf "$R"
    cp -a "$T/base" "$R"
    for p; do cp "$P/$p.ipk" "$R/repo/"; done
    opkg_index "$R/repo"
}
# box [размер /opt] <<СКРИПТ — выполнить в корне. Вызовы скриптов и заглушек и коды `step` — GOT, вывод — OUT.
box() {
    { cat <<'SH'; cat; } >"$R/steps"
step() { # команда с записью кода
    echo "\$ $*" >>"$CALLS"
    "$@"
    echo "  код $?" >>"$CALLS"
}
# snap <имя> [каталоги] — снимок файлов (имена, права, время, содержимое) в /<имя>.
snap() {
    local to="$1"
    shift
    [ $# != 0 ] || set -- /opt/bin /opt/sbin /opt/etc
    tar -cf - "$@" 2>/dev/null | sha256sum >"/$to"
}
SH
    : >"$R/calls"
    OUT="$(opkg_box "$R" steps "$@" 2>&1)" || fail "скрипт: код $?: $OUT"
    GOT="$(grep -v '^TZ=' "$R/calls" || true)"
    printf '\n== %s\n%s\n' "$CASE" "$GOT"
}

calls_are() { # stdin — ожидаемая запись вызовов
    local want
    want="$(cat)"
    [[ "$GOT" == "$want" ]] || fail "вызовы:"$'\n'"$(diff <(echo "$want") <(echo "$GOT") || true)"$'\n'"$OUT"
}
opkg_has() { # [пакет] — что opkg думает о нём: версия, состояние, строк в списке файлов
    local pkg="${1:-awgm}" n=нет
    local info="$R/opt/lib/opkg/info/$pkg.list"
    [[ ! -f "$info" ]] || n="$(grep -c . "$info" || true)"
    echo "$(awk -v RS= -v p="^Package: $pkg\n" '$0 ~ p' "$R/opt/lib/opkg/status" 2>/dev/null |
        sed -n 's/^Version: //p; s/^Status: //p' | tr '\n' ' ')список: $n"
}
files() { (cd "$1" && shift && find "$@" ! -type d 2>/dev/null | sort) || true; } # $1 = от чего, дальше пути
ours() { # файлы под /opt корня, которых нет в образце; учёт самого opkg не в счёт
    files "$R" opt | grep -v '^opt/\(lib/opkg\|var/opkg-lists\)/' | grep -vxFf <(files "$T/base" opt) || true
}
dirs() { (cd "$R" && find opt/{lib,share,etc}/awgm -type d 2>/dev/null | sort | tr '\n' ' ') || true; }
note() { echo "запись: $*"; }
