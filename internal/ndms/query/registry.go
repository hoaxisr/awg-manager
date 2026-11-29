package query

import (
	"context"
	"fmt"
	"net"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/netdev"
)

// Queries bundles every NDMS Query Store.
type Queries struct {
	Interfaces       *InterfaceStore
	Peers            *PeerStore
	Policies         *PolicyStore
	Hotspot          *HotspotStore
	Routes           *RouteStore
	StaticRoutes     *StaticRouteStore
	ObjectGroups     *ObjectGroupStore
	DNSProxy         *DNSProxyStore
	DNSProxyConfig   *DNSProxyConfigStore
	DNSProxyStatus   *DNSProxyStatusStore
	IPHost           *IPHostStore
	PingCheckProfile *PingCheckProfileStore
	PingCheckStatus  *PingCheckStatusStore
	RunningConfig    *RunningConfigStore
	SystemInfo       *SystemInfoStore
	WGServers        *WGServerStore
	NAT              *NATStore
	StaticNAT        *StaticNATStore
	HTTPProxy        *HTTPProxyStore
	KeenDNS          *KeenDNSStore
}

// Deps groups the non-Store dependencies NewQueries needs.
type Deps struct {
	Getter Getter
	Logger Logger
	// IsOS5 reports whether we're running on OS 5.x. Called lazily from
	// OS-gated Stores (DNSProxyStore). Inject a fake in tests.
	IsOS5 func() bool
	// SwapGate — барьер списков на подмене устройства (D-N1), общий с
	// backend.KernelBackend. nil — свой экземпляр у стора (тесты).
	SwapGate *netdev.SwapGate
}

// WANInterfaceAddress returns the IPv4 address configured on the
// interface carrying the default route. Used as a local fallback when
// external WAN-IP probes (ipinfo.io etc.) fail due to DNS / upstream
// outage. Not truly "external" behind CGNAT, but accurate for plain
// PPPoE / DHCP WAN deployments.
func (q *Queries) WANInterfaceAddress(ctx context.Context) (string, error) {
	if q == nil || q.Routes == nil || q.Interfaces == nil {
		return "", fmt.Errorf("queries not wired")
	}
	name, err := q.Routes.GetDefaultGatewayInterface(ctx)
	if err != nil {
		return "", fmt.Errorf("default gateway: %w", err)
	}
	iface, err := q.Interfaces.Get(ctx, name)
	if err != nil {
		return "", fmt.Errorf("get interface %s: %w", name, err)
	}
	if iface == nil || strings.TrimSpace(iface.Address) == "" {
		return "", fmt.Errorf("interface %s has no IPv4 address", name)
	}
	addr := strings.TrimSpace(iface.Address)
	if ip := net.ParseIP(addr); ip == nil || ip.To4() == nil || strings.Contains(addr, ":") {
		return "", fmt.Errorf("interface %s address %q is not IPv4", name, addr)
	}
	return addr, nil
}

// NewQueries constructs the full registry.
func NewQueries(d Deps) *Queries {
	isOS5 := d.IsOS5
	if isOS5 == nil {
		isOS5 = func() bool { return false }
	}
	ifaces := NewInterfaceStore(d.Getter, d.Logger)
	if d.SwapGate != nil {
		ifaces.gate = d.SwapGate
	}
	runningConfig := NewRunningConfigStore(d.Getter, d.Logger)
	return &Queries{
		Interfaces:       ifaces,
		Peers:            NewPeerStore(d.Logger, ifaces),
		Policies:         NewPolicyStore(d.Getter, d.Logger),
		Hotspot:          NewHotspotStore(d.Getter, d.Logger),
		Routes:           NewRouteStore(d.Getter, d.Logger),
		StaticRoutes:     NewStaticRouteStore(d.Getter, d.Logger),
		ObjectGroups:     NewObjectGroupStore(d.Getter, d.Logger),
		DNSProxy:         NewDNSProxyStore(d.Getter, d.Logger, isOS5),
		DNSProxyConfig:   NewDNSProxyConfigStore(d.Getter, d.Logger),
		DNSProxyStatus:   NewDNSProxyStatusStore(d.Getter, d.Logger),
		IPHost:           NewIPHostStore(d.Getter, d.Logger),
		PingCheckProfile: NewPingCheckProfileStore(d.Getter, d.Logger),
		PingCheckStatus:  NewPingCheckStatusStore(d.Getter, d.Logger),
		RunningConfig:    runningConfig,
		SystemInfo:       NewSystemInfoStore(d.Getter, d.Logger),
		WGServers:        NewWGServerStore(d.Getter, d.Logger, ifaces),
		NAT:              NewNATStore(d.Getter, d.Logger),
		StaticNAT:        NewStaticNATStore(d.Getter, d.Logger),
		HTTPProxy:        NewHTTPProxyStore(d.Getter, d.Logger),
		KeenDNS:          NewKeenDNSStore(d.Getter, d.Logger),
	}
}
