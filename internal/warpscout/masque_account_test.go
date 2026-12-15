package warpscout

import (
	"context"
	"crypto/x509"
	"encoding/base64"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestEnrollMasqueWithBase_AndWriteConfig(t *testing.T) {
	var gotPostKeyType, gotPostTunnelType string
	var gotPatchKey, gotPatchKeyType, gotPatchTunnelType string
	var gotUA, gotCFVer string

	const pemPub = "-----BEGIN PUBLIC KEY-----\nMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE1234567890abcdef\n-----END PUBLIC KEY-----"

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		gotUA = r.Header.Get("User-Agent")
		gotCFVer = r.Header.Get("CF-Client-Version")
		body, _ := io.ReadAll(r.Body)

		switch {
		case r.Method == http.MethodPost && r.URL.Path == "/reg":
			var req map[string]any
			_ = json.Unmarshal(body, &req)
			gotPostKeyType, _ = req["key_type"].(string)
			gotPostTunnelType, _ = req["tunnel_type"].(string)
			_ = json.NewEncoder(w).Encode(map[string]any{
				"id":    "aabbccdd-1122-3344-5566-778899aabbcc",
				"token": "tok-1",
			})
		case r.Method == http.MethodPatch && strings.HasPrefix(r.URL.Path, "/reg/"):
			if r.Header.Get("Authorization") != "Bearer tok-1" {
				http.Error(w, "unauthorized", http.StatusUnauthorized)
				return
			}
			var req map[string]any
			_ = json.Unmarshal(body, &req)
			gotPatchKey, _ = req["key"].(string)
			gotPatchKeyType, _ = req["key_type"].(string)
			gotPatchTunnelType, _ = req["tunnel_type"].(string)

			_ = json.NewEncoder(w).Encode(map[string]any{
				"id":           "aabbccdd-1122-3344-5566-778899aabbcc",
				"warp_enabled": true,
				"account":      map[string]any{"account_type": "free"},
				"config": map[string]any{
					"peers": []any{
						map[string]any{
							"public_key": pemPub,
							"endpoint": map[string]any{
								"v4": "162.159.198.1:0",
								"v6": "[2606:4700:103::1]:0",
							},
						},
					},
					"interface": map[string]any{
						"addresses": map[string]any{
							"v4": "172.16.0.2",
							"v6": "2606:4700:110::2",
						},
					},
				},
			})
		default:
			http.Error(w, "unexpected route "+r.URL.Path, http.StatusNotFound)
		}
	}))
	defer srv.Close()

	acct, err := enrollMasqueWithBase(context.Background(), srv.Client(), srv.URL)
	if err != nil {
		t.Fatalf("enrollMasqueWithBase: %v", err)
	}
	if gotUA != masqueUserAgent || gotCFVer != masqueClientVer {
		t.Fatalf("unexpected headers UA=%q CFVer=%q", gotUA, gotCFVer)
	}
	if gotPostKeyType != "curve25519" || gotPostTunnelType != "wireguard" {
		t.Fatalf("unexpected POST enrollment payload: key_type=%q tunnel_type=%q", gotPostKeyType, gotPostTunnelType)
	}
	if gotPatchKeyType != "secp256r1" || gotPatchTunnelType != "masque" {
		t.Fatalf("unexpected PATCH payload: key_type=%q tunnel_type=%q", gotPatchKeyType, gotPatchTunnelType)
	}

	pubDER, err := base64.StdEncoding.DecodeString(gotPatchKey)
	if err != nil {
		t.Fatalf("decode sent public key: %v", err)
	}
	if _, err := x509.ParsePKIXPublicKey(pubDER); err != nil {
		t.Fatalf("sent public key is not valid PKIX: %v", err)
	}
	privDER, err := base64.StdEncoding.DecodeString(acct.PrivateKey)
	if err != nil {
		t.Fatalf("decode stored private key: %v", err)
	}
	if _, err := x509.ParseECPrivateKey(privDER); err != nil {
		t.Fatalf("stored private key is not valid ECDSA DER: %v", err)
	}
	if acct.EndpointV4 != "162.159.198.1" || acct.EndpointH2V4 != MasqueDefaultH2Endpoint || acct.EndpointPubKey != pemPub {
		t.Fatalf("unexpected endpoints: %+v", acct)
	}

	cfgPath := filepath.Join(t.TempDir(), "usque.json")
	if err := WriteUsqueConfig(cfgPath, acct, "", ""); err != nil {
		t.Fatalf("WriteUsqueConfig: %v", err)
	}
	st, err := os.Stat(cfgPath)
	if err != nil {
		t.Fatal(err)
	}
	if st.Mode().Perm() != 0o600 {
		t.Fatalf("expected 0600 permissions, got %v", st.Mode().Perm())
	}
	raw, err := os.ReadFile(cfgPath)
	if err != nil {
		t.Fatal(err)
	}
	var parsed usqueConfigFile
	if err := json.Unmarshal(raw, &parsed); err != nil {
		t.Fatal(err)
	}
	if parsed.PrivateKey != acct.PrivateKey || parsed.AccessToken != acct.Token || parsed.EndpointPubKey != pemPub {
		t.Fatalf("written usque config mismatch: %+v", parsed)
	}
}

func TestValidateMasqueSNI(t *testing.T) {
	for _, good := range []string{"yandex.ru", "consumer-masque.cloudflareclient.com", "cdn.jsdelivr.net"} {
		if err := ValidateMasqueSNI(good); err != nil {
			t.Errorf("expected %q to be valid, got %v", good, err)
		}
	}
	for _, bad := range []string{"", "localhost", "-flag.ru", "a..b.ru", "yandex.ru;id", "foo bar.com", "foo/bar.com"} {
		if err := ValidateMasqueSNI(bad); err == nil {
			t.Errorf("expected %q to fail SNI validation", bad)
		}
	}
}

func TestEnrollMasqueWithBase_DeregistersOnPostPatchValidationFailure(t *testing.T) {
	const regID = "aabbccdd-1122-3344-5566-778899aabbcc"
	const regTok = "tok-rollback"

	cases := []struct {
		name      string
		patchResp map[string]any
	}{
		{
			name: "missing peer public key",
			patchResp: map[string]any{
				"id":     regID,
				"config": map[string]any{"peers": []any{}},
			},
		},
		{
			name: "invalid IPv4 address",
			patchResp: map[string]any{
				"id": regID,
				"config": map[string]any{
					"peers":     []any{map[string]any{"public_key": "PEM-KEY"}},
					"interface": map[string]any{"addresses": map[string]any{"v4": "not-an-ip"}},
				},
			},
		},
	}

	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			var deletedPath, deletedAuth string
			srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				switch {
				case r.Method == http.MethodPost && r.URL.Path == "/reg":
					_ = json.NewEncoder(w).Encode(map[string]any{"id": regID, "token": regTok})
				case r.Method == http.MethodPatch && r.URL.Path == "/reg/"+regID:
					_ = json.NewEncoder(w).Encode(tc.patchResp)
				case r.Method == http.MethodDelete && r.URL.Path == "/reg/"+regID:
					deletedPath = r.URL.Path
					deletedAuth = r.Header.Get("Authorization")
					w.WriteHeader(http.StatusNoContent)
				default:
					http.Error(w, "unexpected "+r.Method+" "+r.URL.Path, http.StatusNotFound)
				}
			}))
			defer srv.Close()

			if _, err := enrollMasqueWithBase(context.Background(), srv.Client(), srv.URL); err == nil {
				t.Fatalf("expected enrollMasqueWithBase to fail for %s", tc.name)
			}
			if deletedPath != "/reg/"+regID || deletedAuth != "Bearer "+regTok {
				t.Fatalf("expected DELETE /reg/%s with bearer token on failure, got path=%q auth=%q", regID, deletedPath, deletedAuth)
			}
		})
	}
}
