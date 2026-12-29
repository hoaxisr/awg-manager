# Как opkg печатает запись фида: source из package-opkg.test.sh. Образцы — те же, что разбирает модуль FIRC
# (awgm-mod-firc, b31_real_opkg_info_and_list): другой вид вывода — образец снять заново и свериться с разбором.
begin feed_record ip-full # индекс источника дальше заменяется образцом
SAMPLE="$ROOT/rust/crates/awgm-mod-firc/testdata/opkg"
gzip -c "$SAMPLE/Packages" >"$R/repo/Packages.gz"
box <<'S'
step opkg update
opkg info firc >/info
S
eq "opkg info" "$(cat "$R/info")" "$(cat "$SAMPLE/info")"
eq "список фида" "$(zcat "$R/opt/var/opkg-lists/box")" "$(cat "$SAMPLE/Packages")"
