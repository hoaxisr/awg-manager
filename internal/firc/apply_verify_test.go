package firc

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
)

// Демон принял туннели, но вход не нашёл узел: применение отклоняется, а
// tunnels.yaml возвращается к прежнему.
func TestApplyTunnels_RejectsNoNodeInboundAndRollsBack(t *testing.T) {
	orig := []Tunnel{{
		ID: "orig", Device: "tunvless0", Enable: true,
		Sources: []TunnelSource{{ID: "11223344", Kind: "link", Link: "vless://11111111-1111-1111-1111-111111111111@9.9.9.9:443#Orig"}},
	}}
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		switch r.URL.Path {
		case "/api/v1/system/netfilter":
			_ = json.NewEncoder(w).Encode(NetfilterHealth{Ok: true})
		case "/api/v1/tunnels":
			if r.Method == http.MethodGet {
				_ = json.NewEncoder(w).Encode(map[string]any{"tunnels": orig})
				return
			}
			_ = json.NewEncoder(w).Encode(PutTunnelsResponse{})
		case "/api/v1/tunnels/state":
			_ = json.NewEncoder(w).Encode(map[string]any{"tunnels": []TunnelState{{
				ID: "lat", Device: "tunvless0", Status: "up",
				Inbounds: []InboundState{{Port: 1099, State: "no-node", Why: "selected node not found"}},
			}}})
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()

	op := NewOperator(Options{ConfigDir: t.TempDir(), InboundPort: 1099})
	op.SetClient(NewHTTPClient(srv.URL, srv.Client()))
	if err := op.SaveTunnelsFile(orig); err != nil {
		t.Fatal(err)
	}
	next := []Tunnel{{
		ID: "lat", Device: "tunvless0", Enable: true,
		Sources:  []TunnelSource{{ID: "aaaa1111", Kind: "link", Link: "vless://11111111-1111-1111-1111-111111111111@1.2.3.4:443#LAT"}},
		Inbounds: []TunnelInbound{{Port: 1099, Listen: "br0", Node: "aaaa1111:LAT"}},
	}}

	_, err := op.ApplyTunnels(context.Background(), next, false)
	if err == nil || !strings.Contains(err.Error(), "no-node") {
		t.Fatalf("err = %v, want no-node", err)
	}
	restored, loadErr := op.LoadTunnelsFile()
	if loadErr != nil || len(restored) != 1 || restored[0].ID != "orig" {
		t.Fatalf("tunnels.yaml не вернулся: %+v (err=%v)", restored, loadErr)
	}
}
