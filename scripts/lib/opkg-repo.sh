# Пакеты и индекс источника для проверок opkg: source.

# stub_ipk <каталог> <имя> [Depends] [файл внутри] — пакет-пустышка версии 1.0.
stub_ipk() {
    local w depends=''
    w="$(mktemp -d "$HOME/.cache/awgm-stub-ipk.XXXXXX")"
    mkdir -p "$w/data" "$w/control"
    [[ -z "${4:-}" ]] || install -D /dev/null "$w/data/$4"
    # Пустого `Depends:` быть не должно: разбирая его, opkg падает с SIGSEGV.
    [[ -z "${3:-}" ]] || depends="Depends: $3"$'\n'
    printf 'Package: %s\nVersion: 1.0\n%sArchitecture: mipsel-3.4\nDescription: stub\n' "$2" "$depends" \
        >"$w/control/control"
    bash "$(dirname "${BASH_SOURCE[0]}")/../ipk-pack.sh" "$w/data" "$w/control" "$1/$2.ipk"
    rm -rf "$w"
}

# opkg_index <каталог> — Packages.gz из control каждого IPK.
opkg_index() {
    local f
    for f in "$1"/*.ipk; do
        tar -xzOf "$f" ./control.tar.gz | tar -xzO control
        printf 'Filename: %s\nSize: %s\nSHA256sum: %s\n\n' \
            "${f##*/}" "$(stat -c %s "$f")" "$(sha256sum <"$f" | cut -d' ' -f1)"
    done | gzip >"$1/Packages.gz"
}
