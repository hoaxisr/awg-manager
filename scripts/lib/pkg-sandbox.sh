# Копии скриптов пакета для прогона на машине разработчика и в CI: настоящие /opt и пояс
# машины им недоступны — все пути уведены под корень.

# pkg_sandbox <корень> — preinst, postinst, prerm, postrm → <корень>/ctl, S99 и проверка терминала →
# на свои места под <корень>/opt. df и logger зовутся из <корень>/stubs по полному пути:
# busybox sh мимо PATH запускает свои апплеты.
pkg_sandbox() {
    local r="$1" src f dst
    src="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../entware" && pwd)"
    mkdir -p "$r/ctl" "$r/stubs" "$r/opt/etc/init.d" "$r/opt/lib/awg-manager"
    for f in control/preinst control/postinst control/prerm control/postrm files/etc/init.d/S99awg-manager \
        files/lib/awg-manager/panel-terminal.sh; do
        case "$f" in
            control/*) dst="$r/ctl/${f##*/}" ;;
            *) dst="$r/opt/${f#files/}" ;;
        esac
        sed -e "s|/opt\b|$r/opt|g" -e "s|/var/TZ\b|$r/var/TZ|g" -e "s|\([^a-z]\)/etc/TZ\b|\1$r/etc/TZ|g" \
            -e "s|\bdf -|$r/stubs/df -|g" -e "s|\blogger -|$r/stubs/logger -|g" "$src/$f" >"$dst"
        chmod 755 "$dst"
        # Оставшийся путь в настоящий /opt — не запускать.
        if sed "s|$r/opt||g" "$dst" | grep -q '/opt\b'; then
            echo "pkg_sandbox: в $f остался настоящий /opt" >&2
            return 1
        fi
    done
}

# pkg_shells — оболочки прогона в SHELLS; в CI обязаны быть все (busybox — оболочка роутера).
pkg_shells() {
    SHELLS=(sh)
    local s
    for s in dash "busybox sh"; do
        if command -v "${s%% *}" >/dev/null; then
            SHELLS+=("$s")
        elif [[ -n "${CI:-}" ]]; then
            echo "FAIL: в CI нет ${s%% *}" >&2
            return 1
        fi
    done
}
