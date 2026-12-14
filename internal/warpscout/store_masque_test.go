package warpscout

import (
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
