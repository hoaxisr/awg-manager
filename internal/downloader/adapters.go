package downloader

import (
	"context"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/deviceproxy"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

type deviceProxyOutboundsProvider struct {
	svc *deviceproxy.Service
}

type settingsRouteProvider struct {
	store *storage.SettingsStore
}

type singboxTunnelPortAdapter struct {
	op *singbox.Operator
}

type subscriptionPortAdapter struct {
	svc *subscription.Service
}

type singboxRuntimeAdapter struct {
	op *singbox.Operator
}

func NewDeviceProxyOutboundsProvider(svc *deviceproxy.Service) OutboundsProvider {
	if svc == nil {
		return nil
	}
	return &deviceProxyOutboundsProvider{svc: svc}
}

func NewSettingsRouteProvider(store *storage.SettingsStore) RouteProvider {
	if store == nil {
		return nil
	}
	return &settingsRouteProvider{store: store}
}

func NewSingboxTunnelPortAdapter(op *singbox.Operator) TunnelListenPortLookup {
	if op == nil {
		return nil
	}
	return &singboxTunnelPortAdapter{op: op}
}

func NewSubscriptionPortAdapter(svc *subscription.Service) SubscriptionListenPortLookup {
	if svc == nil {
		return nil
	}
	return &subscriptionPortAdapter{svc: svc}
}

func NewSingboxRuntimeAdapter(op *singbox.Operator) SingboxRuntimeChecker {
	if op == nil {
		return nil
	}
	return &singboxRuntimeAdapter{op: op}
}

// NewSettingsBackedService — загрузчик на боевых источниках. awgEgress — DNS
// туннеля по интерфейсу выхода AWG (адаптер в cmd: имя интерфейса туннеля
// считается там); tunnelIfaces — туннели ядра для kind iface.
func NewSettingsBackedService(
	deviceProxySvc *deviceproxy.Service,
	singboxOp *singbox.Operator,
	subSvc *subscription.Service,
	settingsStore *storage.SettingsStore,
	awgEgress AWGEgressLookup,
	tunnelIfaces func(context.Context) []Outbound,
) *Service {
	return NewService(Deps{
		Outbounds: WithTunnelIfaces(NewDeviceProxyOutboundsProvider(deviceProxySvc), tunnelIfaces),
		TransportResolver: NewTransportResolver(TransportResolverDeps{
			Tunnels:   NewSingboxTunnelPortAdapter(singboxOp),
			Subs:      NewSubscriptionPortAdapter(subSvc),
			Singbox:   NewSingboxRuntimeAdapter(singboxOp),
			AWGEgress: awgEgress,
		}),
		RouteProvider: NewSettingsRouteProvider(settingsStore),
	})
}

// KindIface — туннель ядра без выхода sing-box: загрузка привязкой к его
// интерфейсу (F997). Tag и Detail — имя интерфейса.
const KindIface = "iface"

type tunnelIfaceOutbounds struct {
	base   OutboundsProvider
	ifaces func(context.Context) []Outbound
}

// WithTunnelIfaces дополняет список туннелями ядра. Интерфейс, у которого уже
// есть выход AWG (kind awg из 15-awg.json), не повторяется: сохранённый на этот
// выход маршрут остаётся тем же.
func WithTunnelIfaces(base OutboundsProvider, ifaces func(context.Context) []Outbound) OutboundsProvider {
	return tunnelIfaceOutbounds{base: base, ifaces: ifaces}
}

func (p tunnelIfaceOutbounds) ListDownloadOutbounds(ctx context.Context) []Outbound {
	out := p.base.ListDownloadOutbounds(ctx)
	seen := map[string]bool{}
	for _, ob := range out {
		if ob.Kind == "awg" {
			seen[ob.Detail] = true
		}
	}
	for _, ob := range p.ifaces(ctx) {
		if !seen[ob.Detail] {
			seen[ob.Detail] = true
			out = append(out, ob)
		}
	}
	return out
}

func (a *deviceProxyOutboundsProvider) ListDownloadOutbounds(ctx context.Context) []Outbound {
	if a == nil || a.svc == nil {
		return nil
	}
	src := a.svc.ListOutbounds(ctx)
	out := make([]Outbound, 0, len(src))
	for _, ob := range src {
		out = append(out, Outbound{
			Tag:    ob.Tag,
			Kind:   ob.Kind,
			Label:  ob.Label,
			Detail: ob.Detail,
		})
	}
	return out
}

func (a *singboxTunnelPortAdapter) ListenPortByTag(ctx context.Context, tag string) (int, bool) {
	if a == nil || a.op == nil || strings.TrimSpace(tag) == "" {
		return 0, false
	}
	tunnels, err := a.op.ListTunnels(ctx)
	if err != nil {
		return 0, false
	}
	for _, t := range tunnels {
		if t.Tag == tag && t.ListenPort > 0 {
			return t.ListenPort, true
		}
	}
	return 0, false
}

func (a *subscriptionPortAdapter) ListenPortBySelectorTag(_ context.Context, selectorTag string) (int, bool) {
	if a == nil || a.svc == nil || strings.TrimSpace(selectorTag) == "" {
		return 0, false
	}
	for _, sub := range a.svc.List() {
		if sub.SelectorTag != selectorTag || !sub.Enabled {
			continue
		}
		if sub.ListenPort > 0 && len(sub.MemberTags) > 0 {
			return int(sub.ListenPort), true
		}
	}
	return 0, false
}

func (a *singboxRuntimeAdapter) IsRunning() bool {
	if a == nil || a.op == nil {
		return false
	}
	running, _ := a.op.IsRunning()
	return running
}

func (p *settingsRouteProvider) GetDownloadRoute(ctx context.Context) (*Route, error) {
	if p == nil || p.store == nil {
		return &Route{Tag: "direct"}, nil
	}
	st, err := p.store.Get()
	if err != nil {
		return nil, err
	}
	tag := strings.TrimSpace(st.Download.RouteTag)
	if tag == "" {
		tag = "direct"
	}
	kind := strings.TrimSpace(st.Download.RouteKind)
	if tag == "direct" {
		kind = "direct"
	}
	return &Route{Tag: tag, Kind: kind}, nil
}
