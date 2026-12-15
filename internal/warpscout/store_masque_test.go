package warpscout

import (
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func TestStore_MasqueAccountAndTunnelsEncryptedRoundTrip(t *testing.T) {
	dir := t.TempDir()
	cipher := NewLocalCipher(dir)
	st, err := NewStore(dir, cipher)
	if err != nil {
		t.Fatalf("NewStore: %v", err)
	}

	acct := &MasqueAccount{
		ID:             "reg-123",
		Token:          "secret-token-xyz",
		PrivateKey:     "secret-ecdsa-key-base64",
		License:        "secret-warp-plus-key",
		EndpointPubKey: "-----BEGIN PUBLIC KEY-----\nMFkw\n-----END PUBLIC KEY-----",
		EndpointV4:     MasqueDefaultH3Endpoint,
		EndpointH2V4:   MasqueDefaultH2Endpoint,
		AddressV4:      "172.16.0.2",
		AddressV6:      "2606:4700:110::2",
		WarpPlus:       true,
		CreatedAt:      time.Now().UTC().Truncate(time.Second),
	}
	if err := st.SaveMasqueAccount(acct); err != nil {
		t.Fatalf("SaveMasqueAccount: %v", err)
	}

	tun := MasqueTunnel{
		ID:        "masque-a1b2c3",
		Name:      "WARP MASQUE HEL",
		Enabled:   true,
		OpkgIndex: 12,
		Iface:     "opkgtun12",
		NDMSName:  "OpkgTun12",
		NDMSDesc:  "WARP MASQUE HEL",
		AddressV4: "172.16.0.2",
		Endpoint:  "162.159.198.1:443",
		Masque: MasqueParams{
			Transport: MasqueTransportHTTP3,
			SNI:       "yandex.ru",
			Port:      443,
		},
		Account:   *acct,
		CreatedAt: time.Now().UTC().Truncate(time.Second),
	}
	if err := st.SaveMasqueTunnel(tun); err != nil {
		t.Fatalf("SaveMasqueTunnel: %v", err)
	}

	raw, err := os.ReadFile(filepath.Join(dir, FileName))
	if err != nil {
		t.Fatal(err)
	}
	body := string(raw)
	for _, secret := range []string{"secret-token-xyz", "secret-ecdsa-key-base64", "secret-warp-plus-key"} {
		if strings.Contains(body, secret) {
			t.Fatalf("plaintext secret %q leaked into warpscout.json", secret)
		}
	}

	st2, err := NewStore(dir, cipher)
	if err != nil {
		t.Fatalf("reload NewStore: %v", err)
	}
	gotAcct := st2.MasqueAccount()
	if gotAcct == nil || gotAcct.Token != acct.Token || gotAcct.PrivateKey != acct.PrivateKey || gotAcct.License != acct.License || !gotAcct.HasToken {
		t.Fatalf("reloaded MasqueAccount mismatch: %+v", gotAcct)
	}
	gotTuns := st2.MasqueTunnels()
	if len(gotTuns) != 1 || gotTuns[0].ID != tun.ID || gotTuns[0].Account.PrivateKey != acct.PrivateKey || gotTuns[0].Masque.SNI != "yandex.ru" {
		t.Fatalf("reloaded MasqueTunnels mismatch: %+v", gotTuns)
	}

	if err := st2.DeleteMasqueTunnel(tun.ID); err != nil {
		t.Fatalf("DeleteMasqueTunnel: %v", err)
	}
	if got := st2.MasqueTunnels(); len(got) != 0 {
		t.Fatalf("expected 0 masque tunnels after delete, got %d", len(got))
	}
}

func TestNormalizeFilters_MasquePreserved(t *testing.T) {
	f := normalizeFilters(Filters{
		Protocol:        ProtocolMasque,
		MasqueTransport: "HTTP2",
		MasqueSNIPreset: "ru",
		MasqueSNI:       " yandex.ru ",
	})
	if f.Protocol != ProtocolMasque || f.MasqueTransport != MasqueTransportHTTP2 || f.MasqueSNIPreset != "ru_whitelist" || f.MasqueSNI != "yandex.ru" {
		t.Fatalf("unexpected normalized MASQUE filters: %+v", f)
	}
}

func TestStore_SaveMasqueAccountRollsBackOnFailure(t *testing.T) {
	dir := t.TempDir()
	st, err := NewStore(dir, NewLocalCipher(dir))
	if err != nil {
		t.Fatalf("NewStore: %v", err)
	}
	orig := &MasqueAccount{
		ID:             "acct-orig",
		Token:          "tok-orig",
		PrivateKey:     "priv-orig",
		EndpointPubKey: "pub-orig",
		AddressV4:      "172.16.0.2",
	}
	if err := st.SaveMasqueAccount(orig); err != nil {
		t.Fatalf("SaveMasqueAccount orig: %v", err)
	}

	st.Frozen = func() bool { return true }
	if err := st.SaveMasqueAccount(nil); err == nil {
		t.Fatal("expected ErrFrozen on delete")
	}
	if got := st.MasqueAccount(); got == nil || got.ID != "acct-orig" {
		t.Fatalf("expected original account preserved after failed delete, got %+v", got)
	}
	if err := st.SaveMasqueAccount(&MasqueAccount{
		ID:             "acct-new",
		Token:          "tok-new",
		PrivateKey:     "priv-new",
		EndpointPubKey: "pub-new",
		AddressV4:      "172.16.0.3",
	}); err == nil {
		t.Fatal("expected ErrFrozen on overwrite")
	}
	if got := st.MasqueAccount(); got == nil || got.ID != "acct-orig" {
		t.Fatalf("expected original account preserved after failed overwrite, got %+v", got)
	}
}

func TestStore_UnreadableMasqueTunnelsPreservedAndDeletable(t *testing.T) {
	dir1 := t.TempDir()
	cipher1 := NewLocalCipher(dir1)
	st1, err := NewStore(dir1, cipher1)
	if err != nil {
		t.Fatalf("NewStore dir1: %v", err)
	}
	acct := MasqueAccount{
		ID:             "reg-unreadable-1",
		Token:          "tok-secret",
		PrivateKey:     "priv-secret",
		EndpointPubKey: "pub-pem",
		AddressV4:      "172.16.0.3",
		WarpPlus:       true,
	}
	if err := st1.SaveMasqueAccount(&acct); err != nil {
		t.Fatal(err)
	}
	tun := MasqueTunnel{
		ID:           "masque-unr-1",
		Name:         "WARP MASQUE FRA",
		Enabled:      true,
		DefaultRoute: false,
		OpkgIndex:    14,
		Iface:        "opkgtun14",
		NDMSName:     "OpkgTun14",
		NDMSDesc:     "WARP MASQUE FRA",
		AddressV4:    "172.16.0.3",
		Endpoint:     "162.159.198.2:443",
		Masque:       MasqueParams{Transport: MasqueTransportHTTP2, SNI: "yandex.ru", Port: 443},
		Account:      acct,
	}
	if err := st1.SaveMasqueTunnel(tun); err != nil {
		t.Fatal(err)
	}

	// Simulate restore on another router: copy warpscout.json without .warpscout-key.
	dir2 := t.TempDir()
	raw, err := os.ReadFile(filepath.Join(dir1, FileName))
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(dir2, FileName), raw, 0o600); err != nil {
		t.Fatal(err)
	}
	st2, err := NewStore(dir2, NewLocalCipher(dir2))
	if err != nil {
		t.Fatalf("NewStore dir2: %v", err)
	}
	if !st2.MasqueAccountUnreadable() {
		t.Fatal("expected MasqueAccountUnreadable=true after key change")
	}
	got := st2.MasqueTunnels()
	if len(got) != 1 {
		t.Fatalf("expected unreadable tunnel preserved in MasqueTunnels, got %d", len(got))
	}
	u := got[0]
	if !u.Unreadable || u.Enabled || u.DefaultRoute || u.OpkgIndex != 14 || u.NDMSName != "OpkgTun14" || u.Name != "WARP MASQUE FRA" {
		t.Fatalf("unexpected unreadable tunnel metadata: %+v", u)
	}
	if u.Account.Token != "" || u.Account.PrivateKey != "" {
		t.Fatalf("expected unreadable tunnel secrets empty, got %+v", u.Account)
	}
	if err := st2.SaveMasqueTunnel(u); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("expected SaveMasqueTunnel to reject unreadable tunnel, got %v", err)
	}
	if err := st2.DeleteMasqueTunnel(u.ID); err != nil {
		t.Fatalf("DeleteMasqueTunnel unreadable failed: %v", err)
	}
	if gotAfter := st2.MasqueTunnels(); len(gotAfter) != 0 {
		t.Fatalf("expected 0 tunnels after deleting unreadable entry, got %d", len(gotAfter))
	}
	// Reload confirms disk entry is also removed.
	st3, err := NewStore(dir2, NewLocalCipher(dir2))
	if err != nil {
		t.Fatal(err)
	}
	if len(st3.MasqueTunnels()) != 0 {
		t.Fatalf("expected unreadable tunnel removed from disk, got %+v", st3.MasqueTunnels())
	}
}

func TestStore_MasqueTunnelLegacyDefaultRouteDefaultsTrue(t *testing.T) {
	dir := t.TempDir()
	cipher := NewLocalCipher(dir)
	st, err := NewStore(dir, cipher)
	if err != nil {
		t.Fatal(err)
	}
	if err := st.SaveMasqueTunnel(MasqueTunnel{
		ID: "masque-legacy", Name: "WARP MASQUE", DefaultRoute: false,
		OpkgIndex: 11, Iface: "opkgtun11", NDMSName: "OpkgTun11",
		Account: MasqueAccount{ID: "r1", Token: "t1", PrivateKey: "p1", EndpointPubKey: "pub"},
	}); err != nil {
		t.Fatal(err)
	}
	// Remove defaultRoute field from JSON to simulate pre-DefaultRoute saved state.
	p := filepath.Join(dir, FileName)
	raw, err := os.ReadFile(p)
	if err != nil {
		t.Fatal(err)
	}
	var doc map[string]any
	if err := json.Unmarshal(raw, &doc); err != nil {
		t.Fatal(err)
	}
	tuns := doc["masqueTunnels"].([]any)
	delete(tuns[0].(map[string]any), "defaultRoute")
	patched, _ := json.MarshalIndent(doc, "", "  ")
	if err := os.WriteFile(p, patched, 0o600); err != nil {
		t.Fatal(err)
	}

	st2, err := NewStore(dir, cipher)
	if err != nil {
		t.Fatal(err)
	}
	got, ok := st2.GetMasqueTunnel("masque-legacy")
	if !ok || !got.DefaultRoute {
		t.Fatalf("expected legacy MASQUE tunnel without defaultRoute field to default to true, got ok=%v tun=%+v", ok, got)
	}
}
