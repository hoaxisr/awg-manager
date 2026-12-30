# `iptables` with one table: `nat` has its rules as -S shows them, `calls` every call. A line that `nat-refuse`
# matches is refused, and noted in `refused`. A rule that leads to a port nobody listens on is noted as `deaf`.
D=$(dirname "$0")
T="$D/nat"
no() { echo "iptables: $1" >&2; exit 1; }
has() { grep -qxF -e "$1" "$T"; }
chain() { has "-N $1" || no "No chain/target/match by that name."; }
put() { cat > "$T.new"; mv "$T.new" "$T"; }
# bound <file of /proc/net> <state>
bound() { grep -qi "^ *[0-9]*: [0-9A-F]*:$PORT [0-9A-F:]* $2 " "/proc/net/$1"; }
[ "$1 $2 $3" = "-w -t nat" ] || { echo "$*" >> "$D/calls"; echo "not for nat" >&2; exit 2; }
shift 3
echo "$*" >> "$D/calls"
touch "$T"
[ -f "$D/nat-refuse" ] && echo "$*" | grep -q -e "$(cat "$D/nat-refuse")" && echo "$*" >> "$D/refused" && no "refused by the test"
# What happens right before the next -I, -F and so on, once.
[ -f "$D/during$1" ] && mv "$D/during$1" "$D/happened" && . "$D/happened"
op=$1
shift
case $op in
-S) [ $# = 0 ] && exec cat "$T"; echo "-P $1 ACCEPT"; grep -e "^-A $1 " "$T"; exit 0 ;;
-N) has "-N $1" && no "Chain already exists."; echo "-N $1" >> "$T" ;;
-A) chain "$1"
	case "$*" in *--to-destination*)
		for PORT; do :; done
		PORT=$(printf %04X "${PORT##*:}")
		bound udp 07 && bound tcp 0A || echo "deaf $*" >> "$D/calls" ;;
	esac
	echo "-A $*" >> "$T" ;;
-I) chain "$4"; { echo "-A $1 $3 $4"; cat "$T"; } | put ;;
-C) has "-A $*" || no "Bad rule (does a matching rule exist in that chain?)." ;;
-D) has "-A $*" || no "Bad rule (does a matching rule exist in that chain?)."
	awk -v rule="-A $*" '$0 == rule && !gone { gone = 1; next } { print }' "$T" | put ;;
-F) chain "$1"; grep -v -e "^-A $1 " "$T" | put ;;
-X) chain "$1"
	grep -q -e " -j $1\$" "$T" && no "Too many links."
	grep -q -e "^-A $1 " "$T" && no "Directory not empty."
	grep -vxF -e "-N $1" "$T" | put ;;
*) no "$op?" ;;
esac
exit 0
