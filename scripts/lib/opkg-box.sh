# Запуск скрипта внутри корня opkg-root.sh: source. Настоящие /, /opt и сеть машины внутри не видны.

# opkg_box_ready — есть чем изолировать и чем исполнять mipsel; отказ — с тем, чего не хватает.
opkg_box_ready() {
    local fmt=/proc/sys/fs/binfmt_misc/qemu-mipsel
    command -v bwrap >/dev/null || { echo "ERROR: нет bwrap (пакет bubblewrap)" >&2; return 1; }
    # F: интерпретатор открыт при регистрации, внутри корня его нет.
    grep -qs '^flags:.*F' "$fmt" || { echo "ERROR: нет $fmt с флагом F (пакет qemu-user-static или qemu-user-binfmt)" >&2; return 1; }
    bwrap --unshare-all --ro-bind / / true ||
        { echo "ERROR: bwrap не создал пространство имён; Ubuntu: sysctl kernel.apparmor_restrict_unprivileged_userns=0" >&2; return 1; }
}

# opkg_box <корень> <скрипт от корня> [размер /opt в байтах] — код скрипта. Вызовы пишутся в
# <корень>/calls. С размером /opt — отдельная tmpfs; итог возвращается в <корень>/opt.
opkg_box() {
    local r="$1" args=() cmd=(/bin/sh "/$2")
    [[ -f "$r/.awgm-opkg-root" ]] || { echo "ERROR: $r — не корень opkg-root.sh" >&2; return 1; }
    if [[ -n "${3:-}" ]]; then
        args=(--size "$3" --tmpfs /opt --bind "$r/opt" /seed)
        cat >"$r/small.sh" <<'SH'
/seed/lib/ld.so.1 --library-path /seed/lib /seed/bin/busybox cp -a /seed/. /opt/
/bin/sh "$1"
rc=$?
rm -rf /seed/*
/bin/cp -a /opt/. /seed/
exit $rc
SH
        # Пока /opt пуст, busybox и его библиотеки есть только в /seed.
        cmd=(/seed/lib/ld.so.1 --library-path /seed/lib /seed/bin/busybox sh /small.sh "/$2")
    fi
    bwrap --unshare-all --die-with-parent --new-session --uid 0 --gid 0 \
        --clearenv --setenv PATH /bin:/opt/bin:/opt/sbin --setenv CALLS /calls \
        --bind "$r" / --proc /proc --dev /dev --tmpfs /tmp --tmpfs /var/run "${args[@]}" \
        "${cmd[@]}" </dev/null
}
