#!/bin/sh
# AWG Manager 3.0 (бета) — установщик для роутеров Keenetic с Entware.
#
# Запуск: wget -qO- http://repo.hoaxisr.ru/beta/install.sh | sh
# Добавляет репозиторий бет http://repo.hoaxisr.ru/beta и делает
# `opkg update && opkg install awgm`. Повторный запуск — обновление.
# Ядро запускает и адрес панели печатает postinst пакета.

set -e

PKG="awgm"
ENTWARE_REPO="http://repo.hoaxisr.ru/beta"
OPKG_CONF="/opt/etc/opkg/$PKG.conf"

info()  { printf "\033[1;32m[+]\033[0m %s\n" "$1"; }
warn()  { printf "\033[1;33m[!]\033[0m %s\n" "$1"; }
error() { printf "\033[1;31m[-]\033[0m %s\n" "$1"; exit 1; }

# Версия установленного пакета $1; не стоит — пусто.
installed() { opkg list-installed 2>/dev/null | awk -v p="$1" '$1 == p { print $3 }'; }

# Поверх 2.x opkg пакет не поставит (Conflicts), но отказ — до любых изменений и с порядком действий.
refuse_2x() {
    opkg list-installed >/dev/null 2>&1 || error "opkg не ответил. Это роутер Keenetic с Entware? Не идёт ли другая установка?"
    OLD=$(installed awg-manager)
    [ -n "$OLD" ] || return 0
    # С ним opkg не даст удалить awg-manager.
    AUTOLIST=$(installed awgmautolist)
    error "Стоит awg-manager $OLD, поверх него AWG Manager 3.0 не ставится. Ничего не изменено.
    Ничего не переносится, а удаление awg-manager стирает его туннели, сервер вместе с клиентами,
    DNS-маршруты, маршруты устройств и политики доступа. По порядку:
      скачайте .conf туннелей и клиентов сервера в панели;${AUTOLIST:+
      opkg remove awgmautolist}
      opkg remove awg-manager
      запустите установщик снова."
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
    REPO_LINE="src/gz $PKG ${ENTWARE_REPO}/${REPO_ARCH}"

    if [ -f "$OPKG_CONF" ] && grep -qF "$REPO_LINE" "$OPKG_CONF" 2>/dev/null; then
        return
    fi

    mkdir -p /opt/etc/opkg
    echo "$REPO_LINE" > "$OPKG_CONF"
    # Индекс прежнего репозитория: не скачайся новый, opkg поставил бы версию из него.
    rm -f "/opt/var/opkg-lists/$PKG"
    info "Репозиторий добавлен: ${ENTWARE_REPO}/${REPO_ARCH}"
}

# --- Установить / обновить пакет через opkg ---
install_package() {
    BEFORE=$(installed "$PKG")

    info "Обновляю индекс пакетов (opkg update)..."
    if ! opkg update >/dev/null 2>&1; then
        warn "opkg update вернул ошибку — продолжаем, возможно другой репозиторий недоступен"
    fi

    info "opkg install $PKG"
    opkg install "$PKG" || error "Не удалось установить пакет. См. вывод opkg выше."

    AFTER=$(installed "$PKG")
    # opkg выходит с 0 и на оборванной распаковке. Ядро в пакете последнее: его версия
    # сходится, только когда на диске всё.
    { [ -n "$AFTER" ] && [ "$(/opt/bin/awgm-core --version 2>/dev/null)" = "$AFTER" ]; } || error "$PKG установлен не полностью. Проверьте место на /opt и поставьте заново:
    opkg install --force-reinstall $PKG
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
install_package
