package api

import (
	"bytes"
	"context"
	"encoding/base64"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"net/url"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	ndmscommand "github.com/hoaxisr/awg-manager/internal/ndms/command"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/service"
	"github.com/hoaxisr/awg-manager/internal/warpscout"
)

type protonFakePoster struct {
	mu       sync.Mutex
	payloads []string
}

func (p *protonFakePoster) Post(_ context.Context, payload any) (json.RawMessage, error) {
	raw, _ := json.Marshal(payload)
	p.mu.Lock()
	p.payloads = append(p.payloads, string(raw))
	p.mu.Unlock()
	return json.RawMessage(`{}`), nil
}

func TestTunnelsHandler_SetProtonPurge_DeleteAndReplaceConfig(t *testing.T) {
	svc := &stubTunnelSvc{
		getFn: func(_ context.Context, id string) (*service.TunnelWithStatus, error) {
			return &service.TunnelWithStatus{ID: id, State: tunnel.StateStopped}, nil
		},
	}
	h, store := newTunnelsUpdateHarness(t, svc)
	seedTunnel(t, store, &storage.AWGTunnel{
		ID:      "awg55",
		Name:    "Proton NL",
		Enabled: true,
		Backend: "nativewg",
		Interface: storage.AWGInterface{
			PrivateKey: "gZwP6wviWSsSUhp4AbX0iLuzKKVVTwlB5asMAQ+BWBE=",
			Address:    "10.2.0.2/32",
			MTU:        1220,
		},
		Peer: storage.AWGPeer{
			PublicKey:  base64.StdEncoding.EncodeToString(bytes.Repeat([]byte{0x11}, 32)),
			Endpoint:   "185.107.56.10:51820",
			AllowedIPs: []string{"0.0.0.0/0"},
		},
	})
	seedTunnel(t, store, &storage.AWGTunnel{
		ID:      "awg56",
		Name:    "Proton JP",
		Enabled: true,
		Backend: "kernel",
		Interface: storage.AWGInterface{
			PrivateKey: "gZwP6wviWSsSUhp4AbX0iLuzKKVVTwlB5asMAQ+BWBE=",
			Address:    "10.2.0.2/32",
			MTU:        1280,
		},
		Peer: storage.AWGPeer{
			PublicKey:  base64.StdEncoding.EncodeToString(bytes.Repeat([]byte{0x22}, 32)),
			Endpoint:   "185.107.56.20:51820",
			AllowedIPs: []string{"0.0.0.0/0"},
		},
	})

	var purged []string
	h.SetProtonPurge(func(backend, id string) {
		purged = append(purged, backend+":"+id)
	})

	// Delete must invoke protonPurge
	delRec := httptest.NewRecorder()
	delReq := httptest.NewRequest(http.MethodPost, "/api/tunnels/delete?id=awg55", nil)
	h.Delete(delRec, delReq)
	if delRec.Code != http.StatusOK {
		t.Fatalf("Delete status=%d body=%s", delRec.Code, delRec.Body.String())
	}

	// ReplaceConf must also invoke protonPurge so stale Proton metadata is cleared
	confBody, _ := json.Marshal(map[string]string{
		"content": "[Interface]\nPrivateKey = gZwP6wviWSsSUhp4AbX0iLuzKKVVTwlB5asMAQ+BWBE=\nAddress = 10.9.0.2/32\n\n[Peer]\nPublicKey = AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\nEndpoint = 1.2.3.4:51820\nAllowedIPs = 0.0.0.0/0\n",
	})
	repRec := httptest.NewRecorder()
	repReq := httptest.NewRequest(http.MethodPost, "/api/tunnels/replace-conf?id=awg56", bytes.NewReader(confBody))
	h.ReplaceConf(repRec, repReq)
	if repRec.Code != http.StatusOK {
		t.Fatalf("ReplaceConf status=%d body=%s", repRec.Code, repRec.Body.String())
	}

	if len(purged) != 2 || purged[0] != "nativewg:awg55" || purged[1] != "kernel:awg56" {
		t.Fatalf("expected purge for nativewg:awg55 and kernel:awg56, got %v", purged)
	}
}

func TestWarpOps_ProtonSwapManagedAndSystem(t *testing.T) {
	ctx := context.Background()
	pkOld := base64.StdEncoding.EncodeToString(bytes.Repeat([]byte{0x31}, 32))
	pkNew := base64.StdEncoding.EncodeToString(bytes.Repeat([]byte{0x32}, 32))

	ops, svc, store, _ := newWarpOpsHarness(t, map[string]tunnel.State{
		"awg51": tunnel.StateRunning,
		"awg52": tunnel.StateRunning,
	})
	seedWarpTunnel(t, store, "awg52", "nativewg")
	seedTunnel(t, store, &storage.AWGTunnel{
		ID:      "awg51",
		Name:    "Proton NL #1",
		Enabled: true,
		Backend: "nativewg",
		Interface: storage.AWGInterface{
			PrivateKey: "gZwP6wviWSsSUhp4AbX0iLuzKKVVTwlB5asMAQ+BWBE=",
			Address:    "10.2.0.2/32",
			MTU:        1220,
		},
		Peer: storage.AWGPeer{
			PublicKey:           pkOld,
			Endpoint:            "185.107.56.10:51820",
			AllowedIPs:          []string{"0.0.0.0/0"},
			PersistentKeepalive: "25",
		},
	})
	ops.ProtonLookup = func(mode warpscout.TargetMode, id, _, addrV4 string) (bool, string, string) {
		if (mode == warpscout.TargetNative && id == "awg51" && addrV4 == warpscout.ProtonDefaultIPv4) ||
			(mode == warpscout.TargetSystem && id == "Wireguard6") {
			return true, "NL-FREE#1", "NL"
		}
		return false, "", ""
	}

	// Managed Proton tunnel: WARP swap must fail with ErrNotWarp
	if err := ops.SwapEndpoint(ctx, warpscout.TargetNative, "awg51", "162.159.192.1:2408", warpscout.SwapOptions{}); !errors.Is(err, warpscout.ErrNotWarp) {
		t.Fatalf("expected ErrNotWarp when swapping Proton tunnel in WARP mode, got %v", err)
	}
	// Managed WARP tunnel: Proton swap must fail with ErrNotProton
	if err := ops.SwapEndpoint(ctx, warpscout.TargetNative, "awg52", "185.107.56.20:51820", warpscout.SwapOptions{VerifyMode: warpscout.VerifyModeProton, PeerPublicKey: pkNew}); !errors.Is(err, warpscout.ErrNotProton) {
		t.Fatalf("expected ErrNotProton when swapping WARP tunnel in Proton mode, got %v", err)
	}
	// Managed Proton swap updates both endpoint and Peer.PublicKey AND restarts NativeWG
	// so NDMS sends peer `connect` for the newly created peer key.
	if err := ops.SwapEndpoint(ctx, warpscout.TargetNative, "awg51", "185.107.56.20:443", warpscout.SwapOptions{
		VerifyMode:    warpscout.VerifyModeProton,
		PeerPublicKey: pkNew,
	}); err != nil {
		t.Fatalf("managed Proton SwapEndpoint: %v", err)
	}
	got51, _ := store.Get("awg51")
	if got51.Peer.Endpoint != "185.107.56.20:443" || got51.Peer.PublicKey != pkNew {
		t.Fatalf("managed Proton peer not updated: ep=%q key=%q", got51.Peer.Endpoint, got51.Peer.PublicKey)
	}
	if svc.restartCalls != 1 {
		t.Fatalf("expected NativeWG restart on Peer.PublicKey change, got restartCalls=%d", svc.restartCalls)
	}

	// System Proton swap uses ReplaceClientPeer preserving RC comment and connect via,
	// and never pins direct tunnels to runtime WAN (PPPoE0).
	fg := ndmsquery.NewFakeGetter()
	fg.SetJSON("/show/interface/", `{"Wireguard6":{"id":"Wireguard6","type":"Wireguard"},"Wireguard7":{"id":"Wireguard7","type":"Wireguard"}}`)
	fg.SetRC("Wireguard6", `{"description":"Proton Sys","wireguard":{"peer":[{"key":"`+pkOld+`","comment":"proton-peer","endpoint":{"address":"185.107.56.10:51820"},"connect":{"via":"Wireguard3"}}]}}`)
	fg.SetRC("Wireguard7", `{"description":"Proton Direct","wireguard":{"peer":[{"key":"`+pkOld+`","comment":"proton-direct","endpoint":{"address":"185.107.56.10:51820"},"connect":true}]}}`)
	queries := ndmsquery.NewQueries(ndmsquery.Deps{Getter: fg, Logger: ndmsquery.NopLogger()})
	poster := &protonFakePoster{}
	saver := ndmscommand.NewSaveCoordinator(poster, nil, time.Hour, time.Hour, 0, nil)
	ops.Queries = queries
	ops.Commands = &ndmscommand.Commands{
		Wireguard: ndmscommand.NewWireguardCommands(poster, saver, queries),
	}
	ops.ProtonLookup = func(mode warpscout.TargetMode, id, _, addrV4 string) (bool, string, string) {
		if (mode == warpscout.TargetNative && id == "awg51" && addrV4 == warpscout.ProtonDefaultIPv4) ||
			(mode == warpscout.TargetSystem && (id == "Wireguard6" || id == "Wireguard7")) {
			return true, "NL-FREE#1", "NL"
		}
		return false, "", ""
	}
	ops.System = &stubSystemInventorySvc{
		stubSystemTunnelSvc: &stubSystemTunnelSvc{},
		tunnels: []ndms.SystemWireguardTunnel{
			{
				ID:            "Wireguard6",
				Description:   "Proton Sys",
				Status:        "up",
				InterfaceName: "nwg6",
				Address:       "10.2.0.2/32",
				Peer: &ndms.WireguardPeerInfo{
					PublicKey: pkOld,
					Endpoint:  "185.107.56.10:51820",
					Via:       "Wireguard3",
				},
			},
			{
				ID:            "Wireguard7",
				Description:   "Proton Direct",
				Status:        "up",
				InterfaceName: "nwg7",
				Address:       "10.2.0.2/32",
				Peer: &ndms.WireguardPeerInfo{
					PublicKey: pkOld,
					Endpoint:  "185.107.56.10:51820",
					Via:       "PPPoE0",
				},
			},
		},
	}

	if err := ops.SwapEndpoint(ctx, warpscout.TargetSystem, "Wireguard6", "185.107.56.20:443", warpscout.SwapOptions{
		VerifyMode:    warpscout.VerifyModeProton,
		PeerPublicKey: pkNew,
	}); err != nil {
		t.Fatalf("system Proton SwapEndpoint: %v", err)
	}
	poster.mu.Lock()
	joined := strings.Join(poster.payloads, "\n")
	poster.payloads = nil
	poster.mu.Unlock()
	if !strings.Contains(joined, pkOld) || !strings.Contains(joined, `"no":true`) ||
		!strings.Contains(joined, pkNew) || !strings.Contains(joined, "185.107.56.20:443") ||
		!strings.Contains(joined, "Wireguard3") || !strings.Contains(joined, "proton-peer") {
		t.Fatalf("unexpected ReplaceClientPeer RCI payload: %s", joined)
	}

	// Direct system tunnel (runtime Via="PPPoE0", RC connect:true) must NOT pin to PPPoE0
	if err := ops.SwapEndpoint(ctx, warpscout.TargetSystem, "Wireguard7", "185.107.56.20:443", warpscout.SwapOptions{
		VerifyMode:    warpscout.VerifyModeProton,
		PeerPublicKey: pkNew,
	}); err != nil {
		t.Fatalf("system direct Proton SwapEndpoint: %v", err)
	}
	poster.mu.Lock()
	directPayload := strings.Join(poster.payloads, "\n")
	poster.mu.Unlock()
	if strings.Contains(directPayload, "PPPoE0") || !strings.Contains(directPayload, `"connect":true`) {
		t.Fatalf("direct system swap must emit connect:true without pinning PPPoE0, got: %s", directPayload)
	}

	// Stopped system WARP tunnel on a slot with a stale ProtonLookup match must be reclassified
	// as WARP (IsWarp=true, IsProton=false) and reject Proton swap with ErrNotProton.
	fg.SetJSON("/show/interface/", `{"Wireguard6":{"id":"Wireguard6","type":"Wireguard"},"Wireguard7":{"id":"Wireguard7","type":"Wireguard"},"Wireguard8":{"id":"Wireguard8","type":"Wireguard","state":"down"}}`)
	fg.SetRC("Wireguard8", `{"description":"WARP Stopped","wireguard":{"peer":[{"key":"`+warpscout.WarpPeerPublicKey+`","endpoint":{"address":"162.159.192.1:2408"},"connect":true}]}}`)
	ops.ProtonLookup = func(mode warpscout.TargetMode, id, _, addrV4 string) (bool, string, string) {
		if mode == warpscout.TargetSystem && id == "Wireguard8" {
			return true, "STALE-PROTON", "NL"
		}
		return false, "", ""
	}
	ops.System = &stubSystemInventorySvc{
		stubSystemTunnelSvc: &stubSystemTunnelSvc{},
		tunnels: []ndms.SystemWireguardTunnel{
			{
				ID:            "Wireguard8",
				Description:   "WARP Stopped",
				Status:        "down",
				InterfaceName: "nwg8",
			},
		},
	}
	ref8, err := ops.Get(ctx, warpscout.TargetSystem, "Wireguard8")
	if err != nil {
		t.Fatalf("Get stopped WARP Wireguard8: %v", err)
	}
	if !ref8.IsWarp || ref8.IsProton || ref8.ProtonServer != "" {
		t.Fatalf("expected stopped system WARP reclassified as IsWarp=true, IsProton=false, got %+v", ref8)
	}
	if err := ops.SwapEndpoint(ctx, warpscout.TargetSystem, "Wireguard8", "185.107.56.20:443", warpscout.SwapOptions{
		VerifyMode:    warpscout.VerifyModeProton,
		PeerPublicKey: pkNew,
	}); !errors.Is(err, warpscout.ErrNotProton) {
		t.Fatalf("expected ErrNotProton when Proton-swapping stopped system WARP tunnel, got %v", err)
	}
}

type rewriteHostRT struct {
	target *url.URL
	base   http.RoundTripper
}

func (rt *rewriteHostRT) RoundTrip(r *http.Request) (*http.Response, error) {
	clone := r.Clone(r.Context())
	clone.URL.Scheme = rt.target.Scheme
	clone.URL.Host = rt.target.Host
	return rt.base.RoundTrip(clone)
}

func TestWarpScoutHandler_ProtonEndpoints(t *testing.T) {
	pk1 := base64.StdEncoding.EncodeToString(bytes.Repeat([]byte{0x41}, 32))
	ts := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		switch r.URL.Path {
		case "/api/proton/session":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"ok":      true,
				"session": map[string]any{"uid": "u1", "accessToken": "a1", "refreshToken": "r1"},
			})
		case "/api/proton/certificate":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"ok": true,
				"certificate": map[string]any{
					"expirationTime": time.Now().Add(365 * 24 * time.Hour).Unix(),
					"refreshTime":    time.Now().Add(180 * 24 * time.Hour).Unix(),
				},
			})
		case "/api/proton/servers":
			_ = json.NewEncoder(w).Encode(map[string]any{
				"ok": true,
				"servers": []map[string]any{{
					"id": "srv-nl-1", "name": "NL-FREE#1", "exitCountry": "NL", "city": "Amsterdam",
					"tier": 0, "load": 21, "status": 1, "entryIp": "185.107.56.10", "publicKey": pk1,
				}},
			})
		default:
			http.NotFound(w, r)
		}
	}))
	defer ts.Close()
	targetURL, _ := url.Parse(ts.URL)
	hc := &http.Client{Transport: &rewriteHostRT{target: targetURL, base: ts.Client().Transport}}

	wsStore, err := warpscout.NewStore(t.TempDir(), apiPlainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	svc := warpscout.New(warpscout.Deps{
		Store: wsStore,
		HTTP:  func(string) (*http.Client, error) { return hc, nil },
		ProtonPinger: func(_ context.Context, iface string, ips []string) (map[string]int, error) {
			out := make(map[string]int, len(ips))
			for _, ip := range ips {
				out[ip] = 64
			}
			return out, nil
		},
	})
	t.Cleanup(svc.Stop)
	h := NewWarpScoutHandler(svc, nil)

	// Export and Ping without account -> PROTON_NO_ACCOUNT (409)
	rec := httptest.NewRecorder()
	h.ProtonExport(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/proton/export", bytes.NewBufferString(`{"serverId":"srv-nl-1"}`)))
	if rec.Code != http.StatusConflict || !strings.Contains(rec.Body.String(), "PROTON_NO_ACCOUNT") {
		t.Fatalf("expected 409 PROTON_NO_ACCOUNT, got %d %s", rec.Code, rec.Body.String())
	}
	rec = httptest.NewRecorder()
	h.ProtonPing(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/proton/ping", nil))
	if rec.Code != http.StatusConflict || !strings.Contains(rec.Body.String(), "PROTON_NO_ACCOUNT") {
		t.Fatalf("expected 409 PROTON_NO_ACCOUNT for ProtonPing, got %d %s", rec.Code, rec.Body.String())
	}

	// Connect with empty body
	rec = httptest.NewRecorder()
	h.ProtonConnect(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/proton/connect", nil))
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), "NL-FREE#1") {
		t.Fatalf("ProtonConnect failed: %d %s", rec.Code, rec.Body.String())
	}

	// Servers refresh
	rec = httptest.NewRecorder()
	h.ProtonServers(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/proton/servers", bytes.NewBufferString(`{}`)))
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), "185.107.56.10") {
		t.Fatalf("ProtonServers failed: %d %s", rec.Code, rec.Body.String())
	}

	// Ping cached servers
	rec = httptest.NewRecorder()
	h.ProtonPing(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/proton/ping", bytes.NewBufferString(`{"ifname":"opkgtun11"}`)))
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"pingMs":64`) || !strings.Contains(rec.Body.String(), `"pingIface":"opkgtun11"`) {
		t.Fatalf("ProtonPing failed: %d %s", rec.Code, rec.Body.String())
	}

	// Export valid server
	rec = httptest.NewRecorder()
	h.ProtonExport(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/proton/export", bytes.NewBufferString(`{"serverId":"srv-nl-1","port":443,"protocol":"wg"}`)))
	if rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), "185.107.56.10:443") {
		t.Fatalf("ProtonExport failed: %d %s", rec.Code, rec.Body.String())
	}

	// Export unknown server -> PROTON_NO_SERVER
	rec = httptest.NewRecorder()
	h.ProtonExport(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/proton/export", bytes.NewBufferString(`{"serverId":"missing"}`)))
	if rec.Code != http.StatusNotFound || !strings.Contains(rec.Body.String(), "PROTON_NO_SERVER") {
		t.Fatalf("expected 404 PROTON_NO_SERVER, got %d %s", rec.Code, rec.Body.String())
	}

	// Reissue
	rec = httptest.NewRecorder()
	h.ProtonReissue(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/proton/reissue", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("ProtonReissue failed: %d %s", rec.Code, rec.Body.String())
	}

	// Delete
	rec = httptest.NewRecorder()
	h.ProtonDelete(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/proton/delete", nil))
	if rec.Code != http.StatusOK || wsStore.ProtonAccount() != nil {
		t.Fatalf("ProtonDelete failed: %d %s", rec.Code, rec.Body.String())
	}

	// Upstream 502 across all transports -> HTTP 502 PROTON_API_UNAVAILABLE
	tsDown := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.WriteHeader(http.StatusBadGateway)
		_, _ = w.Write([]byte("bad gateway"))
	}))
	defer tsDown.Close()
	downURL, _ := url.Parse(tsDown.URL)
	downHC := &http.Client{Transport: &rewriteHostRT{target: downURL, base: tsDown.Client().Transport}}
	svcDown := warpscout.New(warpscout.Deps{
		Store: wsStore,
		HTTP:  func(string) (*http.Client, error) { return downHC, nil },
	})
	t.Cleanup(svcDown.Stop)
	hDown := NewWarpScoutHandler(svcDown, nil)
	rec = httptest.NewRecorder()
	hDown.ProtonConnect(rec, httptest.NewRequest(http.MethodPost, "/api/warpscout/proton/connect", nil))
	if rec.Code != http.StatusBadGateway || !strings.Contains(rec.Body.String(), "PROTON_API_UNAVAILABLE") {
		t.Fatalf("expected 502 PROTON_API_UNAVAILABLE on upstream 502, got %d %s", rec.Code, rec.Body.String())
	}
}
