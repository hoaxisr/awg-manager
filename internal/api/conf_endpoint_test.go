package api

import (
	"net/http"
	"net/http/httptest"
	"net/url"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// ?endpoint= уходит в .conf дословно: обе ручки принимают только хост.
func TestPeerConf_EndpointQueryIsHost(t *testing.T) {
	sh, store, _, _, _, fg := newServersSubnetHarnessFG(t, `[]`, `[]`, "")
	fg.SetJSON("/show/interface/", `{
		"Wireguard0":{"id":"Wireguard0","type":"Wireguard","description":"Wireguard VPN Server","state":"up","address":"10.9.0.1","mask":"255.255.255.0","wireguard":{"public-key":"S0","listen-port":51820,"peer":[{"public-key":"`+peerFixturePubKey+`"}]}},
		"Wireguard7":{"id":"Wireguard7","type":"Wireguard","description":"","state":"up","address":"10.7.0.1","mask":"255.255.255.0","wireguard":{"public-key":"S7","listen-port":51827,"peer":[{"public-key":"PUB"}]}}}`)
	fg.SetRC("Wireguard7", `{"wireguard":{}}`)
	if err := store.SetServerPeerSecret("Wireguard0", peerFixturePubKey, storage.ServerPeerSecret{PrivateKey: "P", TunnelIP: "10.9.0.2/32"}); err != nil {
		t.Fatal(err)
	}
	if err := store.AddManagedServer(storage.ManagedServer{InterfaceName: "Wireguard7", Address: "10.7.0.1", Mask: "255.255.255.0", ListenPort: 51827,
		Peers: []storage.ManagedPeer{{PublicKey: "PUB", PrivateKey: "P", TunnelIP: "10.7.0.2/32"}}}); err != nil {
		t.Fatal(err)
	}
	mh := NewManagedServerHandler(sh.managedSvc, nil)
	for name, call := range map[string]http.HandlerFunc{
		"сервер панели":    func(w http.ResponseWriter, r *http.Request) { mh.PeerConf(w, r, "Wireguard7", "PUB") },
		"системный сервер": func(w http.ResponseWriter, r *http.Request) { sh.ServerPeerConf(w, r, "Wireguard0", peerFixturePubKey) },
	} {
		get := func(endpoint string) *httptest.ResponseRecorder {
			rr := httptest.NewRecorder()
			call(rr, httptest.NewRequest(http.MethodGet, "/conf?endpoint="+url.QueryEscape(endpoint), nil))
			return rr
		}
		for _, bad := range []string{"198.51.100.1\nPostUp = id", "198.51.100.1:51820", "not a host"} {
			if rr := get(bad); rr.Code != http.StatusBadRequest || strings.Contains(rr.Body.String(), "PrivateKey") {
				t.Errorf("%s, %q: ответ %d %s", name, bad, rr.Code, rr.Body.String())
			}
		}
		for in, want := range map[string]string{"127.0.0.1": "Endpoint = 127.0.0.1:", "[2001:db8::1]": "Endpoint = [2001:db8::1]:"} {
			if rr := get(in); rr.Code != http.StatusOK || !strings.Contains(rr.Body.String(), want) {
				t.Errorf("%s, %q: ответ %d %s", name, in, rr.Code, rr.Body.String())
			}
		}
	}
}
