# Проверки ELF для стражей сборки (package.md B39): source. Отказ — код 1 и строка в stderr.

# elf_check <файл> <mipsel|mips|aarch64|x86_64>: разрядность, порядок байт и e_machine — правила
# установщика (`is_elf`, awgm-core/src/module/disk.rs).
elf_check() {
    local ident machine head
    case "$2" in
        mipsel) ident=7f454c460101 machine=0800 ;;
        mips) ident=7f454c460102 machine=0008 ;;
        aarch64) ident=7f454c460201 machine=b700 ;;
        x86_64) ident=7f454c460201 machine=3e00 ;;
        *) echo "ERROR: unknown arch $2" >&2; return 1 ;;
    esac
    [[ -f "$1" ]] || { echo "ERROR: no $1" >&2; return 1; }
    head="$(od -An -v -tx1 -N20 -- "$1" | tr -d ' \n')"
    [[ "$head" == "$ident"* && "${head:36}" == "$machine" ]] || { echo "ERROR: $1: not an ELF for $2" >&2; return 1; }
}

# elf_static <файл>: без PT_INTERP. Нет readelf или он не разобрал файл — тоже отказ.
elf_static() {
    local out
    out="$(LC_ALL=C readelf -lW -- "$1" 2>&1)" || { echo "ERROR: $1: readelf failed: $out" >&2; return 1; }
    ! grep -q '^ *INTERP ' <<<"$out" || { echo "ERROR: $1: dynamic binary (PT_INTERP), must be static" >&2; return 1; }
}

# elf_ko_check <файл> <арх>: модуль ядра — ELF этой архитектуры, e_type ET_REL.
elf_ko_check() {
    elf_check "$1" "$2" || return 1
    local type rel=0100
    [[ "$2" != mips ]] || rel=0001
    type="$(od -An -v -tx1 -j16 -N2 -- "$1" | tr -d ' \n')"
    [[ "$type" == "$rel" ]] || { echo "ERROR: $1: not a kernel module (e_type $type)" >&2; return 1; }
}
