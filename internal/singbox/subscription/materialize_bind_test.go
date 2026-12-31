package subscription

import (
	"encoding/json"
	"testing"
)

func TestMaterializeMemberOutbound(t *testing.T) {
	body := func(raw []byte) map[string]any {
		t.Helper()
		var ob map[string]any
		if err := json.Unmarshal(raw, &ob); err != nil {
			t.Fatal(err)
		}
		return ob
	}
	raw := []byte(`{"type":"vless","server":"1.2.3.4","server_port":443}`)

	// Интерфейса в ядре нет — привязка остаётся: без неё сервер молча пошёл бы
	// через основное подключение (F1088).
	got := materializeMemberOutbound(raw, "sub-abc-def", memberDial{bind: "eth-missing"})
	if ob := body(got); ob["tag"] != "sub-abc-def" || ob["bind_interface"] != "eth-missing" {
		t.Fatalf("got %v", ob)
	}
	if ob := body(materializeMemberOutbound(got, "sub-abc-def", memberDial{})); ob["bind_interface"] != nil {
		t.Fatalf("expected bind_interface removed, got %v", ob["bind_interface"])
	}
}
