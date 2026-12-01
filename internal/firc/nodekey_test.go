package firc

import (
	"strings"
	"testing"
)

func TestNodeKeyCParity_VectorsAndEdgeCases(t *testing.T) {
	t.Run("pct_decode_preserves_plus_and_invalid_percent", func(t *testing.T) {
		got := PctDecodeRaw("NL%20+1%2B2%25%3A%23%@@")
		want := "NL +1+2%:#%@@"
		if got != want {
			t.Fatalf("PctDecodeRaw = %q, want %q", got, want)
		}
	})

	t.Run("spaces_cyrillic_emoji_and_special_chars", func(t *testing.T) {
		rawLink := "tt://user:pass@1.2.3.4:443?sni=cover.example.com&record_fragment=1#%F0%9F%87%B1%F0%9F%87%BB%20LAT%20(%D0%9B%D0%B0%D1%82%D0%B2%D0%B8%D1%8F)%20(Premium)%20%3A%23%25%2B1"
		gotKey := CanonicalFircNodeKeyFromLink("a1b2c3d4", rawLink)
		wantKey := "a1b2c3d4:🇱🇻 LAT (Латвия) (Premium) %3A%23%25+1"
		if gotKey != wantKey {
			t.Fatalf("got key %q, want %q", gotKey, wantKey)
		}
	})

	t.Run("first_hash_is_fragment_boundary_and_internal_hash_is_escaped", func(t *testing.T) {
		rawLink := "vless://11111111-1111-1111-1111-111111111111@1.2.3.4:443#Node #1 +Top"
		gotKey := CanonicalFircNodeKeyFromLink("deadbeef", rawLink)
		wantKey := "deadbeef:Node %231 +Top"
		if gotKey != wantKey {
			t.Fatalf("got key %q, want %q", gotKey, wantKey)
		}
	})

	t.Run("utf8_cut_at_100_bytes_drops_incomplete_multibyte_tail", func(t *testing.T) {
		// 98 ASCII bytes + one 4-byte emoji (102 bytes total) -> cut at 100 splits emoji, so C drops it -> 98 bytes.
		rawName := strings.Repeat("a", 98) + "🇱"
		disp := CanonicalFircNodeDisplayName(rawName)
		if len(disp) != 98 || disp != strings.Repeat("a", 98) {
			t.Fatalf("disp len=%d (%q), want 98 'a's", len(disp), disp)
		}
		// Notice 96 'a's + 4-byte emoji = 100 bytes exact fit -> kept intact.
		exactFit := strings.Repeat("a", 96) + "🇱"
		dispExact := CanonicalFircNodeDisplayName(exactFit)
		if dispExact != exactFit {
			t.Fatalf("exactFit trimmed unexpectedly: %q vs %q", dispExact, exactFit)
		}
	})

	t.Run("encoded_base_part_capped_below_175_bytes", func(t *testing.T) {
		// Each ':' becomes '%3A' (3 bytes): 58 * 3 = 174 (< 175), 59 * 3 = 177 (>= 175 -> stops at 174).
		rawName := strings.Repeat(":", 90)
		enc := EncodeFircNodeKeyPart(CanonicalFircNodeDisplayName(rawName))
		if len(enc) != 174 {
			t.Fatalf("enc len = %d, want 174 (%q)", len(enc), enc)
		}
	})
}

func TestNormalizeFircNodeRef_RepairsPercentEncodedStaleKeys(t *testing.T) {
	link := "tt://alice:secret@tt.example.com:443?sni=cover.example&record_fragment=1#%F0%9F%87%B1%F0%9F%87%BB%20LAT%20(%D0%9B%D0%B0%D1%82%D0%B2%D0%B8%D1%8F)%20(Premium)"
	srcID := deterministicHex8ID("src:lat:" + link)
	tun := Tunnel{
		ID:     "lat",
		Device: "tunvless0",
		Enable: true,
		Sources: []TunnelSource{
			{ID: srcID, Kind: "link", Name: "🇱🇻 LAT (Латвия) (Premium)", Link: link},
		},
		Inbounds: []TunnelInbound{
			{Port: 1099, Listen: "br0", Node: srcID + ":%F0%9F%87%B1%F0%9F%87%BB%20LAT%20(%D0%9B%D0%B0%D1%82%D0%B2%D0%B8%D1%8F)%20(Premium)"},
		},
	}

	NormalizeTunnelNodeRefs(&tun)
	want := srcID + ":🇱🇻 LAT (Латвия) (Premium)"
	if tun.Inbounds[0].Node != want {
		t.Fatalf("inbound node = %q, want %q", tun.Inbounds[0].Node, want)
	}

	// Whole-pool '*' and duplicate '#2' keys must remain untouched.
	if got := NormalizeFircNodeRef(TunnelNodePool, tun); got != TunnelNodePool {
		t.Fatalf("pool key mutated: %q", got)
	}
	if got := NormalizeFircNodeRef("aabbccdd:Node Name#2", Tunnel{}); got != "aabbccdd:Node Name#2" {
		t.Fatalf("duplicate suffix key mutated: %q", got)
	}

	// Subscription without explicit Order resolves default inbound node to '*'.
	subOnly := []Tunnel{{
		ID:     "subonly",
		Device: "tunvless1",
		Enable: true,
		Sources: []TunnelSource{
			{ID: "99887766", Kind: "subscription", Name: "SubPool", URL: "https://example.com/sub"},
		},
	}}
	withInbound := EnsureInboundPort1099(subOnly, 1099)
	if len(withInbound[0].Inbounds) != 1 || withInbound[0].Inbounds[0].Node != TunnelNodePool {
		t.Fatalf("expected subscription without Order to attach node %q, got %+v", TunnelNodePool, withInbound[0].Inbounds)
	}

	// Empty tunnel (no Sources, no Order) also resolves auto-created :1099 inbound node to '*' (not "default").
	emptyTunnel := []Tunnel{{
		ID:     "empty",
		Device: "tunvless2",
		Enable: true,
	}}
	emptyWithInbound := EnsureInboundPort1099(emptyTunnel, 1099)
	if len(emptyWithInbound[0].Inbounds) != 1 || emptyWithInbound[0].Inbounds[0].Node != TunnelNodePool {
		t.Fatalf("expected empty tunnel to attach node %q, got %+v", TunnelNodePool, emptyWithInbound[0].Inbounds)
	}

	// Legacy "default" inbound selector normalizes cleanly to '*'.
	if got := NormalizeFircNodeRef("default", Tunnel{}); got != TunnelNodePool {
		t.Fatalf("expected legacy 'default' to normalize to %q, got %q", TunnelNodePool, got)
	}
	legacyTun := Tunnel{
		ID:       "legacy",
		Device:   "tunvless3",
		Enable:   true,
		Inbounds: []TunnelInbound{{Port: 1099, Listen: "br0", Node: "default"}},
	}
	NormalizeTunnelNodeRefs(&legacyTun)
	if legacyTun.Inbounds[0].Node != TunnelNodePool {
		t.Fatalf("NormalizeTunnelNodeRefs did not normalize legacy 'default': got %q", legacyTun.Inbounds[0].Node)
	}
}
