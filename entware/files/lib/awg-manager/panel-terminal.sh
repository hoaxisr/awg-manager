# Подключают prerm и S99awg-manager: операция, запущенная из терминала панели,
# остановила бы панель, а с ней — терминал и саму себя.

# awgm_refuses_panel_terminal — 0 и отказ в stderr, если скрипт запущен из терминала панели.
awgm_refuses_panel_terminal() {
    awgm_from_panel_terminal /proc $$ || return 1
    echo "Команда запущена из терминала панели и оборвёт сама себя. Выполните по SSH." >&2
}

# awgm_from_panel_terminal <proc-root> <pid> — 0, если процесс запущен из терминала
# панели. Родитель лидера сеанса — модуль терминала; не он — поднимаемся от него же
# к следующему сеансу: mc, script и sudo заводят внутри терминала свой.
awgm_from_panel_terminal() {
    local proc="$1" pid="$2" step=0 stat
    while [ "$step" -lt 64 ]; do
        step=$((step + 1))
        # После последней `)` (в имени процесса бывают и скобки, и пробелы):
        # состояние, родитель, группа, сеанс.
        { read -r stat < "$proc/$pid/stat"; } 2>/dev/null || return 1
        set -- ${stat##*)}
        [ "${4:-0}" -gt 0 ] || return 1
        { read -r stat < "$proc/$4/stat"; } 2>/dev/null || return 1
        set -- ${stat##*)}
        pid="${2:-0}"
        [ "$pid" -gt 1 ] || return 1
        # Бинарь обновлённого модуля ядро показывает с ` (deleted)` на конце.
        case "$(readlink "$proc/$pid/exe" 2>/dev/null)" in
            */awgm-mod-terminal*) return 0 ;;
        esac
    done
    return 1
}
