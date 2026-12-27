# Подставные ELF для тестов упаковки: source. fake_elf <mipsel|mips|aarch64> <файл> [dynamic]
# Только заголовок (и PT_INTERP у dynamic) — ровно то, что читают стражи scripts/lib/elf.sh.
fake_elf() {
    local class=1 data=1 machine=8 w=4 i
    case "$1" in
        mipsel) ;;
        mips) data=2 ;;
        aarch64) class=2 machine=183 w=8 ;;
    esac
    _n() { # $1 = байт, $2 = значение
        local s='' b
        for ((i = 0; i < $1; i++)); do
            printf -v b '\\x%02x' $((($2 >> (8 * i)) & 255))
            if ((data == 1)); then s+="$b"; else s="$b$s"; fi
        done
        printf "$s"
    }
    local ehsize=$((40 + 3 * w)) phsize=$((8 + 6 * w)) phnum=0
    [[ "${3:-}" != dynamic ]] || phnum=1
    {
        printf '\x7fELF'; _n 1 $class; _n 1 $data; _n 1 1; _n 9 0
        _n 2 2; _n 2 $machine; _n 4 1; _n $w 0; _n $w $((phnum * ehsize)); _n $w 0; _n 4 0
        _n 2 $ehsize; _n 2 $phsize; _n 2 $phnum; _n 6 0
        if ((phnum)); then
            _n 4 3 # PT_INTERP
            ((class == 1)) || _n 4 4
            _n $w $((ehsize + phsize)); _n $w 0; _n $w 0; _n $w 2; _n $w 2
            ((class == 2)) || _n 4 4
            _n $w 1
            printf 'x\0'
        fi
    } >"$2"
}
