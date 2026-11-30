package api

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"sync/atomic"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/firc"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

func TestHandleRestoreSnapshot_RollbackUsesPreRestoreEngineFromContext(t *testing.T) {
	h, mux, op, settingsStore, _, sbRunning := setupSection3MigrateHandler(t, nil)
	op.SetSingboxValidator(func(context.Context, string) error { return nil })

	sbCfgDir := h.singboxConfigDir
	if err := os.MkdirAll(sbCfgDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(sbCfgDir, "00-base.json"), []byte(`{"log":{"level":"info"}}`), 0o644); err != nil {
		t.Fatal(err)
	}

	// Capture snapshot while activeEngine is "sing-box".
	meta, err := op.CreateSystemSnapshot(sbCfgDir, "sb-snap", "manual", "sing-box")
	if err != nil {
		t.Fatalf("CreateSystemSnapshot: %v", err)
	}

	// Simulate active engine now being "firc" with user-disabled marker cleared.
	_ = os.Remove(filepath.Join(op.ConfigDir(), ".awgm-disabled"))
	if err := settingsStore.Update(func(s *storage.Settings) error {
		s.SingboxRouter.RoutingEngine = "firc"
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	sbRunning.Store(false)

	var captureSawEngine string
	var rollbackRestoredFirc bool
	h.SetOtherEngineRoutingHooks(
		func(ctx context.Context) (func(context.Context) error, error) {
			prevEngine := ""
			if loaded, err := settingsStore.Load(); err == nil && loaded != nil {
				prevEngine = loaded.SingboxRouter.RoutingEngine
			}
			if override, ok := firc.SwitchPreviousEngineFromContext(ctx); ok {
				prevEngine = override
			}
			captureSawEngine = prevEngine
			return func(context.Context) error {
				if prevEngine == "sing-box" {
					return errors.New("unexpected ResumeFromExternalEngine while firc active")
				}
				rollbackRestoredFirc = true
				return nil
			}, nil
		},
		func(context.Context, string) error { return nil },
		func(_ context.Context, target string) error {
			if target == "sing-box" {
				return errors.New("injected activate_target_sing-box failure")
			}
			return nil
		},
	)

	req := httptest.NewRequest(http.MethodPost, "/api/firc/snapshots/restore", bytes.NewReader([]byte(`{"id":"`+meta.ID+`","switchEngine":true}`)))
	req.Header.Set("Content-Type", "application/json")
	rec := httptest.NewRecorder()
	mux.ServeHTTP(rec, req)

	if rec.Code != http.StatusOK {
		t.Fatalf("expected 200, got %d: %s", rec.Code, rec.Body.String())
	}
	var env struct {
		Success bool `json:"success"`
		Data    struct {
			PostActionError  string `json:"postActionError"`
			RecoveryRequired bool   `json:"recoveryRequired"`
		} `json:"data"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &env); err != nil {
		t.Fatalf("decode response: %v", err)
	}
	if env.Data.PostActionError == "" {
		t.Fatal("expected postActionError from injected activate failure")
	}
	if env.Data.RecoveryRequired {
		t.Fatalf("expected clean rollback without recoveryRequired, postActionError=%q", env.Data.PostActionError)
	}
	if captureSawEngine != "firc" {
		t.Fatalf("expected CaptureState to receive pre-restore engine firc via context, got %q", captureSawEngine)
	}
	if !rollbackRestoredFirc {
		t.Fatal("expected rollback closure to run the prevEngine=firc branch")
	}
	if loaded, err := settingsStore.Load(); err != nil || loaded.SingboxRouter.RoutingEngine != "firc" {
		t.Fatalf("expected settings rolled back to firc, got %+v err=%v", loaded, err)
	}
}

func setupSection3MigrateHandler(t *testing.T, fircFailStart error) (*FircHandler, *http.ServeMux, *firc.Operator, *storage.SettingsStore, *atomic.Bool, *atomic.Bool) {
	t.Helper()
	tmpDir := t.TempDir()
	fircDir := filepath.Join(tmpDir, "firc")
	sbDir := filepath.Join(tmpDir, "sing-box", "config.d")
	if err := os.MkdirAll(sbDir, 0755); err != nil {
		t.Fatalf("mkdir sing-box config.d: %v", err)
	}
	tunnelsJSON := `{
  "outbounds": [
    {
      "type": "vless",
      "tag": "vless-test",
      "server": "example.com",
      "server_port": 443,
      "uuid": "11111111-2222-3333-4444-555555555555",
      "tls": {"enabled": true, "server_name": "example.com"}
    }
  ]
}`
	if err := os.WriteFile(filepath.Join(sbDir, "10-tunnels.json"), []byte(tunnelsJSON), 0644); err != nil {
		t.Fatalf("write 10-tunnels.json: %v", err)
	}

	settingsStore := storage.NewSettingsStore(tmpDir)
	if _, err := settingsStore.Load(); err != nil {
		t.Fatalf("load settings: %v", err)
	}

	var fircAlive atomic.Bool
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if !fircAlive.Load() {
			w.WriteHeader(http.StatusServiceUnavailable)
			return
		}
		switch {
		case r.URL.Path == "/api/v1/system/netfilter":
			_ = json.NewEncoder(w).Encode(firc.NetfilterHealth{Ok: true})
		case r.URL.Path == "/api/v1/tunnels" && r.Method == http.MethodGet:
			_ = json.NewEncoder(w).Encode(map[string]any{"tunnels": []firc.Tunnel{}})
		case r.URL.Path == "/api/v1/tunnels" && r.Method == http.MethodPut:
			_ = json.NewEncoder(w).Encode(firc.PutTunnelsResponse{})
		case r.URL.Path == "/api/v1/groups" && r.Method == http.MethodGet:
			_ = json.NewEncoder(w).Encode(map[string]any{"groups": []firc.Group{}})
		case r.URL.Path == "/api/v1/groups" && r.Method == http.MethodPut:
			_ = json.NewEncoder(w).Encode(map[string]any{"groups": []firc.Group{}})
		default:
			w.WriteHeader(http.StatusOK)
		}
	}))
	t.Cleanup(srv.Close)

	op := firc.NewOperator(firc.Options{
		ConfigDir:   fircDir,
		InboundPort: 1099,
	})
	op.SetClient(firc.NewHTTPClient(srv.URL, srv.Client()))
	op.SetLifecycleHooks(
		func(context.Context) error {
			if fircFailStart != nil {
				return fircFailStart
			}
			fircAlive.Store(true)
			return nil
		},
		func(context.Context) error {
			fircAlive.Store(false)
			return nil
		},
	)
	if err := op.StopByUser(context.Background()); err != nil {
		t.Fatalf("StopByUser: %v", err)
	}

	sbRunning := new(atomic.Bool)
	sbRunning.Store(true)

	h := NewFircHandler(op)
	h.SetSettingsStore(settingsStore)
	h.SetSingboxConfigDir(sbDir)
	h.SetOtherEngineLifecycle(
		func(context.Context, string) error {
			sbRunning.Store(true)
			return nil
		},
		func(context.Context, string) error {
			sbRunning.Store(false)
			return nil
		},
	)

	mux := http.NewServeMux()
	h.RegisterRoutes(mux, func(next http.HandlerFunc) http.HandlerFunc { return next })
	return h, mux, op, settingsStore, &fircAlive, sbRunning
}
