package api

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func getProfiles(h *SingboxRouterHandler) *httptest.ResponseRecorder {
	w := httptest.NewRecorder()
	h.DesyncProfiles(w, httptest.NewRequest(http.MethodGet, "/api/singbox/router/desync/profiles", nil))
	return w
}

func TestDesyncProfiles(t *testing.T) {
	marker := filepath.Join(t.TempDir(), "runs")
	fakeDesyncBinary(t, `echo run >> `+marker+`
echo '[{"number":1,"family":1,"name":"один","preset":"zapret-1","chain":[{"kind":"fake"}]},{"number":2,"family":1,"name":"два","preset":"zapret-2","chain":[]}]'`)
	h := &SingboxRouterHandler{}
	for range 2 {
		w := getProfiles(h)
		if w.Code != http.StatusOK {
			t.Fatalf("code %d: %s", w.Code, w.Body)
		}
		var body struct {
			Data []map[string]any `json:"data"`
		}
		if err := json.Unmarshal(w.Body.Bytes(), &body); err != nil {
			t.Fatal(err)
		}
		if len(body.Data) != 2 || len(body.Data[0]) != 3 || body.Data[1]["preset"] != "zapret-2" || body.Data[0]["name"] != "один" {
			t.Fatalf("data %v", body.Data)
		}
	}
	// Полный процесс awgm-box на каждое открытие формы роутеру не нужен.
	if runs, _ := os.ReadFile(marker); strings.Count(string(runs), "run") != 1 {
		t.Fatalf("binary ran %q", runs)
	}
	// Сменившийся бинарь перечитывается.
	if err := os.WriteFile(desyncBinary(), []byte("#!/bin/sh\necho '[]'\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	if w := getProfiles(h); !strings.Contains(w.Body.String(), `"data":[]`) {
		t.Fatalf("stale cache: %s", w.Body)
	}
}

func TestDesyncProfilesUnsupported(t *testing.T) {
	for name, body := range map[string]string{
		"old core":  `echo 'FATAL[0000] unknown command "profiles"' >&2; exit 1`,
		"too large": `head -c 3000000 /dev/zero`,
	} {
		t.Run(name, func(t *testing.T) {
			fakeDesyncBinary(t, body)
			if w := getProfiles(&SingboxRouterHandler{}); w.Code < 400 {
				t.Fatalf("code %d", w.Code)
			}
		})
	}
	t.Run("no binary", func(t *testing.T) {
		old := desyncBinary
		desyncBinary = func() string { return "/nonexistent/awgm-box" }
		defer func() { desyncBinary = old }()
		if w := getProfiles(&SingboxRouterHandler{}); w.Code < 400 {
			t.Fatalf("code %d", w.Code)
		}
	})
}
