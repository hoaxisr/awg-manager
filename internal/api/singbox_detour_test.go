package api

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
)

// newCascadeHandler — обработчик с настоящими оператором и оркестратором:
// туннели A и B, выход AWG awg-nl. path — 10-tunnels.json.
func newCascadeHandler(t *testing.T) (h *SingboxHandler, orch *singboxorch.Orchestrator, path string) {
	t.Helper()
	dir := t.TempDir()
	op := singbox.NewOperator(singbox.OperatorDeps{Dir: dir, Binary: filepath.Join(dir, "sing-box")})
	t.Cleanup(op.Process().Close)
	orch = singboxorch.NewWithAppliedPath(op.ConfigDir(), op.Process(), filepath.Join(t.TempDir(), "applied.json"))
	t.Cleanup(orch.Close)
	for _, meta := range singboxorch.KnownSlots() {
		if err := orch.Register(meta); err != nil {
			t.Fatal(err)
		}
	}
	if err := orch.Bootstrap(); err != nil {
		t.Fatal(err)
	}
	op.SetOrch(orch)
	op.SetAWGOutbounds(func() (map[string]string, error) { return map[string]string{"awg-nl": ""}, nil })
	for slot, body := range map[singboxorch.Slot]string{
		singboxorch.SlotAwg:     `{"outbounds":[{"type":"direct","tag":"awg-nl","bind_interface":"nwg0"}]}`,
		singboxorch.SlotTunnels: `{"outbounds":[{"type":"vless","tag":"A","server":"a.example","server_port":443},{"type":"vless","tag":"B","server":"b.example","server_port":443}]}`,
	} {
		if err := orch.Save(slot, []byte(body)); err != nil {
			t.Fatal(err)
		}
	}
	return NewSingboxHandler(op, events.NewBus(), nil, nil), orch, filepath.Join(op.ConfigDir(), "10-tunnels.json")
}

func putDetour(h *SingboxHandler, tag, detour string) *httptest.ResponseRecorder {
	body := `{"outbound":{"type":"vless","server":"x.example","server_port":443,"bind_interface":"gone0","detour":"` + detour + `"}}`
	w := httptest.NewRecorder()
	h.UpdateTunnel(w, httptest.NewRequest(http.MethodPut, "/api/singbox/tunnels?tag="+tag, strings.NewReader(body)))
	return w
}

func TestSingboxHandler_UpdateTunnel_Detour(t *testing.T) {
	h, _, path := newCascadeHandler(t)
	// Привязка рядом с каскадом не проверяется: в файл она не попадёт.
	h.SetBindValidator(func(context.Context, string) error { return errors.New("no such interface") })
	before, _ := os.ReadFile(path)
	for detour, code := range map[string]string{"sub-12345678": "DETOUR_TARGET_INVALID", "A": "DETOUR_CYCLE"} {
		w := putDetour(h, "A", detour)
		var resp struct {
			Code string `json:"code"`
		}
		_ = json.Unmarshal(w.Body.Bytes(), &resp)
		if w.Code != http.StatusBadRequest || resp.Code != code {
			t.Errorf("%s: %d %s, want 400 %s", detour, w.Code, w.Body, code)
		}
	}
	if after, _ := os.ReadFile(path); string(after) != string(before) {
		t.Fatal("slot changed on refusal")
	}

	w := putDetour(h, "A", "awg-nl")
	var resp struct {
		Data []SingboxTunnelDTO `json:"data"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &resp); err != nil || w.Code != http.StatusOK {
		t.Fatalf("%d %s", w.Code, w.Body)
	}
	if resp.Data[0].Tag != "A" || resp.Data[0].Detour != "awg-nl" || resp.Data[1].Detour != "" {
		t.Fatalf("tunnels = %+v", resp.Data)
	}
}
