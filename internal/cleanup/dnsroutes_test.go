package cleanup

import (
	"context"
	"reflect"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
)

// fakeDNSRouteObjects — NDMS с группами и строками dns-proxy route; пишет
// шаги в общий recorder, чтобы был виден порядок относительно сохранения.
type fakeDNSRouteObjects struct {
	rec       *recorder
	routes    []ndms.DNSRouteRule
	groups    []ndms.FQDNGroup
	routesErr error

	deletedRoutes []command.DNSRouteRef
	deletedGroups []string
}

func (f *fakeDNSRouteObjects) FlushPendingSave(context.Context) error {
	f.rec.steps = append(f.rec.steps, "flush")
	return nil
}

func (f *fakeDNSRouteObjects) FetchRoutes(context.Context) ([]ndms.DNSRouteRule, error) {
	return f.routes, f.routesErr
}

func (f *fakeDNSRouteObjects) FetchGroups(context.Context) ([]ndms.FQDNGroup, error) {
	return f.groups, nil
}

func (f *fakeDNSRouteObjects) DeleteRoutes(_ context.Context, refs []command.DNSRouteRef) error {
	f.rec.steps = append(f.rec.steps, "delete-routes")
	f.deletedRoutes = refs
	return nil
}

func (f *fakeDNSRouteObjects) DeleteGroups(_ context.Context, names []string) error {
	f.rec.steps = append(f.rec.steps, "delete-groups")
	f.deletedGroups = names
	return nil
}

// Остатки DNS-маршрутов снимаются по форме имени: <slug>_pN и прежний
// префикс AWG_. Чужая группа и её строка остаются. Строки — до групп (строка
// ссылается на группу), всё — до финального сохранения.
func TestCleanupAll_RemovesDNSRouteLeftoversByNameShape(t *testing.T) {
	rec := &recorder{}
	objs := &fakeDNSRouteObjects{
		rec: rec,
		routes: []ndms.DNSRouteRule{
			{Group: "youtube_p1", Interface: "Wireguard0"},
			{Group: "MyGroup", Interface: "Wireguard0"},
			{Group: "AWG_old", Interface: "Wireguard1"},
		},
		groups: []ndms.FQDNGroup{{Name: "AWG_old"}, {Name: "MyGroup"}, {Name: "youtube_p1"}},
	}
	svc := New(nil, nil, objs, nil, nil, nil, nil, nil, rec)

	if err := svc.CleanupAll(context.Background()); err != nil {
		t.Fatalf("CleanupAll: %v", err)
	}

	wantRoutes := []command.DNSRouteRef{
		{Group: "youtube_p1", Interface: "Wireguard0"},
		{Group: "AWG_old", Interface: "Wireguard1"},
	}
	if !reflect.DeepEqual(objs.deletedRoutes, wantRoutes) {
		t.Errorf("снесённые строки: got %v, want %v", objs.deletedRoutes, wantRoutes)
	}
	if want := []string{"AWG_old", "youtube_p1"}; !reflect.DeepEqual(objs.deletedGroups, want) {
		t.Errorf("снесённые группы: got %v, want %v", objs.deletedGroups, want)
	}
	if want := []string{"flush", "delete-routes", "delete-groups", "save"}; !reflect.DeepEqual(rec.steps, want) {
		t.Errorf("шаги: got %v, want %v", rec.steps, want)
	}
}

// На OS4 dns-proxy route нет, прежний рантайм объектов DNS не создавал —
// группы с похожим именем не трогаются.
func TestCleanupAll_DNSRouteLeftoversSkippedOnOS4(t *testing.T) {
	rec := &recorder{}
	objs := &fakeDNSRouteObjects{
		rec:       rec,
		routesErr: query.ErrNotSupportedOnOS4,
		groups:    []ndms.FQDNGroup{{Name: "youtube_p1"}},
	}
	svc := New(nil, nil, objs, nil, nil, nil, nil, nil, rec)

	if err := svc.CleanupAll(context.Background()); err != nil {
		t.Fatalf("CleanupAll: %v", err)
	}
	if objs.deletedRoutes != nil || objs.deletedGroups != nil {
		t.Errorf("на OS4 снесено: строки %v, группы %v", objs.deletedRoutes, objs.deletedGroups)
	}
}
