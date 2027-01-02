#!/usr/bin/env bash
# Проверка package-release.sh и verify-release.sh на репозитории-заготовке: настоящие манифесты и
# awgm-devkit, подставные ELF. Нужны GNU tar, zstd, jq, readelf и собранный awgm-devkit:
#   cargo build --manifest-path rust/Cargo.toml -p awgm-devkit
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEVKIT="$ROOT/rust/target/debug/awgm-devkit"
. "$ROOT/scripts/lib/assert.sh"
. "$ROOT/scripts/lib/fake-elf.sh"
[[ -x "$DEVKIT" ]] || { echo "нет $DEVKIT: cargo build --manifest-path rust/Cargo.toml -p awgm-devkit" >&2; exit 1; }
mkdir -p "$HOME/.cache"
T="$(mktemp -d "$HOME/.cache/awgm-assets-test.XXXXXX")"
trap 'rm -rf "$T"' EXIT
export HOME="$T/home" LC_ALL=C AWGM_VERSION='3.0.0~beta1'
R="$T/repo" LOG="$T/log"
read -ra MODS <<<"$(sed -n 's/^MODS=(\(.*\))$/\1/p' "$ROOT/scripts/build-rust.sh")"
MODS=("${MODS[@]#awgm-mod-}")
(( ${#MODS[@]} )) || { echo "нет MODS в build-rust.sh" >&2; exit 1; }

mkdir -p "$R/scripts/lib" "$R/prebuilt/bin" "$R/prebuilt/kmod" "$R/rust" "$T/qemu"
cp "$ROOT/scripts/"{package-release.sh,verify-release.sh,pack-modules.sh,build-ipk.sh,ipk-pack.sh,version.sh,rust-dev-gate.sh,rust-size-gate.sh} "$R/scripts/"
cp "$ROOT/scripts/lib/"{elf.sh,ipk-tree.sh,release-names.sh,verify-archives.sh} "$R/scripts/lib/"
cp -r "$ROOT/entware" "$R/"
cp "$ROOT/rust/external.json" "$R/rust/"
echo notes >"$R/CHANGELOG.md"
for a in mipsel mips aarch64; do
    printf '#!/bin/sh\necho "$AWGM_VERSION"\n' >"$T/qemu/qemu-$a-static"
    b="$T/rust/$a"
    mkdir -p "$b/bin"
    for f in awgm-core awgm-fetch bin/awgm-warpscout bin/shoes "${MODS[@]/#/awgm-mod-}"; do fake_elf "$a" "$b/$f"; done
    # Тяжёлый движок: у shoes будет и облегчённый архив.
    head -c 1100000 /dev/zero >>"$b/bin/shoes"
    mkdir -p "$b/licenses/shoes"
    echo MIT >"$b/licenses/shoes/LICENSE"
    fake_elf "$a" "$R/prebuilt/kmod/amneziawg-$a.ko"
    printf "$([[ $a == mips ]] && echo '\0\x01' || echo '\x01\0')" |
        dd of="$R/prebuilt/kmod/amneziawg-$a.ko" bs=1 seek=16 conv=notrunc status=none
done
chmod 755 "$T/qemu"/*
export PATH="$T/qemu:$PATH"
fake_elf mipsel "$R/prebuilt/bin/awg-mipsle"
fake_elf mips "$R/prebuilt/bin/awg-mips"
fake_elf aarch64 "$R/prebuilt/bin/awg-arm64"
for m in "${MODS[@]}"; do
    mkdir -p "$R/rust/crates/awgm-mod-$m"
    cp "$ROOT/rust/crates/awgm-mod-$m/manifest.json" "$R/rust/crates/awgm-mod-$m/"
    # Модуль без страниц (ui.routes пуст) упаковывается без ui/ — как в настоящей сборке.
    [[ "$(jq '.ui.routes | length' "$R/rust/crates/awgm-mod-$m/manifest.json")" != 0 ]] || continue
    mkdir -p "$R/frontend/build-modules/$m/ui"
    echo page >"$R/frontend/build-modules/$m/ui/index.js"
done
mkdir -p "$R/frontend/build"
echo page >"$R/frontend/build/index.html.gz"

package() { bash "$R/scripts/package-release.sh" --rust "$T/rust" --out "$1" --devkit "$DEVKIT" >"$LOG" 2>&1; }
D="$T/dist"
package "$D" || { cat "$LOG" >&2; fail "сборка вложений"; exit 1; }

# Ровно эти имена: по ним сервер забирает выпуск. Мутации: `~` в имени IPK; манифесты во вложениях → красный.
eq "вложения" "$(ls "$D" | tr '\n' ' ')" "$(printf '%s\n' CHANGELOG.md SHA256SUMS VERSION \
    awgm_3.0.0-beta1_{mipsel-3.4,mips-3.4,aarch64-3.10}-kn.ipk \
    catalog-{mipsel,mips,aarch64}.json \
    shoes.light-{mipsel,mips,aarch64}.tar.zst \
    "${MODS[@]/%/-mipsel.tar.zst}" "${MODS[@]/%/-mips.tar.zst}" "${MODS[@]/%/-aarch64.tar.zst}" | sort | tr '\n' ' ')"
eq "адрес архива" "$(jq -r '.modules[0].archives.mips.url' "$D/catalog-mips.json")" \
    "https://repo.hoaxisr.ru/modules/3.0.0~beta1/mips/${MODS[0]}-mips.tar.zst"
# В IPK — тот же каталог, что и во вложении.
mkdir "$T/x"
tar -xzf "$D/awgm_3.0.0-beta1_mips-3.4-kn.ipk" -C "$T/x"
tar -xzf "$T/x/data.tar.gz" -C "$T/x"
cmp "$T/x/opt/lib/awgm/catalog.json" "$D/catalog-mips.json" || fail "в IPK другой catalog.json"

# Сверка: порча любого вложения — отказ. Мутации: снять сверку sha256, размера, списка файлов,
# SHA256SUMS по очереди → красный.
refused() { # $1 = имя, $2 = образец отказа, дальше — порча копии в $T/v
    local what="$1" want="$2"
    shift 2
    rm -rf "$T/v"
    cp -r "$D" "$T/v"
    (cd "$T/v" && "$@")
    if bash "$R/scripts/verify-release.sh" "$T/v" "$AWGM_VERSION" >"$LOG" 2>&1; then fail "$what: принято"; fi
    grep -q -- "$want" "$LOG" || fail "$what: нет '$want' в: $(cat "$LOG")"
}
resum() { sha256sum -- $(ls | grep -vx SHA256SUMS) >"$T/sums" && cp "$T/sums" SHA256SUMS; }
# Байт заменяется своей инверсией: постоянное значение могло уже стоять в архиве.
flip() {
    local byte
    byte=$(od -An -tu1 -j20 -N1 "$1")
    printf "\\x$(printf %02x $((byte ^ 255)))" | dd of="$1" bs=1 seek=20 conv=notrunc status=none
    resum
}
refused "байт архива" 'shoes-mips.tar.zst: sha256 differs' flip shoes-mips.tar.zst
grow() { echo x >>"$1"; resum; }
refused "размер" 'firc-mipsel.tar.zst: size differs' grow firc-mipsel.tar.zst
refused "нет архива" 'no file terminal-aarch64.tar.zst' bash -c 'rm terminal-aarch64.tar.zst'
extra() { echo x >"$1"; resum; }
refused "лишний файл" 'files differ.*hello-mips' extra hello-mips.tar.zst
refused "имя с ~" 'files differ' extra 'awgm_3.0.0~beta1_mips-3.4-kn.ipk'
refused "нет IPK" 'files differ.*aarch64-3.10' bash -c 'rm *aarch64-3.10-kn.ipk'
refused "IPK после суммы" 'SHA256SUMS differs' bash -c 'echo x >>*mips-3.4-kn.ipk'
refused "не в SHA256SUMS" 'does not name every file' sed -i '/CHANGELOG/d' SHA256SUMS
edit() { jq "$1" catalog-mips.json >"$T/c" && cp "$T/c" catalog-mips.json; resum; }
refused "версия каталога" 'catalog-mips.json: version 3.0.0' edit '.version = "3.0.0"'
refused "адрес другой версии" "catalog-mips.json: ${MODS[0]}" edit '.modules[0].archives.mips.url |= sub("beta1"; "beta2")'

# Облегчённый архив и его `reuse` — ровно полный. Мутации: снять по очереди сверку лишнего, недостающего, размеров и
# прав → красный.
refused "байт облегчённого" 'shoes.light-mips.tar.zst: sha256 differs' flip shoes.light-mips.tar.zst
refused "нет облегчённого" 'no file shoes.light-aarch64.tar.zst' bash -c 'rm shoes.light-aarch64.tar.zst'
L='(.modules[] | select(.name == "shoes").archives.mips.light)'
refused "адрес облегчённого" 'catalog-mips.json: shoes' edit "$L.url |= sub(\"light\"; \"lite\")"
refused "сумма движка" 'its reuse is not shoes-mips.tar.zst' edit "$L.reuse[\"bin/shoes\"] |= (.[1:] + .[:1])"
refused "не всё пропущенное названо" 'its reuse is not shoes-mips.tar.zst' edit "del($L.reuse[\"licenses/LICENSE\"])"
refused "названо лишнее" 'its reuse is not shoes-mips.tar.zst' edit "$L.reuse[\"licenses/x\"] = $L.sha256"
refused "размер распакованного" 'unpackedSize differs' edit "$L.unpackedSize += 1"
# Архив $1 (mips) после правки его дерева командой $3…; каталог — под новый архив. $2 — его место в каталоге.
repack() {
    local file="$1" at="$2"
    shift 2
    rm -rf "$T/tree"
    mkdir "$T/tree"
    tar --zstd -xpf "$file" -C "$T/tree"
    (cd "$T/tree" && "$@")
    tar -C "$T/tree" -cf - . | zstd -q >"$T/new.zst"
    cp "$T/new.zst" "$file"
    edit "(.modules[] | select(.name == \"shoes\").archives.mips$at) |= (.size = $(stat -c %s "$file") | .sha256 = \"$(sha256sum <"$file" | cut -d' ' -f1)\")"
}
refused "другой файл в облегчённом" 'files differ from shoes-mips.tar.zst' repack shoes.light-mips.tar.zst .light sed -i s/page/pace/ ui/index.js
refused "права в облегчённом" 'files differ from shoes-mips.tar.zst' repack shoes.light-mips.tar.zst .light chmod 644 awgm-mod-shoes
refused "права движка" 'shoes-mips.tar.zst: executables' repack shoes-mips.tar.zst '' chmod 644 bin/shoes
if bash "$R/scripts/verify-release.sh" "$D" 3.0.0 >"$LOG" 2>&1; then fail "чужая версия принята"; fi

# Существующий каталог не дополняется.
if package "$D"; then fail "повтор в тот же --out принят"; fi
has "$(cat "$LOG")" "$D already exists" "повтор в тот же --out"
# Архитектура с другим набором модулей — отказ. Мутация: не сравнивать наборы → красный.
rm "$T/rust/mips/awgm-mod-terminal"
if package "$T/d2"; then fail "неполный набор модулей принят"; fi
all="${MODS[*]}" # terminal — последний по алфавиту
has "$(cat "$LOG")" "mips: modules '${all% terminal}'" "набор модулей"

[[ "$BAD" == 0 ]] && echo "package-release: ok"
