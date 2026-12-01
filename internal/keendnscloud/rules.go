// Package keendnscloud пускает облачный трафик самого роутера (KeenDNS в
// облачном режиме, приложение, RMM, обновления) через выбранный интерфейс.
// Работает на уровне ядра и не зависит от sing-box и AWGM Route: новые
// соединения роутера к адресам облака метятся, метка ведёт в свою таблицу с
// маршрутом через выход, а NAT подставляет адрес выхода. Лёг выход — маршрута
// в таблице нет, правило пропускается, и трафик идёт основным каналом.
package keendnscloud

import (
	"fmt"
	"strings"
)

const (
	// Mark — бит 31: его не трогают fircd (0x40ff0000), NDMS (0x0ffffxxx) и sing-box.
	Mark      = 0x80000000
	markMatch = "0x80000000/0x80000000"
	markMask  = "0x80000000"

	Table    = "1095"
	Priority = "1095"

	SetName     = "AWGM_KDNS"
	stagingSet  = "AWGM_KDNS_TMP"
	mangleChain = "AWGM_KDNS"
	natChain    = "AWGM_KDNS_NAT"
)

type rule struct {
	table, chain string
	args         []string
}

// rules — правила модуля для выхода iface; общие для применения и хука ndm.
func rules(iface string) []rule {
	return []rule{
		{"mangle", mangleChain, []string{"-m", "connmark", "--mark", markMatch, "-j", "MARK", "--set-xmark", markMatch}},
		{"mangle", mangleChain, []string{"-m", "mark", "--mark", markMatch, "-j", "RETURN"}},
		// Только новые: уже идущие потоки без NAT в туннель не попадают (F968).
		{"mangle", mangleChain, []string{"-m", "conntrack", "--ctstate", "NEW", "-m", "set", "--match-set", SetName, "dst", "-j", "MARK", "--set-xmark", markMatch}},
		{"mangle", mangleChain, []string{"-m", "mark", "--mark", markMatch, "-j", "CONNMARK", "--save-mark", "--nfmask", markMask, "--ctmask", markMask}},
		{"nat", natChain, []string{"-o", iface, "-m", "mark", "--mark", markMatch, "-j", "MASQUERADE"}},
	}
}

// jumps — переходы из базовых цепочек в цепочки модуля.
var jumps = []rule{
	{"mangle", "OUTPUT", []string{"-j", mangleChain}},
	{"nat", "POSTROUTING", []string{"-j", natChain}},
}

// hookScript восстанавливает правила после того, как ndm перестроил netfilter.
func hookScript(iface string) string {
	var b strings.Builder
	b.WriteString("#!/bin/sh\n# AWG Manager: KeenDNS Cloud через выбранный туннель.\n")
	b.WriteString("[ \"$type\" = \"ip6tables\" ] && exit 0\n")
	b.WriteString("IPT=/opt/sbin/iptables\n[ -x \"$IPT\" ] || IPT=iptables\n")
	// До запуска панели набора ещё нет: правило с -m set не встало бы, а без
	// него цепочка вышла бы неполной. Панель поставит всё сама.
	fmt.Fprintf(&b, "/opt/sbin/ipset -n list %s >/dev/null 2>&1 || exit 0\n", SetName)
	b.WriteString("case \"$table\" in\n")
	for _, table := range []string{"mangle", "nat"} {
		fmt.Fprintf(&b, "%s)\n", table)
		for _, j := range jumps {
			if j.table != table {
				continue
			}
			chain := j.args[1]
			fmt.Fprintf(&b, "  \"$IPT\" -w -t %s -N %s 2>/dev/null\n  \"$IPT\" -w -t %s -F %s\n", table, chain, table, chain)
			for _, r := range rules(iface) {
				if r.table == table && r.chain == chain {
					fmt.Fprintf(&b, "  \"$IPT\" -w -t %s -A %s %s\n", table, chain, strings.Join(r.args, " "))
				}
			}
			fmt.Fprintf(&b, "  \"$IPT\" -w -t %s -C %s -j %s 2>/dev/null || \"$IPT\" -w -t %s -I %s 1 -j %s\n", table, j.chain, chain, table, j.chain, chain)
		}
		b.WriteString("  ;;\n")
	}
	b.WriteString("esac\nexit 0\n")
	return b.String()
}
