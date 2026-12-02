package api

import (
	"context"
	"net/http"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/firc"
	"github.com/hoaxisr/awg-manager/internal/uplink"
)

func TestStartFircRejectsProtectedUplinkWithConflict(t *testing.T) {
	dir := t.TempDir()
	store, err := uplink.OpenStore(filepath.Join(dir, "policies.json"))
	if err != nil {
		t.Fatal(err)
	}
	_, err = store.Put(uplink.Policy{ID: "vpn-fallback", Target: uplink.Target{Engine: "sing-box", Ref: "vpn"}, Providers: []string{"a", "b"}, Enabled: true})
	if err != nil {
		t.Fatal(err)
	}
	controller := uplink.New(store, nil, nil)
	op := firc.NewOperator(firc.Options{ConfigDir: dir})
	// Рантайм «установлен»: проверяется конфликт uplink, а не отказ без fircd.
	op.SetLifecycleHooks(func(context.Context) error { return nil }, func(context.Context) error { return nil })
	op.SetDefaultEngineHooks(firc.EngineSwitchHooks{
		AcquireTransition: func(ctx context.Context) (firc.EngineTransitionGuard, error) {
			return controller.AcquireEngineTransition(ctx)
		},
		GetCurrentEngine: func(context.Context) (string, error) { return "sing-box", nil },
		CommitSettings:   func(context.Context, string) error { return nil },
		StopEngine:       func(context.Context, string) error { return nil },
		SingboxBusy:      func(context.Context) bool { return false },
		ReleaseSingbox:   func(context.Context) error { return nil },
	})
	response := startFirc(op)
	if response.Code != http.StatusConflict || !strings.Contains(response.Body.String(), "vpn-fallback") || !strings.Contains(response.Body.String(), "UPLINK_POLICY_CONFLICT") {
		t.Fatal(response.Code, response.Body.String())
	}
}
