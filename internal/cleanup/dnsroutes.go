package cleanup

import (
	"context"
	"errors"
	"fmt"
	"regexp"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
)

// DNSRouteObjects — объекты DNS-маршрутов NDMS (object-group fqdn и строки
// dns-proxy route), оставшиеся от прежнего рантайма DNS-маршрутов.
type DNSRouteObjects interface {
	FlushPendingSave(ctx context.Context) error
	FetchRoutes(ctx context.Context) ([]ndms.DNSRouteRule, error)
	FetchGroups(ctx context.Context) ([]ndms.FQDNGroup, error)
	DeleteRoutes(ctx context.Context, refs []command.DNSRouteRef) error
	DeleteGroups(ctx context.Context, names []string) error
}

// dnsRouteGroupRE — форма имени группы прежнего рантайма: <slug>_p<N>, slug
// из строчных латинских букв, цифр и «_». Имена из веб-интерфейса Keenetic
// (смешанный регистр, дефисы) под неё не подходят.
var dnsRouteGroupRE = regexp.MustCompile(`^[a-z0-9_]+_p[0-9]+$`)

// isDNSRouteGroup — группа создана прежним рантаймом: нынешняя форма имени
// или префикс AWG_ версий до переименования.
func isDNSRouteGroup(name string) bool {
	return dnsRouteGroupRE.MatchString(name) || strings.HasPrefix(name, "AWG_")
}

// removeDNSRouteLeftovers снимает наши группы и ссылающиеся на них строки
// dns-proxy route: сначала строки, затем группы.
func removeDNSRouteLeftovers(ctx context.Context, objs DNSRouteObjects) error {
	// До чтения: sc-вид держит снесённые строки до сохранения (F568).
	if err := objs.FlushPendingSave(ctx); err != nil {
		return fmt.Errorf("сохранение перед чтением dns-proxy route: %w", err)
	}
	routes, err := objs.FetchRoutes(ctx)
	if errors.Is(err, query.ErrNotSupportedOnOS4) {
		return nil // на OS4 объектов DNS-маршрутов не создавалось
	}
	if err != nil {
		return fmt.Errorf("чтение dns-proxy route: %w", err)
	}
	groups, err := objs.FetchGroups(ctx)
	if err != nil {
		return fmt.Errorf("чтение object-group fqdn: %w", err)
	}
	var refs []command.DNSRouteRef
	for _, r := range routes {
		if isDNSRouteGroup(r.Group) {
			refs = append(refs, command.DNSRouteRef{Group: r.Group, Interface: r.Interface})
		}
	}
	var names []string
	for _, g := range groups {
		if isDNSRouteGroup(g.Name) {
			names = append(names, g.Name)
		}
	}
	if len(refs) > 0 {
		if err := objs.DeleteRoutes(ctx, refs); err != nil {
			return fmt.Errorf("снос dns-proxy route: %w", err)
		}
	}
	if len(names) > 0 {
		if err := objs.DeleteGroups(ctx, names); err != nil {
			return fmt.Errorf("снос object-group: %w", err)
		}
	}
	return nil
}
