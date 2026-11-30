package server

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/auth"
	"github.com/hoaxisr/awg-manager/internal/backup"
	"github.com/hoaxisr/awg-manager/internal/warpscout"
)

// После восстановления из резервной копии (маркер post-restore) «WARP Сканер»
// не пишет warpscout.json: до перезапуска демона состояние из памяти легло бы
// поверх восстановленного файла.
func TestWarpScout_NoWritesAfterRestore(t *testing.T) {
	s, _ := newGuardServer(t)
	s.registerRoutes(http.NewServeMux())
	if s.warpScout == nil {
		t.Fatal("сервис WARP Сканер не собран")
	}
	t.Cleanup(s.warpScout.Stop)
	cfg := warpscout.Config{AWG: warpscout.AWGParams{SignatureProfile: "none"}}
	if _, err := s.warpScout.SaveConfig(context.Background(), cfg); err != nil {
		t.Fatalf("до восстановления запись должна проходить: %v", err)
	}
	if err := backup.WritePostRestoreMarker(s.settings.DataDir()); err != nil {
		t.Fatal(err)
	}
	if _, err := s.warpScout.SaveConfig(context.Background(), cfg); !errors.Is(err, warpscout.ErrFrozen) {
		t.Fatalf("после восстановления запись должна отклоняться, err=%v", err)
	}
}

func TestKmodVersionAtLeast(t *testing.T) {
	cases := []struct {
		ver  string
		want bool
	}{
		{"3.1.20260906", true},
		{"v3.1.0", true},
		{"3.2", true},
		{"4.0.0", true},
		{"3.1-rc1", true},
		{"3.0.20260812", false},
		{"3.0", false},
		{"2.0.1", false},
		{"1.0.0", false},
		{"", false},
		{"invalid", false},
		{"3.x", false},
	}
	for _, tc := range cases {
		if got := kmodVersionAtLeast(tc.ver, 3, 1); got != tc.want {
			t.Errorf("kmodVersionAtLeast(%q, 3, 1) = %v, want %v", tc.ver, got, tc.want)
		}
	}
}

func TestWarpScout_ProtonRoutesGuardedAndWired(t *testing.T) {
	s, sessions := newGuardServer(t)
	mux := http.NewServeMux()
	s.registerRoutes(mux)
	if s.warpScout == nil {
		t.Fatal("сервис WARP Сканер не собран")
	}
	t.Cleanup(s.warpScout.Stop)

	token, err := sessions.Create("admin")
	if err != nil {
		t.Fatal(err)
	}

	routes := []string{
		"/api/warpscout/proton/connect",
		"/api/warpscout/proton/servers",
		"/api/warpscout/proton/ping",
		"/api/warpscout/proton/reissue",
		"/api/warpscout/proton/delete",
		"/api/warpscout/proton/apply",
		"/api/warpscout/proton/export",
		"/api/warpscout/proton/custom/import",
		"/api/warpscout/proton/custom/update",
		"/api/warpscout/proton/custom/delete",
	}
	for _, p := range routes {
		unauthReq := httptest.NewRequest(http.MethodPost, p, nil)
		unauthRec := httptest.NewRecorder()
		mux.ServeHTTP(unauthRec, unauthReq)
		if unauthRec.Code != http.StatusUnauthorized {
			t.Fatalf("%s без сессии: code=%d, хотим 401", p, unauthRec.Code)
		}

		// С валидной сессией маршрут должен доходить до обработчика (не 404/405).
		authReq := httptest.NewRequest(http.MethodPost, p, strings.NewReader("{bad"))
		authReq.AddCookie(&http.Cookie{Name: auth.SessionCookie, Value: token})
		authRec := httptest.NewRecorder()
		mux.ServeHTTP(authRec, authReq)
		if authRec.Code == http.StatusNotFound || authRec.Code == http.StatusMethodNotAllowed {
			t.Fatalf("%s с сессией: code=%d, обработчик не подключён", p, authRec.Code)
		}
	}
}

type serverPlainCipher struct{}

func (serverPlainCipher) Encrypt(s string) (string, error) { return "p:" + s, nil }
func (serverPlainCipher) Decrypt(s string) (string, error) {
	return strings.TrimPrefix(s, "p:"), nil
}

func TestWarpScout_ProtonLookupMatchesCustomSubnet(t *testing.T) {
	s, _ := newGuardServer(t)
	s.registerRoutes(http.NewServeMux())
	t.Cleanup(s.warpScout.Stop)

	priv, pub, _, err := warpscout.GenerateProtonKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	peerPub := strings.Repeat("A", 43) + "="
	if _, err := s.warpScout.ProtonImportCustomConfigs(warpscout.ProtonCustomImportRequest{
		Items: []warpscout.ProtonCustomImportItem{
			{
				Name:        "Custom 10.9",
				ExitCountry: "DE",
				Conf:        "[Interface]\nPrivateKey = " + priv + "\nAddress = 10.9.0.2/32\n[Peer]\nPublicKey = " + peerPub + "\nEndpoint = 185.10.1.1:51820\n",
			},
		},
	}); err != nil {
		t.Fatal(err)
	}

	st := s.warpScout.State()
	if len(st.Proton.CustomConfigs) != 1 {
		t.Fatalf("ожидали 1 импортированный custom-конфиг: %+v", st.Proton)
	}
	memStore, err := warpscout.NewStore(t.TempDir(), serverPlainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := memStore.UpsertProtonCustomConfigs([]warpscout.ProtonCustomConfig{{
		ID: "cc-1", Name: "Custom DE", ServerName: "DE#1", ExitCountry: "DE",
		PublicKey: pub, AddressV4: "10.9.0.2/32", PeerPublicKey: peerPub, Endpoint: "185.10.1.1:51820", EntryIP: "185.10.1.1", Port: 51820,
	}}); err != nil {
		t.Fatal(err)
	}
	ok, srvName, cc := matchProtonTunnel(memStore, warpscout.TargetNative, "awg99", pub, "10.9.0.2")
	if !ok || srvName != "DE#1" || cc != "DE" {
		t.Fatalf("matchProtonTunnel должен распознать custom-конфиг по ключу и подсети 10.9.0.2: ok=%v srv=%q cc=%q", ok, srvName, cc)
	}
	if okBad, _, _ := matchProtonTunnel(memStore, warpscout.TargetNative, "awg99", pub, "10.9.0.99"); okBad {
		t.Fatalf("matchProtonTunnel не должен принимать туннель с чужим IPv4")
	}
	// Не-custom без совпадения 10.2.0.2 должен отклоняться, а записанный custom-туннель с новым IP — приниматься.
	if err := memStore.UpsertProtonTunnel(warpscout.ProtonTunnelRecord{
		TunnelMode: warpscout.TargetNative, TunnelID: "awg99", Source: warpscout.ProtonSourceCustom,
		CustomConfigID: "cc-1", PublicKey: pub, ServerName: "DE#1", ExitCountry: "DE",
	}); err != nil {
		t.Fatal(err)
	}
	okRec, srvRec, ccRec := matchProtonTunnel(memStore, warpscout.TargetNative, "awg99", pub, "10.9.0.2")
	if !okRec || srvRec != "DE#1" || ccRec != "DE" {
		t.Fatalf("matchProtonTunnel обязан узнавать записанный custom-туннель c 10.9.0.2: ok=%v", okRec)
	}

	// R2 #4: Два custom-конфига с одинаковым LocalPublicKey, но разными AddressV4 без ProtonTunnelRecord —
	// matchProtonTunnel обязан проверять все конфиги с этим ключом, а не только первый.
	memShared, err := warpscout.NewStore(t.TempDir(), serverPlainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	peerPub2 := strings.Repeat("B", 43) + "="
	if _, err := memShared.UpsertProtonCustomConfigs([]warpscout.ProtonCustomConfig{
		{ID: "cc-a", Name: "NL A", ServerName: "NL#1", ExitCountry: "NL", PublicKey: pub, AddressV4: "10.2.0.2/32", PeerPublicKey: peerPub, Endpoint: "185.10.1.1:51820", EntryIP: "185.10.1.1", Port: 51820},
		{ID: "cc-b", Name: "SE B", ServerName: "SE#2", ExitCountry: "SE", PublicKey: pub, AddressV4: "10.11.0.2/32", PeerPublicKey: peerPub2, Endpoint: "185.10.2.2:443", EntryIP: "185.10.2.2", Port: 443},
	}); err != nil {
		t.Fatal(err)
	}
	okSharedB, srvB, ccB := matchProtonTunnel(memShared, warpscout.TargetSystem, "Wireguard7", pub, "10.11.0.2")
	if !okSharedB || srvB != "SE#2" || ccB != "SE" {
		t.Fatalf("matchProtonTunnel обязан находить второй конфиг SE#2 (10.11.0.2) при общем ключе, got ok=%v srv=%q cc=%q", okSharedB, srvB, ccB)
	}
}
