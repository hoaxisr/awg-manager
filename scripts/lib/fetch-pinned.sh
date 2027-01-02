# Скачивание по закреплённой сумме: source.

# fetch_pinned <файл> <SHA256SUMS> <адрес каталога> — файл с суммой из списка; уже скачанный верный
# второй раз не качается. Отказ — код 1, строка в stderr, негодного файла не остаётся.
fetch_pinned() {
    local file="$1" name="${1##*/}" want got
    want="$(awk -v n="$name" '$2 == n {print $1}' "$2")"
    [[ "$want" =~ ^[0-9a-f]{64}$ ]] || { echo "ERROR: no sha256 for $name in $2" >&2; return 1; }
    if [[ -f "$file" && "$(_sha256 "$file")" == "$want" ]]; then return 0; fi
    mkdir -p "${file%/*}"
    rm -f "$file"
    # Узел бывает недоступен минуту-другую: выпуск из-за этого не срываем.
    curl -fsSL --connect-timeout 20 --retry 5 --retry-delay 10 --retry-all-errors -o "$file" "$3/$name" ||
        { rm -f "$file"; echo "ERROR: cannot download $3/$name and no valid copy in ${file%/*}" >&2; return 1; }
    got="$(_sha256 "$file")"
    [[ "$got" == "$want" ]] || { rm -f "$file"; echo "ERROR: $name: sha256 $got, want $want" >&2; return 1; }
}
_sha256() { sha256sum <"$1" | cut -d' ' -f1; }
