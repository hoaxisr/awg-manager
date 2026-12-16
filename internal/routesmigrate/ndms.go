package routesmigrate

import (
	"context"
	"errors"
	"fmt"
	"net"
	"regexp"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/sys/exec"
)

// NDMSRemover — боевой NDMS: снос объектов правил прежнего рантайма. Снимается
// только то, что есть в свежем чтении роутера: снос отсутствующего — E в
// журнале ndm.
//
// removedAny при ошибке. DNS: любая ошибка команды сноса считается снявшей
// объекты — NDMS применяет пакет поэлементно, при обрыве ответа исход
// неизвестен, а отказ до отправки отсюда от обрыва не отличить. Маршруты:
// снятым считается элемент без ошибки или с command.ErrRouteOutcomeUnknown;
// отказ роутера по элементу и command.ErrRouteNotSent — не снят. Ошибочное
// «сняли» оставляет группу firc рядом с остатком правила NDMS (отчёт велит
// снять остаток вручную); ошибочное «не сняли» удалило бы группу при
// частично снятом правиле — часть трафика не шла бы никуда.
type NDMSRemover struct {
	q *query.Queries
	c *command.Commands

	ifaceExists func(name string) bool
	ipRouteDel  func(ctx context.Context, cidr, dev string) error
}

// NewNDMSRemover собирает снос на общих запросах и командах NDMS демона.
func NewNDMSRemover(q *query.Queries, c *command.Commands) *NDMSRemover {
	return &NDMSRemover{
		q: q, c: c,
		ifaceExists: func(name string) bool { _, err := net.InterfaceByName(name); return err == nil },
		ipRouteDel:  ipRouteDel,
	}
}

// RemoveDNSList снимает строки dns-proxy route групп <slug>_pN, затем сами
// группы (строка ссылается на группу — сначала строки, как в
// dnsroute.applyDiff).
func (r *NDMSRemover) RemoveDNSList(ctx context.Context, slug string) (bool, error) {
	// До чтения: sc-вид держит снесённые строки до сохранения, и снос по
	// нему ушёл бы повторно (F568, как в dnsroute.reconcile).
	if err := r.c.DNSRoutes.FlushPendingSave(ctx); err != nil {
		return false, fmt.Errorf("сохранение конфигурации перед чтением dns-proxy route: %w", err)
	}
	routes, err := r.q.DNSProxy.Fetch(ctx)
	if errors.Is(err, query.ErrNotSupportedOnOS4) {
		return false, nil // на OS4 прежний рантайм объектов DNS не создавал
	}
	if err != nil {
		return false, fmt.Errorf("чтение dns-proxy route: %w", err)
	}
	groups, err := r.q.ObjectGroups.Fetch(ctx)
	if err != nil {
		return false, fmt.Errorf("чтение object-group fqdn: %w", err)
	}
	own := regexp.MustCompile(`^` + regexp.QuoteMeta(slug) + `_p[0-9]+$`)
	var refs []command.DNSRouteRef
	for _, rt := range routes {
		if own.MatchString(rt.Group) {
			refs = append(refs, command.DNSRouteRef{Group: rt.Group, Interface: rt.Interface})
		}
	}
	var names []string
	for _, g := range groups {
		if own.MatchString(g.Name) {
			names = append(names, g.Name)
		}
	}
	if len(refs) > 0 {
		if err := r.c.DNSRoutes.DeleteRoutes(ctx, refs); err != nil {
			return true, fmt.Errorf("снос dns-proxy route: %w", err)
		}
	}
	if len(names) > 0 {
		if err := r.c.ObjectGroups.DeleteGroups(ctx, names); err != nil {
			return true, fmt.Errorf("снос object-group %s: %w", strings.Join(names, ", "), err)
		}
	}
	return len(refs)+len(names) > 0, nil
}

// RemoveStaticList снимает маршруты подсетей на ndmsName. Интерфейс NDMS —
// записи из свежего /show/rc/ip/route с той же сетью; интерфейса нет в NDMS,
// но он есть в ядре (OS4) — ip route del; нет нигде — маршруты ушли вместе с
// ним.
func (r *NDMSRemover) RemoveStaticList(ctx context.Context, ndmsName string, subnets []string) (bool, error) {
	confirmed, err := r.q.Interfaces.ConfirmEach(ctx, []string{ndmsName})
	if err != nil {
		return false, fmt.Errorf("список интерфейсов NDMS: %w", err)
	}
	iface, ok := confirmed[ndmsName]
	if !ok {
		if !r.ifaceExists(ndmsName) {
			return false, nil
		}
		return r.removeKernelRoutes(ctx, ndmsName, subnets)
	}
	want := make(map[string]bool, len(subnets))
	for _, s := range subnets {
		// Не IPv4 CIDR прежний рантайм в NDMS не ставил (staticroute.parseCIDR).
		if _, n, err := net.ParseCIDR(s); err == nil && n.IP.To4() != nil {
			want[n.String()] = true
		}
	}
	live, err := r.q.StaticRoutes.Fetch(ctx)
	if err != nil {
		return false, fmt.Errorf("чтение ip route: %w", err)
	}
	var specs []command.StaticRouteSpec
	for _, e := range live {
		if n := e.IPv4Net(); e.Interface != ndmsName || n == nil || !want[n.String()] {
			continue
		}
		// Форма записи роутера (host или network+mask) — как он её хранит.
		specs = append(specs, command.StaticRouteSpec{Interface: iface, Host: e.Host, Network: e.Network, Mask: e.Mask})
	}
	removed := false
	var first error
	failed := 0
	for i, err := range r.c.Routes.RemoveStaticRoutes(ctx, specs) {
		if err == nil || errors.Is(err, command.ErrRouteOutcomeUnknown) {
			removed = true
		}
		if err != nil {
			failed++
			if first == nil {
				first = fmt.Errorf("%s: %w", routeLabel(specs[i]), err)
			}
		}
	}
	if failed > 0 {
		return removed, fmt.Errorf("не снято маршрутов: %d из %d; первый: %w", failed, len(specs), first)
	}
	return removed, nil
}

// removeKernelRoutes — маршруты OS4-туннеля ядра (staticroute.removeRoutes):
// «No such process» — маршрута уже нет.
func (r *NDMSRemover) removeKernelRoutes(ctx context.Context, dev string, subnets []string) (bool, error) {
	removed := false
	var errs []error
	for _, cidr := range subnets {
		err := r.ipRouteDel(ctx, cidr, dev)
		switch {
		case err == nil:
			removed = true
		case strings.Contains(err.Error(), "No such process"):
		default:
			errs = append(errs, err)
		}
	}
	return removed, errors.Join(errs...)
}

func routeLabel(s command.StaticRouteSpec) string {
	if s.Host != "" {
		return s.Host
	}
	return s.Network + "/" + s.Mask
}

// ipRouteDel — копия staticroute.ipRouteDel (пакет удаляется позже).
func ipRouteDel(ctx context.Context, cidr, dev string) error {
	result, err := exec.Run(ctx, "/opt/sbin/ip", "route", "del", cidr, "dev", dev)
	if err != nil {
		return fmt.Errorf("ip route del %s dev %s: %w", cidr, dev, exec.FormatError(result, err))
	}
	return nil
}
