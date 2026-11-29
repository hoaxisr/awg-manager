package api

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/firc"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

type mockV1GroupsDaemon struct {
	mu           sync.Mutex
	groups       []map[string]any
	putCalls     int
	lastPutBody  string
	injectFields bool
}

func startMockV1UnixFircd(t *testing.T, sockPath string) *mockV1GroupsDaemon {
	t.Helper()
	d := &mockV1GroupsDaemon{
		injectFields: true,
		groups: []map[string]any{
			{
				"id":        "g1",
				"name":      "YouTube",
				"interface": []string{"firc0"},
				"enable":    true,
				"resolver":  map[string]any{"mode": "fakeip", "upstream": "1.1.1.1"},
				"rules":     []any{},
			},
			{
				"id":        "g2",
				"name":      "Telegram",
				"interface": []string{"firc0"},
				"enable":    true,
				"rules":     []any{},
			},
		},
	}

	mux := http.NewServeMux()
	mux.HandleFunc("/api/v1/system/netfilter", func(w http.ResponseWriter, r *http.Request) {
		_ = json.NewEncoder(w).Encode(map[string]any{"ok": true})
	})
	mux.HandleFunc("/api/v1/tunnels", func(w http.ResponseWriter, r *http.Request) {
		_ = json.NewEncoder(w).Encode(map[string]any{
			"tunnels": []map[string]any{{"id": "t0", "device": "firc0", "enable": true}},
		})
	})
	mux.HandleFunc("/api/v1/groups", func(w http.ResponseWriter, r *http.Request) {
		switch r.Method {
		case http.MethodGet:
			d.mu.Lock()
			defer d.mu.Unlock()
			_ = json.NewEncoder(w).Encode(map[string]any{"groups": d.groups})
		case http.MethodPut:
			body, _ := io.ReadAll(r.Body)
			var req struct {
				Groups []map[string]any `json:"groups"`
			}
			_ = json.Unmarshal(body, &req)
			d.mu.Lock()
			d.putCalls++
			d.lastPutBody = string(body)
			for i := range req.Groups {
				if d.injectFields && req.Groups[i]["resolver"] == nil {
					req.Groups[i]["resolver"] = map[string]any{"mode": "fakeip"}
				}
			}
			d.groups = req.Groups
			d.mu.Unlock()
			_ = json.NewEncoder(w).Encode(map[string]any{"groups": req.Groups})
		default:
			w.WriteHeader(http.StatusMethodNotAllowed)
		}
	})

	ln, err := net.Listen("unix", sockPath)
	if err != nil {
		t.Fatalf("listen unix %s: %v", sockPath, err)
	}
	srv := &http.Server{Handler: mux}
	go func() { _ = srv.Serve(ln) }()
	t.Cleanup(func() {
		_ = srv.Close()
		_ = ln.Close()
	})
	return d
}

func TestFircHandler_GroupIconsAPIAndProxy(t *testing.T) {
	dir := t.TempDir()
	sockPath := filepath.Join(dir, "firc.sock")
	daemon := startMockV1UnixFircd(t, sockPath)

	store := storage.NewSettingsStore(t.TempDir())
	if err := store.Update(func(s *storage.Settings) error {
		s.SingboxRouter.RoutingEngine = "firc"
		return nil
	}); err != nil {
		t.Fatalf("update settings store: %v", err)
	}

	op := firc.NewOperator(firc.Options{
		ConfigDir:   dir,
		SocketPath:  sockPath,
		FircdBinary: filepath.Join(dir, "missing-fircd"),
		TunvlessBin: filepath.Join(dir, "missing-tunvless"),
		InitScript:  filepath.Join(dir, "missing-init"),
	})
	op.SetNetfilterStrictHook(func(context.Context, firc.ExtConfig, []firc.Group) error { return nil })
	if err := op.SaveTunnelsFile([]firc.Tunnel{{ID: "t0", Device: "firc0", Enable: true}}); err != nil {
		t.Fatalf("SaveTunnelsFile: %v", err)
	}

	h := NewFircHandler(op)
	h.SetSettingsStore(store)
	mux := http.NewServeMux()
	h.RegisterRoutes(mux, func(fn http.HandlerFunc) http.HandlerFunc { return fn })

	// 1. PUT /api/firc/group-icons rejects empty groupId.
	badReq := httptest.NewRequest(http.MethodPut, "/api/firc/group-icons", strings.NewReader(`{"groupId":" ","iconUrl":"qure:youtube"}`))
	badRec := httptest.NewRecorder()
	mux.ServeHTTP(badRec, badReq)
	if badRec.Code != http.StatusBadRequest {
		t.Fatalf("expected 400 for empty groupId, got %d (%s)", badRec.Code, badRec.Body.String())
	}

	// 2. PUT /api/firc/group-icons updates g1 icon without touching fircd runtime groups.
	setReq := httptest.NewRequest(http.MethodPut, "/api/firc/group-icons", strings.NewReader(`{"groupId":"g1","iconUrl":"qure:youtube#awg-tile=112233"}`))
	setRec := httptest.NewRecorder()
	mux.ServeHTTP(setRec, setReq)
	if setRec.Code != http.StatusOK {
		t.Fatalf("PUT /api/firc/group-icons failed: %d (%s)", setRec.Code, setRec.Body.String())
	}
	daemon.mu.Lock()
	putCalls := daemon.putCalls
	daemon.mu.Unlock()
	if putCalls != 0 {
		t.Fatalf("expected PUT /api/firc/group-icons not to call fircd PUT /groups, got %d calls", putCalls)
	}

	// 3. GET /api/firc/v1/groups?with_rules=true enriches iconUrl while preserving nested fircd fields.
	v1GetReq := httptest.NewRequest(http.MethodGet, "/api/firc/v1/groups?with_rules=true", nil)
	v1GetRec := httptest.NewRecorder()
	mux.ServeHTTP(v1GetRec, v1GetReq)
	if v1GetRec.Code != http.StatusOK {
		t.Fatalf("GET /api/firc/v1/groups failed: %d (%s)", v1GetRec.Code, v1GetRec.Body.String())
	}
	var v1Body struct {
		Groups []map[string]any `json:"groups"`
	}
	if err := json.Unmarshal(v1GetRec.Body.Bytes(), &v1Body); err != nil {
		t.Fatalf("decode v1 groups response: %v (%s)", err, v1GetRec.Body.String())
	}
	if len(v1Body.Groups) != 2 {
		t.Fatalf("expected 2 v1 groups, got %d", len(v1Body.Groups))
	}
	if got, _ := v1Body.Groups[0]["iconUrl"].(string); got != "qure:youtube#awg-tile=112233" {
		t.Fatalf("expected g1 enriched iconUrl, got %v", v1Body.Groups[0])
	}
	if resolver, ok := v1Body.Groups[0]["resolver"].(map[string]any); !ok || resolver["upstream"] != "1.1.1.1" {
		t.Fatalf("expected resolver map preserved in v1 proxy response, got %#v", v1Body.Groups[0]["resolver"])
	}
	if _, hasG2Icon := v1Body.Groups[1]["iconUrl"]; hasG2Icon {
		t.Fatalf("expected g2 without custom icon not to emit empty iconUrl, got %v", v1Body.Groups[1])
	}

	// 4. GET /api/firc/groups also returns enriched iconUrl.
	apiGetReq := httptest.NewRequest(http.MethodGet, "/api/firc/groups", nil)
	apiGetRec := httptest.NewRecorder()
	mux.ServeHTTP(apiGetRec, apiGetReq)
	if apiGetRec.Code != http.StatusOK {
		t.Fatalf("GET /api/firc/groups failed: %d (%s)", apiGetRec.Code, apiGetRec.Body.String())
	}
	var apiGetResp struct {
		Success bool         `json:"success"`
		Data    []firc.Group `json:"data"`
	}
	if err := json.Unmarshal(apiGetRec.Body.Bytes(), &apiGetResp); err != nil {
		t.Fatalf("decode /api/firc/groups: %v", err)
	}
	if len(apiGetResp.Data) != 2 || apiGetResp.Data[0].IconURL == nil || *apiGetResp.Data[0].IconURL != "qure:youtube#awg-tile=112233" {
		t.Fatalf("expected /api/firc/groups enriched g1 icon, got %+v", apiGetResp.Data)
	}

	// 5. PUT /api/firc/ext without groupIcons preserves existing GroupIcons.
	extReq := httptest.NewRequest(http.MethodPut, "/api/firc/ext", bytes.NewReader([]byte(`{"proxyGroups":[],"keenDnsCloud":{"enabled":false},"serverRouting":{}}`)))
	extRec := httptest.NewRecorder()
	mux.ServeHTTP(extRec, extReq)
	if extRec.Code != http.StatusOK {
		t.Fatalf("PUT /api/firc/ext failed: %d (%s)", extRec.Code, extRec.Body.String())
	}
	if got := op.GroupIconsMap()["g1"]; got != "qure:youtube#awg-tile=112233" {
		t.Fatalf("expected PUT /api/firc/ext omitting groupIcons to preserve g1 icon, got %q", got)
	}

	// 6. PUT /api/firc/v1/groups updates g2 icon, clears g1 via "", strips iconUrl before calling fircd.
	v1PutPayload := `{
		"groups": [
			{"id":"g1","name":"YouTube","interface":["firc0"],"enable":true,"iconUrl":"","rules":[]},
			{"id":"g2","name":"Telegram","interface":["firc0"],"enable":true,"iconUrl":"https://cdn.example/tg.svg","rules":[]}
		]
	}`
	v1PutReq := httptest.NewRequest(http.MethodPut, "/api/firc/v1/groups?save=true", strings.NewReader(v1PutPayload))
	v1PutRec := httptest.NewRecorder()
	mux.ServeHTTP(v1PutRec, v1PutReq)
	if v1PutRec.Code != http.StatusOK {
		t.Fatalf("PUT /api/firc/v1/groups failed: %d (%s)", v1PutRec.Code, v1PutRec.Body.String())
	}
	daemon.mu.Lock()
	lastBody := daemon.lastPutBody
	daemon.mu.Unlock()
	if strings.Contains(lastBody, "iconUrl") {
		t.Fatalf("fircd must not receive iconUrl on PUT /groups, got %s", lastBody)
	}
	iconsAfter := op.GroupIconsMap()
	if _, hasG1 := iconsAfter["g1"]; hasG1 {
		t.Fatalf("expected g1 cleared by empty iconUrl, got %+v", iconsAfter)
	}
	if iconsAfter["g2"] != "https://cdn.example/tg.svg" {
		t.Fatalf("expected g2 icon updated, got %+v", iconsAfter)
	}

	// 7. Offline serveOfflineV1Read GET /api/firc/v1/groups also enriches saved iconUrl from groups.yaml.
	_ = store.Update(func(s *storage.Settings) error {
		s.SingboxRouter.RoutingEngine = "sing-box"
		return nil
	})
	offGetReq := httptest.NewRequest(http.MethodGet, "/api/firc/v1/groups?with_rules=true", nil)
	offGetRec := httptest.NewRecorder()
	mux.ServeHTTP(offGetRec, offGetReq)
	if offGetRec.Code != http.StatusOK {
		t.Fatalf("offline GET /api/firc/v1/groups failed: %d (%s)", offGetRec.Code, offGetRec.Body.String())
	}
	var offBody struct {
		Groups []firc.Group `json:"groups"`
	}
	if err := json.Unmarshal(offGetRec.Body.Bytes(), &offBody); err != nil {
		t.Fatalf("decode offline v1 groups: %v", err)
	}
	if len(offBody.Groups) != 2 || offBody.Groups[1].IconURL == nil || *offBody.Groups[1].IconURL != "https://cdn.example/tg.svg" {
		t.Fatalf("expected offline v1 GET /groups enriched g2 icon, got %+v", offBody.Groups)
	}

	// 8. PUT /api/firc/groups with {"groups": null} returns [] (never JSON null).
	nullReq := httptest.NewRequest(http.MethodPut, "/api/firc/groups", strings.NewReader(`{"groups":null}`))
	nullRec := httptest.NewRecorder()
	mux.ServeHTTP(nullRec, nullReq)
	if nullRec.Code != http.StatusOK {
		t.Fatalf("PUT /api/firc/groups null payload failed: %d (%s)", nullRec.Code, nullRec.Body.String())
	}
	if !strings.Contains(nullRec.Body.String(), `"data":[]`) {
		t.Fatalf("expected JSON data:[] instead of null, got %s", nullRec.Body.String())
	}

	// 9. Invalid iconUrl returns HTTP 400 across both endpoints, and recoveryRequired returns HTTP 409.
	badIconReq := httptest.NewRequest(http.MethodPut, "/api/firc/group-icons", strings.NewReader(`{"groupId":"g1","iconUrl":"https://bad\u0007"}`))
	badIconRec := httptest.NewRecorder()
	mux.ServeHTTP(badIconRec, badIconReq)
	if badIconRec.Code != http.StatusBadRequest {
		t.Fatalf("expected 400 for control-char iconUrl, got %d (%s)", badIconRec.Code, badIconRec.Body.String())
	}

	badPutGroupsReq := httptest.NewRequest(http.MethodPut, "/api/firc/groups", strings.NewReader(`{"groups":[{"id":"g1","name":"YouTube","interface":["firc0"],"enable":true,"iconUrl":"https://bad\u0007","rules":[]}]}`))
	badPutGroupsRec := httptest.NewRecorder()
	mux.ServeHTTP(badPutGroupsRec, badPutGroupsReq)
	if badPutGroupsRec.Code != http.StatusBadRequest {
		t.Fatalf("expected 400 on PUT /api/firc/groups with invalid iconUrl, got %d (%s)", badPutGroupsRec.Code, badPutGroupsRec.Body.String())
	}

	recDir := t.TempDir()
	if err := os.WriteFile(filepath.Join(recDir, "recovery-state.json"), []byte(`{"required":true,"reason":"locked"}`), 0644); err != nil {
		t.Fatalf("write recovery-state.json: %v", err)
	}
	recHandler := NewFircHandler(firc.NewOperator(firc.Options{ConfigDir: recDir}))
	recMux := http.NewServeMux()
	recHandler.RegisterRoutes(recMux, func(fn http.HandlerFunc) http.HandlerFunc { return fn })
	recReq := httptest.NewRequest(http.MethodPut, "/api/firc/group-icons", strings.NewReader(`{"groupId":"g1","iconUrl":"qure:youtube"}`))
	recRec := httptest.NewRecorder()
	recMux.ServeHTTP(recRec, recReq)
	if recRec.Code != http.StatusConflict {
		t.Fatalf("expected 409 on PUT /api/firc/group-icons under recoveryRequired, got %d (%s)", recRec.Code, recRec.Body.String())
	}
}
