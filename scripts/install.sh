#!/bin/sh
# AWG Manager 3.0 (бета) — установщик для роутеров Keenetic с Entware.
#
# Запуск: wget -qO- http://repo.hoaxisr.ru/beta/install.sh | sh
# Добавляет репозиторий бет http://repo.hoaxisr.ru/beta и делает
# `opkg update && opkg install awg-manager`. Повторный запуск — обновление.
# Ядро запускает и адрес панели печатает postinst пакета.

set -e

ENTWARE_REPO="http://repo.hoaxisr.ru/beta"
OPKG_CONF="/opt/etc/opkg/awg_manager.conf"

info()  { printf "\033[1;32m[+]\033[0m %s\n" "$1"; }
warn()  { printf "\033[1;33m[!]\033[0m %s\n" "$1"; }
error() { printf "\033[1;31m[-]\033[0m %s\n" "$1"; exit 1; }

# Поверх 2.x пакет не ставится (preinst). Отказ — до любых изменений: иначе репозиторий
# работающей 2.x остался бы заменён на бету.
refuse_2x() {
    [ ! -e /opt/bin/awg-manager ] || error "Стоит awg-manager 2.x, обновиться с него бета 3.0 не умеет. Ничего не изменено.
    Поставить можно только начисто: скопируйте /opt/etc/awg-manager, выполните
    opkg remove awg-manager (туннели 2.x и их записи удалятся) и запустите установщик снова."
}

# --- Определение архитектуры (нужно только для имени arch-директории репо) ---
detect_arch() {
    info "Определяю архитектуру..."
    ARCH=$(opkg print-architecture 2>/dev/null | grep '_kn' | awk '{print $2}' | sed 's/_kn.*//')
    [ -z "$ARCH" ] && error "Не удалось определить архитектуру. Это роутер Keenetic с Entware?"

    case "$ARCH" in
        mipsel-3.4|mips-3.4|aarch64-3.10) ;;
        *) error "Неподдерживаемая архитектура: $ARCH" ;;
    esac

    # aarch64-3.10 → aarch64-k3.10
    REPO_ARCH=$(echo "$ARCH" | sed 's/-\([0-9]\)/-k\1/')
    info "Архитектура: $ARCH (repo: $REPO_ARCH)"
}

# --- Добавить opkg репозиторий ---
add_repo() {
    REPO_LINE="src/gz hoaxisr ${ENTWARE_REPO}/${REPO_ARCH}"

    if [ -f "$OPKG_CONF" ] && grep -qF "$REPO_LINE" "$OPKG_CONF" 2>/dev/null; then
        return
    fi

    mkdir -p /opt/etc/opkg
    echo "$REPO_LINE" > "$OPKG_CONF"
    # Индекс прежнего репозитория: не скачайся новый, opkg поставил бы версию из него.
    rm -f /opt/var/opkg-lists/hoaxisr
    info "Репозиторий добавлен: ${ENTWARE_REPO}/${REPO_ARCH}"
}

# --- Установить / обновить пакет через opkg ---
install_awg_manager() {
    BEFORE=$(opkg list-installed 2>/dev/null | awk '/^awg-manager /{print $3}')

    info "Обновляю индекс пакетов (opkg update)..."
    if ! opkg update >/dev/null 2>&1; then
        warn "opkg update вернул ошибку — продолжаем, возможно другой репозиторий недоступен"
    fi

    info "opkg install awg-manager"
    opkg install awg-manager || error "Не удалось установить пакет. См. вывод opkg выше."

    AFTER=$(opkg list-installed 2>/dev/null | awk '/^awg-manager /{print $3}')
    # opkg выходит с 0 и на оборванной распаковке. Ядро в пакете последнее: его версия
    # сходится, только когда на диске всё.
    { [ -n "$AFTER" ] && [ "$(/opt/bin/awgm-core --version 2>/dev/null)" = "$AFTER" ]; } || error "awg-manager установлен не полностью. Проверьте место на /opt и поставьте заново:
    opkg install --force-reinstall awg-manager
    Компоненты придётся установить заново, настройки сохранятся."

    if [ -z "$BEFORE" ]; then
        info "Установлено: $AFTER"
    elif [ "$BEFORE" = "$AFTER" ]; then
        info "Версия не изменилась: $AFTER (уже актуальна, или opkg отказался от downgrade)"
    else
        info "Обновлено: $BEFORE → $AFTER"
    fi
}

# --- Main ---
refuse_2x
detect_arch
add_repo
install_awg_manager
