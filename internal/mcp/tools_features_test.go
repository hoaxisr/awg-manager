package mcp_test

import (
	"fmt"
	"testing"

	mcpsrv "github.com/hoaxisr/awg-manager/internal/mcp"
)

func TestSingboxAWGOutbounds_ListAndPage(t *testing.T) {
	s, fake := newTestSession(t)
	_, out := callTool(t, s, "list_singbox_awg_outbounds", nil)
	first := out["outbounds"].([]any)[0].(map[string]any)
	if out["total"] != float64(1) || out["truncated"] != false || first["tag"] != "awg-amsterdam" || first["interface"] != "nwg0" || first["label"] != "Amsterdam" || first["dnsViaInterface"] != true {
		t.Fatalf("out = %v", out)
	}

	for i := range mcpsrv.MaxSingboxAWGOutboundsInOutput + 3 {
		fake.SingboxAWGOutbounds = append(fake.SingboxAWGOutbounds, mcpsrv.SingboxAWGOutbound{Tag: fmt.Sprintf("awg-%d", i), Kind: "managed"})
	}
	_, out = callTool(t, s, "list_singbox_awg_outbounds", nil)
	if len(out["outbounds"].([]any)) != mcpsrv.MaxSingboxAWGOutboundsInOutput || out["truncated"] != true || out["total"] != float64(mcpsrv.MaxSingboxAWGOutboundsInOutput+3) {
		t.Fatalf("first page: total %v truncated %v", out["total"], out["truncated"])
	}
	_, out = callTool(t, s, "list_singbox_awg_outbounds", map[string]any{"offset": mcpsrv.MaxSingboxAWGOutboundsInOutput})
	if rest := out["outbounds"].([]any); len(rest) != 3 || out["truncated"] != false || rest[0].(map[string]any)["tag"] != fmt.Sprintf("awg-%d", mcpsrv.MaxSingboxAWGOutboundsInOutput) {
		t.Fatalf("second page = %v", out)
	}
	// Past the end is an empty page, not an error and not null.
	_, out = callTool(t, s, "list_singbox_awg_outbounds", map[string]any{"offset": 500})
	if rest, ok := out["outbounds"].([]any); !ok || len(rest) != 0 {
		t.Fatalf("past the end = %v", out)
	}
}

// "Enabled" and "goes through the tunnel now" are two facts: with the
// tunnel down the cloud falls back to the main connection.
func TestKeenDNSCloud_KeepsEnabledApartFromActive(t *testing.T) {
	s, fake := newTestSession(t)
	_, out := callTool(t, s, "get_keendns_cloud", nil)
	if out["enabled"] != true || out["active"] != true || out["interface"] != "nwg0" || out["interfaceLabel"] != "Amsterdam" || out["interfaceUp"] != true || out["addresses"] != float64(17) {
		t.Fatalf("out = %v", out)
	}

	down := false
	fake.KeenDNSCloud = &mcpsrv.KeenDNSCloud{Enabled: true, Interface: "nwg0", InterfaceLabel: "Amsterdam", InterfaceUp: &down}
	_, out = callTool(t, s, "get_keendns_cloud", nil)
	if out["enabled"] != true || out["active"] != false || out["interfaceUp"] != false {
		t.Fatalf("fallen back = %v", out)
	}

	// Off: no interface, and nothing pretending to be one.
	fake.KeenDNSCloud = &mcpsrv.KeenDNSCloud{}
	_, out = callTool(t, s, "get_keendns_cloud", nil)
	if out["enabled"] != false || out["interface"] != nil || out["interfaceUp"] != nil {
		t.Fatalf("off = %v", out)
	}
}

func TestFeatureReads_AreOpenToAReadOnlyKey(t *testing.T) {
	s := scopedSession(t, true)
	for _, name := range []string{"list_singbox_awg_outbounds", "get_keendns_cloud"} {
		if res, _ := callTool(t, s, name, nil); res.IsError {
			t.Errorf("%s refused a read-only key: %s", name, toolText(res))
		}
	}
}
