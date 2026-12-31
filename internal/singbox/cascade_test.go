package singbox

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"testing"

	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
)

// newCascadeOperator — оператор с выходами AWG awg-nl (свой DNS) и awg-de и
// туннелями tags (vless, у naive-* — naive).
func newCascadeOperator(t *testing.T, tags ...string) (*Operator, string) {
	t.Helper()
	op, path := newOrchedOperator(t)
	for _, meta := range singboxorch.KnownSlots() {
		if meta.Slot == singboxorch.SlotAwg {
			if err := op.orch.Register(meta); err != nil {
				t.Fatal(err)
			}
		}
	}
	if err := op.orch.Save(singboxorch.SlotAwg, []byte(`{
		"dns":{"servers":[{"type":"udp","tag":"dns-awg-nl","server":"10.9.9.54","detour":"awg-nl"}]},
		"outbounds":[
			{"type":"direct","tag":"awg-nl","bind_interface":"nwg0","domain_resolver":{"server":"dns-awg-nl"}},
			{"type":"direct","tag":"awg-de","bind_interface":"nwg1"}
		]}`)); err != nil {
		t.Fatal(err)
	}
	op.SetAWGOutbounds(func() (map[string]string, error) {
		return map[string]string{"awg-nl": "dns-awg-nl", "awg-de": ""}, nil
	})
	cfg := NewConfig()
	for i, tag := range tags {
		if err := cfg.AddTunnelWithListenPort(tag, "vless", tag+".example", 443, 0, json.RawMessage(tunnelBody(tag, ""))); err != nil {
			t.Fatalf("tunnel %d: %v", i, err)
		}
	}
	if err := op.ApplyConfig(context.Background(), cfg); err != nil {
		t.Fatal(err)
	}
	return op, path
}

// tunnelBody — тело туннеля tag; extra — поля через запятую с хвостовой.
func tunnelBody(tag, extra string) string {
	typ := "vless"
	if tag == "naive" {
		typ = "naive"
	}
	return `{` + extra + `"type":"` + typ + `","server":"` + tag + `.example","server_port":443}`
}

func savedOutbound(t *testing.T, op *Operator, tag string) map[string]any {
	t.Helper()
	raw, err := op.GetTunnel(context.Background(), tag)
	if err != nil {
		t.Fatal(err)
	}
	var ob map[string]any
	if err := json.Unmarshal(raw, &ob); err != nil {
		t.Fatal(err)
	}
	return ob
}

func TestUpdateTunnel_DetourTarget(t *testing.T) {
	for _, tc := range []struct {
		name, detour string
		want         error
	}{
		{"AWG exit", "awg-nl", nil},
		{"standalone tunnel", "B", nil},
		{"itself", "A", ErrDetourCycle},
		{"subscription", "sub-12345678", ErrDetourTarget},
		{"direct", "direct", ErrDetourTarget},
	} {
		t.Run(tc.name, func(t *testing.T) {
			op, path := newCascadeOperator(t, "A", "B")
			before, _ := os.ReadFile(path)
			err := op.UpdateTunnel(context.Background(), "A", json.RawMessage(tunnelBody("A", `"detour":"`+tc.detour+`",`)))
			if !errors.Is(err, tc.want) {
				t.Fatalf("err = %v, want %v", err, tc.want)
			}
			if tc.want == nil {
				if err != nil {
					t.Fatal(err)
				}
				if got := savedOutbound(t, op, "A")["detour"]; got != tc.detour {
					t.Fatalf("detour in slot = %v", got)
				}
				return
			}
			if after, _ := os.ReadFile(path); string(after) != string(before) {
				t.Fatalf("slot changed on refusal:\n%s", after)
			}
		})
	}
}

// Туннель, ставший прямым выходом или группой, целью не выбирается, даже если
// остался в списке туннелей.
func TestCheckDetour_DirectExitIsNoTarget(t *testing.T) {
	op, _ := newCascadeOperator(t, "A", "B")
	for typ, want := range map[string]error{
		"direct": ErrDetourTarget, "desync": ErrDetourTarget, "desync2": ErrDetourTarget,
		"selector": ErrDetourTarget, "urltest": ErrDetourTarget, "fallback": ErrDetourTarget,
		"trojan": nil,
	} {
		cfg, err := op.loadConfig()
		if err != nil {
			t.Fatal(err)
		}
		if err := cfg.UpdateTunnel("B", json.RawMessage(`{"type":"`+typ+`"}`)); err != nil {
			t.Fatal(err)
		}
		if err := cfg.Save(op.tunnelsFile()); err != nil {
			t.Fatal(err)
		}
		if err := op.CheckDetour("A", "B"); !errors.Is(err, want) {
			t.Errorf("%s: err = %v, want %v", typ, err, want)
		}
	}
}

func TestUpdateTunnel_DetourCycle(t *testing.T) {
	op, path := newCascadeOperator(t, "A", "B", "C")
	ctx := context.Background()
	for _, link := range [][2]string{{"A", "B"}, {"B", "C"}} {
		if err := op.UpdateTunnel(ctx, link[0], json.RawMessage(tunnelBody(link[0], `"detour":"`+link[1]+`",`))); err != nil {
			t.Fatal(err)
		}
	}
	before, _ := os.ReadFile(path)
	if err := op.UpdateTunnel(ctx, "C", json.RawMessage(tunnelBody("C", `"detour":"A",`))); !errors.Is(err, ErrDetourCycle) {
		t.Fatalf("err = %v, want ErrDetourCycle", err)
	}
	if after, _ := os.ReadFile(path); string(after) != string(before) {
		t.Fatal("slot changed on refusal")
	}
}

func TestUpdateTunnel_DetourDropsBind(t *testing.T) {
	op, _ := newCascadeOperator(t, "A")
	bind := `"bind_interface":"ppp0","inet4_bind_address":"192.0.2.1","inet6_bind_address":"2001:db8::1","routing_mark":7,`
	body := tunnelBody("A", bind+`"detour":"awg-nl","transport":{"type":"xhttp","download":{"server":"d.example","detour":"direct"}},`)
	if err := op.UpdateTunnel(context.Background(), "A", json.RawMessage(body)); err != nil {
		t.Fatal(err)
	}
	ob := savedOutbound(t, op, "A")
	for _, k := range []string{"bind_interface", "inet4_bind_address", "inet6_bind_address", "routing_mark"} {
		if v, ok := ob[k]; ok {
			t.Errorf("%s = %v left next to detour", k, v)
		}
	}
	download := ob["transport"].(map[string]any)["download"].(map[string]any)
	if v, ok := download["detour"]; ok {
		t.Errorf("xhttp download goes past the cascade: %v", v)
	}
	if ob["detour"] != "awg-nl" {
		t.Errorf("detour = %v", ob["detour"])
	}

	// Без каскада привязка остаётся как прислали.
	if err := op.UpdateTunnel(context.Background(), "A", json.RawMessage(tunnelBody("A", bind))); err != nil {
		t.Fatal(err)
	}
	if ob := savedOutbound(t, op, "A"); ob["bind_interface"] != "ppp0" || ob["detour"] != nil {
		t.Errorf("cascade removed: %v", ob)
	}
}

// Прежний detour на тег вне каталога (вписан руками, цель в другом слоте) не
// запирает правку остальных полей.
func TestUpdateTunnel_UnchangedForeignDetour(t *testing.T) {
	op, _ := newCascadeOperator(t, "A")
	cfg, err := op.loadConfig()
	if err != nil {
		t.Fatal(err)
	}
	if err := cfg.UpdateTunnel("A", json.RawMessage(tunnelBody("A", `"detour":"mine",`))); err != nil {
		t.Fatal(err)
	}
	if err := op.orch.Save(singboxorch.SlotRouter, []byte(`{"outbounds":[{"type":"direct","tag":"mine","bind_interface":"br1"}]}`)); err != nil {
		t.Fatal(err)
	}
	if err := op.orch.SetEnabled(singboxorch.SlotRouter, true); err != nil {
		t.Fatal(err)
	}
	if err := op.ApplyConfig(context.Background(), cfg); err != nil {
		t.Fatal(err)
	}
	if err := op.UpdateTunnel(context.Background(), "A", json.RawMessage(tunnelBody("A", `"detour":"mine","tls":{"enabled":true},`))); err != nil {
		t.Fatal(err)
	}
	if ob := savedOutbound(t, op, "A"); ob["detour"] != "mine" || ob["tls"] == nil {
		t.Fatalf("got %v", ob)
	}
}

// naive резолвит имя сервера сам: без явного сервера запрос ушёл бы мимо DNS
// выхода AWG. Остальным протоколам резолвер не нужен.
func TestUpdateTunnel_DetourDNS(t *testing.T) {
	op, _ := newCascadeOperator(t, "A", "naive")
	ctx := context.Background()
	resolver := func(tag, detour string) any {
		t.Helper()
		// Как экран: правится тело из слота.
		ob := savedOutbound(t, op, tag)
		delete(ob, "detour")
		if detour != "" {
			ob["detour"] = detour
		}
		raw, _ := json.Marshal(ob)
		if err := op.UpdateTunnel(ctx, tag, raw); err != nil {
			t.Fatal(err)
		}
		r, _ := savedOutbound(t, op, tag)["domain_resolver"].(map[string]any)
		return r["server"]
	}
	if got := resolver("naive", "awg-nl"); got != "dns-awg-nl" {
		t.Errorf("naive via exit with DNS: %v", got)
	}
	if got := resolver("naive", "awg-de"); got != nil {
		t.Errorf("naive moved to exit without DNS: %v", got)
	}
	resolver("naive", "awg-nl")
	if got := resolver("naive", ""); got != nil {
		t.Errorf("naive without cascade: %v", got)
	}
	if got := resolver("A", "awg-nl"); got != nil {
		t.Errorf("vless: %v", got)
	}
}
