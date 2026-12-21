package mcp

import (
	"context"

	"github.com/modelcontextprotocol/go-sdk/mcp"
)

// Reads of two things 2.22.0 added beside the routing engines: the
// manual sing-box outbounds through AWG tunnels, and the router's own
// cloud traffic through a tunnel.

// MaxSingboxAWGOutboundsInOutput caps list_singbox_awg_outbounds. There
// is at most one outbound per tunnel, so the cap is rarely met.
const MaxSingboxAWGOutboundsInOutput = 64

// SingboxAWGOutbound is a sing-box outbound that goes out through the
// interface of an AWG or WireGuard tunnel.
type SingboxAWGOutbound struct {
	Tag             string `json:"tag" jsonschema:"the outbound's tag, as sing-box rules, groups and the router's final outbound refer to it"`
	Label           string `json:"label" jsonschema:"user supplied name of the tunnel behind the interface"`
	Kind            string `json:"kind" jsonschema:"managed: a tunnel from list_tunnels. system: a WireGuard connection made in the router itself"`
	Interface       string `json:"interface" jsonschema:"the tunnel interface the outbound is bound to"`
	DNSViaInterface bool   `json:"dnsViaInterface" jsonschema:"names for this outbound are resolved by a DNS server reached through the outbound itself"`
}

// SingboxAWGOutbounds is the answer of list_singbox_awg_outbounds.
type SingboxAWGOutbounds struct {
	Outbounds []SingboxAWGOutbound `json:"outbounds"`
	Total     int                  `json:"total"`
	Truncated bool                 `json:"truncated"`
}

// KeenDNSCloud is the "Keenetic cloud through a tunnel" setting and what
// the router is doing about it now.
type KeenDNSCloud struct {
	Enabled        bool   `json:"enabled" jsonschema:"the setting is on"`
	Interface      string `json:"interface,omitempty" jsonschema:"the tunnel interface chosen for the router's cloud traffic"`
	InterfaceLabel string `json:"interfaceLabel,omitempty" jsonschema:"user supplied name of that tunnel; omitted when the interface is no longer among the ones that can be chosen"`
	InterfaceUp    *bool  `json:"interfaceUp,omitempty" jsonschema:"whether that interface is up; omitted with interfaceLabel"`
	Active         bool   `json:"active" jsonschema:"the cloud traffic goes through the tunnel right now. false while enabled means the tunnel is down and the cloud fell back to the main connection; it returns by itself"`
	Addresses      int    `json:"addresses" jsonschema:"cloud addresses currently routed"`
	UpdatedAt      string `json:"updatedAt,omitempty" jsonschema:"when the addresses were last refreshed, RFC 3339"`
	Error          string `json:"error,omitempty" jsonschema:"why the last refresh or apply failed"`
}

type singboxAWGOutboundsIn struct {
	Offset int `json:"offset,omitempty" jsonschema:"index of the first outbound returned"`
}

func registerFeatureTools(s *mcp.Server, d Deps) {
	mcp.AddTool(s, &mcp.Tool{
		Name: "list_singbox_awg_outbounds",
		Description: "sing-box outbounds that go out through AWG/WireGuard tunnels (the \"Выходы через AWG\" list), up to 64 per call (page with offset): tag, the tunnel's name and interface. " +
			"They are made by hand, one per tunnel: a tunnel without an entry here cannot be the target of a sing-box rule, group or the router's final outbound. " +
			"They only carry traffic while sing-box is the routing engine.",
		Annotations: readOnly("sing-box outbounds through AWG"),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, in singboxAWGOutboundsIn) (*mcp.CallToolResult, SingboxAWGOutbounds, error) {
		all, err := d.ListSingboxAWGOutbounds(ctx)
		if err != nil {
			return nil, SingboxAWGOutbounds{}, err
		}
		start := min(max(in.Offset, 0), len(all))
		end := min(start+MaxSingboxAWGOutboundsInOutput, len(all))
		page := append([]SingboxAWGOutbound{}, all[start:end]...)
		return nil, SingboxAWGOutbounds{Outbounds: page, Total: len(all), Truncated: end < len(all)}, nil
	})

	mcp.AddTool(s, &mcp.Tool{
		Name: "get_keendns_cloud",
		Description: "The \"Keenetic cloud through a tunnel\" setting (Servers → External access): whether the router's OWN cloud traffic — remote access by KeenDNS name in cloud mode, the mobile app, firmware updates — is sent through a tunnel, which one, and whether it goes there now. " +
			"It does not concern the devices of the network and works with either routing engine.",
		Annotations: readOnly("KeenDNS cloud through a tunnel"),
	}, func(ctx context.Context, _ *mcp.CallToolRequest, _ struct{}) (*mcp.CallToolResult, KeenDNSCloud, error) {
		out, err := d.GetKeenDNSCloud(ctx)
		return nil, out, err
	})
}
