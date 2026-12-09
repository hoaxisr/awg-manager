package fircmigrate

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/sys/iproute2"
)

// Cmd запускает команду роутера и возвращает её объединённый вывод.
type Cmd func(ctx context.Context, name string, args ...string) ([]byte, error)

// Следы прежнего рантайма awgm-route (спека п. 8). Перенесено из internal/firc
// (ext.go, legacy_keendns.go, foreign.go, runtime_package.go): тот пакет удалён
// вместе с рантаймом, уборка осталась здесь.
const (
	legacyExtHook       = "/opt/etc/ndm/netfilter.d/66-awgm-firc-ext.sh"
	legacyGuardHook     = "/opt/etc/ndm/netfilter.d/05-awgm-cutover-guard.sh"
	legacyOperationFile = "/opt/etc/awg-manager/firc-runtime-operation.json"
	legacyCacheDir      = "/opt/var/cache/awg-manager/firc-runtime"

	legacyFakeIPPref  = "48"
	legacyFakeIPTable = "3553"

	legacyCloudIpset        = "FEXT_CLOUD"
	legacyCloudStagingIpset = "FEXT_CLOUD_TMP"
	legacyKeenDNSChain      = "FEXT_" + legacyKeenDNSGroupID // группа прежнего KeenDNS

	legacyFircdLink = "/opt/bin/fircd" // у прежнего рантайма — ссылка, у пакета firc — сам бинарь
)

var (
	legacyFiles    = []string{legacyExtHook, legacyGuardHook, legacyOperationFile, legacyCacheDir}
	legacyBinaries = []string{"/opt/sbin/fircd", "/opt/sbin/tunvless"}
	ip6tablesPaths = []string{"/opt/sbin/ip6tables", "/usr/sbin/ip6tables", "/sbin/ip6tables"}
)

// isLegacyChain: цепочки FIRC_* (и FIRC_POOLREJECT тоже) принадлежат демону —
// их снимает fircd --purge, панель их не трогает (спека п. 8).
func isLegacyChain(name string) bool {
	switch name {
	case "AWGM_CUTOVER_GUARD", "AWGM_CUTOVER_GUARD_PRE", "AWGM_CUTOVER_GUARD_FWD":
		return true
	}
	return strings.HasPrefix(name, "FEXT_")
}

// isQUICReject — REJECT udp/443 -o tunvless+ из хука 66-awgm-firc-ext.sh.
func isQUICReject(f []string) bool {
	return (f[1] == "FORWARD" || f[1] == "OUTPUT") &&
		hasPair(f, "-o", "tunvless+") && hasPair(f, "--dport", "443") && hasPair(f, "-j", "REJECT")
}

func hasPair(f []string, k, v string) bool {
	for i := 0; i+1 < len(f); i++ {
		if f[i] == k && f[i+1] == v {
			return true
		}
	}
	return false
}

type iptTable struct {
	bin, table string
	refs       [][]string // правила вне наших цепочек, без "-A": цепочка и спецификация
	chains     []string
}

func (t iptTable) label() string { return filepath.Base(t.bin) + " -t " + t.table }

// parseIptables разбирает iptables -S одной таблицы, как cleanupExtNetfilterRules.
func parseIptables(out string) (refs [][]string, chains []string) {
	add := func(c string) {
		if isLegacyChain(c) && !slices.Contains(chains, c) {
			chains = append(chains, c)
		}
	}
	for line := range strings.Lines(out) {
		f := strings.Fields(line)
		if len(f) < 2 {
			continue
		}
		switch f[0] {
		case "-N":
			add(f[1])
		case "-A":
			if isLegacyChain(f[1]) {
				add(f[1])
				continue
			}
			ours := isQUICReject(f)
			for i := 2; i+1 < len(f); i++ {
				if (f[i] == "-j" || f[i] == "-g") && isLegacyChain(f[i+1]) {
					add(f[i+1])
					ours = true
				}
			}
			if ours {
				refs = append(refs, f[1:])
			}
		}
	}
	return refs, chains
}

// readIptables читает таблицы v4 и, если есть бинарь, v6. Отказы v4 — в errs.
// v6 — best-effort, как в прежнем рантайме (runBestEffortIP6Tables): его
// отказы — в warns; отсутствующая таблица (mangle v6 есть не на всех
// прошивках) и ядро без IPv6 не отказ вовсе.
func readIptables(ctx context.Context, run Cmd, root string) (tables []iptTable, errs, warns []error) {
	type src struct {
		bin    string
		tables []string
	}
	srcs := []src{{"iptables", []string{"filter", "nat", "mangle"}}}
	for _, p := range ip6tablesPaths {
		if _, err := os.Stat(filepath.Join(root, p)); err == nil {
			srcs = append(srcs, src{p, []string{"filter", "mangle"}})
			break
		}
	}
	for _, s := range srcs {
		for _, table := range s.tables {
			out, err := run(ctx, s.bin, "-w", "-t", table, "-S")
			if err != nil {
				// Ядро без IPv6 — тоже «таблицы нет»: уборка идёт на каждом
				// старте панели, предупреждать там не о чем.
				low := strings.ToLower(string(out))
				absent := errors.Is(err, exec.ErrNotFound) || strings.Contains(low, "table does not exist") ||
					strings.Contains(low, "address family not supported")
				switch {
				case s.bin == "iptables":
					errs = append(errs, cmdErr(s.bin+" -t "+table+" -S", out, err))
				case !absent:
					warns = append(warns, cmdErr(s.bin+" -t "+table+" -S", out, err))
				}
				continue
			}
			refs, chains := parseIptables(string(out))
			tables = append(tables, iptTable{s.bin, table, refs, chains})
		}
	}
	return tables, errs, warns
}

// readFakeIPRules возвращает строки ip rule "pref 48 … lookup 3553" (обе формы
// reconcileFakeIPOutputRoute) и маршруты таблицы 3553.
func readFakeIPRules(ctx context.Context, run Cmd) (rules, routes []string, errs []error) {
	out, err := run(ctx, iproute2.Path, "-4", "rule", "show")
	if err != nil {
		errs = append(errs, cmdErr("ip -4 rule show", out, err))
	}
	for line := range strings.Lines(string(out)) {
		f := strings.Fields(line)
		if len(f) > 2 && f[0] == legacyFakeIPPref+":" && hasPair(f, "lookup", legacyFakeIPTable) {
			rules = append(rules, strings.TrimSpace(line))
		}
	}
	out, err = run(ctx, iproute2.Path, "-4", "route", "show", "table", legacyFakeIPTable)
	if err != nil {
		errs = append(errs, cmdErr("ip -4 route show table "+legacyFakeIPTable, out, err))
	}
	for line := range strings.Lines(string(out)) {
		if l := strings.TrimSpace(line); l != "" {
			routes = append(routes, l)
		}
	}
	return rules, routes, errs
}

// readCloudIpsets — наборы прежнего KeenDNS. Без ipset на роутере наборов нет.
func readCloudIpsets(ctx context.Context, run Cmd) ([]string, error) {
	out, err := run(ctx, "ipset", "list", "-n")
	if errors.Is(err, exec.ErrNotFound) {
		return nil, nil
	}
	if err != nil {
		return nil, cmdErr("ipset list -n", out, err)
	}
	names := strings.Fields(string(out))
	var sets []string
	// TMP раньше основного — порядок прежнего рантайма.
	for _, n := range []string{legacyCloudStagingIpset, legacyCloudIpset} {
		if slices.Contains(names, n) {
			sets = append(sets, n)
		}
	}
	return sets, nil
}

// SweepLegacy снимает всё, что оставил прежний рантайм awgm-route (спека п. 8):
// хуки, цепочки FEXT_*/AWGM_CUTOVER_GUARD* с прыжками в них, REJECT
// udp/443 на tunvless+, ip rule и таблицу 3553, ipset FEXT_CLOUD*, файлы состояния.
// Идемпотентна: снимается только найденное, а исчезнувшее между чтением и
// снятием ошибкой не считается. Прочие отказы собираются, уборка идёт дальше.
// Отказы ip6tables — не ошибка, а строка в warn (см. readIptables).
func SweepLegacy(ctx context.Context, run Cmd, root string, warn func(string)) error {
	var errs []error
	// Хуки первыми: иначе NDMS между снятием правил и удалением файла вернёт прыжки.
	for _, p := range legacyFiles {
		if err := os.RemoveAll(filepath.Join(root, p)); err != nil {
			errs = append(errs, err)
		}
	}

	tables, readErrs, v6Warns := readIptables(ctx, run, root)
	errs = append(errs, readErrs...)
	for _, t := range tables {
		ipt := func(op string, args ...string) {
			full := append([]string{"-w", "-t", t.table, op}, args...)
			if out, err := run(ctx, t.bin, full...); err != nil && !isMissing(string(out), err) {
				err = cmdErr(t.bin+" "+strings.Join(full[1:], " "), out, err)
				if t.bin == "iptables" {
					errs = append(errs, err)
				} else {
					v6Warns = append(v6Warns, err)
				}
			}
		}
		for _, ref := range t.refs {
			ipt("-D", ref...)
		}
		// Сначала очистить все, чтобы снять ссылки между ними (FEXT_OUT → FEXT_<группа>).
		for _, c := range t.chains {
			ipt("-F", c)
		}
		for _, c := range t.chains {
			ipt("-X", c)
		}
	}

	rules, routes, ruleErrs := readFakeIPRules(ctx, run)
	errs = append(errs, ruleErrs...)
	for range rules {
		args := []string{"-4", "rule", "del", "pref", legacyFakeIPPref, "lookup", legacyFakeIPTable}
		if out, err := run(ctx, iproute2.Path, args...); err != nil && !isMissing(string(out), err) {
			errs = append(errs, cmdErr("ip "+strings.Join(args, " "), out, err))
		}
	}
	if len(routes) > 0 {
		args := []string{"-4", "route", "flush", "table", legacyFakeIPTable}
		if out, err := run(ctx, iproute2.Path, args...); err != nil {
			errs = append(errs, cmdErr("ip "+strings.Join(args, " "), out, err))
		}
	}

	// Наборы — после цепочек: занятый правилом набор ipset уничтожить не даст.
	sets, err := readCloudIpsets(ctx, run)
	if err != nil {
		errs = append(errs, err)
	}
	for _, s := range sets {
		if out, err := run(ctx, "ipset", "destroy", s); err != nil && !isMissing(string(out), err) {
			errs = append(errs, cmdErr("ipset destroy "+s, out, err))
		}
	}
	for _, w := range v6Warns {
		warn("правила IPv6 прежнего рантайма не сняты: " + w.Error())
	}
	return errors.Join(errs...)
}

// TeardownLegacyKeenDNS снимает прежний KeenDNS AWGM Route — цепочку mangle
// группы c100d001 и наборы FEXT_CLOUD* — теми же командами, что SweepLegacy, без
// остальной уборки. Наборы — после цепочки: занятый набор ipset уничтожить не даст.
// Отказ чтения цепочки, не означающий «её нет», прерывает уборку: наборы под
// цепочкой с неизвестным состоянием не трогаются.
func TeardownLegacyKeenDNS(ctx context.Context, run Cmd) error {
	const chain = legacyKeenDNSChain
	ipt := func(op string) ([]byte, error) { return run(ctx, "iptables", "-w", "-t", "mangle", op, chain) }
	var errs []error
	out, err := ipt("-S")
	switch {
	case err == nil:
		if out, err := ipt("-F"); err != nil && !isMissing(string(out), err) {
			errs = append(errs, cmdErr("iptables -t mangle -F "+chain, out, err))
		}
		// Прыжок из FEXT_OUT не даст удалить пустую цепочку; её снимет SweepLegacy.
		_, _ = ipt("-X")
	case !isMissing(string(out), err):
		return cmdErr("iptables -t mangle -S "+chain, out, err)
	}
	sets, err := readCloudIpsets(ctx, run)
	if err != nil {
		errs = append(errs, err)
	}
	for _, s := range sets {
		if out, err := run(ctx, "ipset", "destroy", s); err != nil && !isMissing(string(out), err) {
			errs = append(errs, cmdErr("ipset destroy "+s, out, err))
		}
	}
	return errors.Join(errs...)
}

// LegacyLeft перечисляет следы прежнего рантайма; пустой ответ — роутер чист.
// Отказ чтения тоже попадает в список: неизвестное состояние — не чистое.
// Бинари awgm-route снимает opkg remove, здесь они только называются.
func LegacyLeft(ctx context.Context, run Cmd, root string) []string {
	var left []string
	for _, p := range append(slices.Clone(legacyFiles), legacyBinaries...) {
		if _, err := os.Lstat(filepath.Join(root, p)); err == nil {
			left = append(left, p)
		}
	}
	if st, err := os.Lstat(filepath.Join(root, legacyFircdLink)); err == nil && st.Mode()&os.ModeSymlink != 0 {
		left = append(left, legacyFircdLink)
	}

	// Здесь v6 — как v4: неизвестное состояние — не чистое.
	tables, errs, v6Errs := readIptables(ctx, run, root)
	errs = append(errs, v6Errs...)
	for _, t := range tables {
		for _, c := range t.chains {
			left = append(left, t.label()+": "+c)
		}
		for _, ref := range t.refs {
			left = append(left, t.label()+": -A "+strings.Join(ref, " "))
		}
	}
	rules, routes, ruleErrs := readFakeIPRules(ctx, run)
	errs = append(errs, ruleErrs...)
	for _, r := range rules {
		left = append(left, "ip rule: "+r)
	}
	for _, r := range routes {
		left = append(left, "ip route table "+legacyFakeIPTable+": "+r)
	}
	sets, err := readCloudIpsets(ctx, run)
	if err != nil {
		errs = append(errs, err)
	}
	for _, s := range sets {
		left = append(left, "ipset "+s)
	}
	for _, e := range errs {
		left = append(left, "unreadable: "+e.Error())
	}
	return left
}

// isMissing — «такого нет»: правило, цепочка, ip rule или набор уже сняты.
// По isMissingIptablesRuleError и isMissingIpsetError из internal/firc: блокировка,
// нехватка прав и exit status 4 (ресурс занят) «такого нет» не означают никогда.
func isMissing(out string, err error) bool {
	s := strings.ToLower(out)
	if strings.Contains(s, "lock") || strings.Contains(s, "permission") || strings.Contains(s, "denied") ||
		strings.Contains(s, "resource temporarily unavailable") ||
		(err != nil && strings.Contains(err.Error(), "exit status 4")) {
		return false
	}
	for _, m := range []string{
		"no chain/target/match", "does a matching rule exist", "bad rule",
		"does not exist", "no such file or directory", "no such set",
	} {
		if strings.Contains(s, m) {
			return true
		}
	}
	return false
}

func cmdErr(what string, out []byte, err error) error {
	return fmt.Errorf("%s: %w (%s)", what, err, strings.TrimSpace(string(out)))
}
