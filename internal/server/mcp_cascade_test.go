package server

import (
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
)

type cascadeUsersOf map[string]string

func (c cascadeUsersOf) CascadeUsers(tags []string) (subs, tunnels []string, err error) {
	for _, t := range tags {
		if u := c[t]; u != "" {
			subs = append(subs, u)
		}
	}
	return subs, nil, nil
}

// MCP удаляет туннель под той же защитой, что и панель: проверка каскада
// доходит до него от обработчика подписок.
func TestMcpEndpoint_CascadeTargetHeld(t *testing.T) {
	dir := t.TempDir()
	op := singbox.NewOperator(singbox.OperatorDeps{Dir: dir, Binary: filepath.Join(dir, "sing-box")})
	t.Cleanup(op.Process().Close)
	orch := singboxorch.NewWithAppliedPath(op.ConfigDir(), op.Process(), filepath.Join(t.TempDir(), "applied.json"))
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
	if err := orch.Save(singboxorch.SlotTunnels, []byte(`{"outbounds":[{"type":"vless","tag":"held","server":"a.example","server_port":443},{"type":"vless","tag":"free","server":"b.example","server_port":443}]}`)); err != nil {
		t.Fatal(err)
	}

	s, keys := newMcpServer(t, true)
	s.singboxOp = op
	s.subscriptionHandler = api.NewSubscriptionHandler(nil, nil)
	s.subscriptionHandler.SetOutboundRefCheckers(nil, nil, cascadeUsersOf{"held": "Provider"})
	mux := http.NewServeMux()
	s.registerMcpRoutes(mux, mcpRouteHandlers())
	_, key, err := keys.Create("agent", false)
	if err != nil {
		t.Fatal(err)
	}
	remove := func(tag string) string {
		t.Helper()
		return mcpCall(t, mux, key, "call_sensitive_tool", `{"name":"delete_singbox_tunnel","arguments":{"tag":"`+tag+`"}}`)
	}
	held, free := remove("held"), remove("free")
	data, err := os.ReadFile(filepath.Join(op.ConfigDir(), "10-tunnels.json"))
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(held, "is referenced by") || !strings.Contains(string(data), `"held"`) {
		t.Errorf("held target removed: %s\n%s", held, data)
	}
	if strings.Contains(string(data), `"free"`) {
		t.Errorf("free tunnel kept: %s\n%s", free, data)
	}
}
