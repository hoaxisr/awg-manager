package mcp

import (
	"context"
	"fmt"
	"net"
	"regexp"
	"strings"

	"github.com/modelcontextprotocol/go-sdk/mcp"
)

type setClientRouteEnabledIn struct {
	ClientIP string `json:"clientIp" jsonschema:"LAN client IPv4 from list_client_routes or list_devices"`
	Enabled  bool   `json:"enabled" jsonschema:"true routes the device through its tunnel again, false suspends the route"`
}

type clientRoutesOut struct {
	Routes []ClientRoute `json:"routes"`
}

type clientRouteOut struct {
	Route   *ClientRoute `json:"route,omitempty"`
	Removed bool         `json:"removed"`
}

type policiesOut struct {
	Policies []AccessPolicy `json:"policies"`
}

type devicesOut struct {
	Devices []Device `json:"devices"`
}

// routeTargetShape is the shape of a routing target id: a tunnel id, or a
// prefixed one (wan:apcli1, system:Wireguard0). Whether it exists is for
// Deps to say, against the same catalog the web interface lists.
var routeTargetShape = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9:_.-]{0,63}$`)

type routingTargetsOut struct {
	Targets []RoutingTarget `json:"targets"`
}

func registerRoutingTools(s *mcp.Server, d Deps) {
	mcp.AddTool(s, &mcp.Tool{
		Name: "list_routing_targets",
		Description: "Everything traffic can be sent through: tunnels of awg-manager, NDMS interfaces such as Proxy0 or a WireGuard made in the router, and WAN connections. " +
			"available=false means it cannot carry traffic right now.",
		Annotations: readOnly("List routing targets"),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, _ empty) (*mcp.CallToolResult, routingTargetsOut, error) {
		list, err := d.ListRoutingTargets(ctx)
		return nil, routingTargetsOut{Targets: orEmpty(list)}, err
	})

	mcp.AddTool(s, &mcp.Tool{
		Name:        "list_client_routes",
		Description: "Per-device routes: LAN clients pinned to a specific tunnel.",
		Annotations: readOnly("List client routes"),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, _ empty) (*mcp.CallToolResult, clientRoutesOut, error) {
		list, err := d.ListClientRoutes(ctx)
		list = orEmpty(list)
		return nil, clientRoutesOut{Routes: list}, err
	})

	mcp.AddTool(s, &mcp.Tool{
		Name:        "set_client_route",
		Description: "Route one LAN device (by IP from list_devices) through a tunnel, or pass an empty tunnelId to remove its route. Idempotent.",
		Annotations: safeWrite("Set client route", true),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in ClientRouteInput) (*mcp.CallToolResult, clientRouteOut, error) {
		ip := net.ParseIP(strings.TrimSpace(in.ClientIP))
		if ip == nil || ip.To4() == nil {
			return nil, clientRouteOut{}, fmt.Errorf("clientIp %q is not a valid IPv4 address", in.ClientIP)
		}
		// Deps compares this value against the stored, already-canonical IP,
		// so only the canonical spelling may cross the boundary: forwarding
		// " 192.168.1.10" or "::ffff:192.168.1.10" verbatim would miss the
		// existing route and report a delete that never happened (or fail
		// with "already has a route" instead of updating).
		in.ClientIP = ip.To4().String()
		if in.Fallback != "" && in.Fallback != "drop" && in.Fallback != "bypass" {
			return nil, clientRouteOut{}, fmt.Errorf("fallback must be drop or bypass")
		}
		// Empty means "remove the route"; anything else must be a real id.
		if in.TunnelID != "" {
			if err := requireTunnelID(in.TunnelID); err != nil {
				return nil, clientRouteOut{}, err
			}
		}
		route, err := d.SetClientRoute(ctx, in)
		if err != nil {
			return nil, clientRouteOut{}, err
		}
		return nil, clientRouteOut{Route: route, Removed: route == nil}, nil
	})

	mcp.AddTool(s, &mcp.Tool{
		Name: "set_client_route_enabled",
		Description: "Switch one device's route off or on without removing it — the device falls back to normal routing while disabled, " +
			"and the route keeps its tunnel and fallback for when it is switched back. To remove the route entirely, call set_client_route with an empty tunnelId.",
		Annotations: safeWrite("Enable/disable client route", true),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in setClientRouteEnabledIn) (*mcp.CallToolResult, ClientRoute, error) {
		ip := net.ParseIP(strings.TrimSpace(in.ClientIP))
		if ip == nil || ip.To4() == nil {
			return nil, ClientRoute{}, fmt.Errorf("clientIp %q is not a valid IPv4 address", in.ClientIP)
		}
		// Canonical spelling only, for the same reason as set_client_route:
		// Deps matches this against the stored, already-canonical IP.
		out, err := d.SetClientRouteEnabled(ctx, ip.To4().String(), in.Enabled)
		return nil, out, err
	})

	mcp.AddTool(s, &mcp.Tool{
		Name:        "list_access_policies",
		Description: "Keenetic access policies (per-device internet profiles) and the interfaces each permits.",
		Annotations: readOnly("List access policies"),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, _ empty) (*mcp.CallToolResult, policiesOut, error) {
		list, err := d.ListAccessPolicies(ctx)
		list = orEmpty(list)
		return nil, policiesOut{Policies: list}, err
	})

	mcp.AddTool(s, &mcp.Tool{
		Name:        "list_devices",
		Description: "LAN devices known to the router: IP, MAC, hostname, active flag and assigned access policy.",
		Annotations: readOnly("List devices"),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, _ empty) (*mcp.CallToolResult, devicesOut, error) {
		list, err := d.ListDevices(ctx)
		list = orEmpty(list)
		return nil, devicesOut{Devices: list}, err
	})
}
