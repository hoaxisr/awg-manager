package api

import (
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox/awgoutbounds"
)

type cascadeFunc func(tags []string) (subs, tunnels []string, err error)

func (f cascadeFunc) CascadeUsers(tags []string) ([]string, []string, error) { return f(tags) }

func deleteTunnel(h *SingboxHandler, tag string) *httptest.ResponseRecorder {
	w := httptest.NewRecorder()
	h.DeleteTunnel(w, httptest.NewRequest(http.MethodDelete, "/api/singbox/tunnels?tag="+tag, nil))
	return w
}

func renameTunnel(h *SingboxHandler, from, to string) *httptest.ResponseRecorder {
	w := httptest.NewRecorder()
	h.RenameTunnel(w, httptest.NewRequest(http.MethodPatch, "/api/singbox/tunnels/rename",
		strings.NewReader(`{"oldTag":"`+from+`","newTag":"`+to+`"}`)))
	return w
}

// Туннель, через который ходит другой, не удаляется и не переименовывается:
// иначе ссылка повиснет. Отказ называет, кто ходит; файл не тронут.
func TestSingboxHandler_CascadeTargetHeld(t *testing.T) {
	h, orch, path := newCascadeHandler(t)
	h.SetOutboundRefCheckers(nil, nil, cascadeFunc(func(tags []string) ([]string, []string, error) {
		users, err := orch.DetourUsers(tags)
		return nil, users, err
	}))
	if w := putDetour(h, "A", "B"); w.Code != http.StatusOK {
		t.Fatalf("put: %d %s", w.Code, w.Body)
	}
	before, _ := os.ReadFile(path)
	for name, w := range map[string]*httptest.ResponseRecorder{
		"delete": deleteTunnel(h, "B"), "rename": renameTunnel(h, " B ", "C"),
	} {
		if body := w.Body.String(); w.Code != http.StatusConflict ||
			!strings.Contains(body, `"error":"tunnel_referenced"`) || !strings.Contains(body, `"singboxTunnels":["A"]`) {
			t.Errorf("%s: %d %s", name, w.Code, body)
		}
	}
	if after, _ := os.ReadFile(path); string(after) != string(before) {
		t.Fatalf("slot changed on refusal: %s", after)
	}

	// Сам каскадный туннель свободен; без него свободна и цель.
	if w := renameTunnel(h, "A", "A2"); w.Code != http.StatusOK {
		t.Fatalf("rename user: %d %s", w.Code, w.Body)
	}
	if after, _ := os.ReadFile(path); !strings.Contains(string(after), `"A2"`) || !strings.Contains(string(after), `"detour"`) {
		t.Fatalf("rename lost cascade: %s", after)
	}
	for _, tag := range []string{"A2", "B"} {
		if w := deleteTunnel(h, tag); w.Code != http.StatusOK {
			t.Fatalf("delete %s: %d %s", tag, w.Code, w.Body)
		}
	}
}

// Ссылки не прочитаны — не «ссылок нет»: туннель на месте.
func TestSingboxHandler_CascadeRefsUnreadable(t *testing.T) {
	h, _, path := newCascadeHandler(t)
	h.SetOutboundRefCheckers(nil, nil, cascadeFunc(func([]string) ([]string, []string, error) {
		return nil, nil, errors.New("read failed")
	}))
	before, _ := os.ReadFile(path)
	for name, w := range map[string]*httptest.ResponseRecorder{
		"delete": deleteTunnel(h, "B"), "rename": renameTunnel(h, "B", "C"),
	} {
		if w.Code != http.StatusInternalServerError {
			t.Errorf("%s: %d %s", name, w.Code, w.Body)
		}
	}
	if after, _ := os.ReadFile(path); string(after) != string(before) {
		t.Fatalf("slot changed: %s", after)
	}
}

// Занятую цель нельзя превратить в прямой выход: каскад пошёл бы мимо сервера.
// Обычная правка цели и смена типа свободного туннеля проходят.
func TestSingboxHandler_CascadeTargetNotDirect(t *testing.T) {
	h, orch, path := newCascadeHandler(t)
	h.SetOutboundRefCheckers(nil, nil, cascadeFunc(func(tags []string) ([]string, []string, error) {
		users, err := orch.DetourUsers(tags)
		return nil, users, err
	}))
	put := func(tag, outbound string) *httptest.ResponseRecorder {
		w := httptest.NewRecorder()
		h.UpdateTunnel(w, httptest.NewRequest(http.MethodPut, "/api/singbox/tunnels?tag="+tag, strings.NewReader(`{"outbound":`+outbound+`}`)))
		return w
	}
	if w := putDetour(h, "A", "B"); w.Code != http.StatusOK {
		t.Fatalf("put: %d %s", w.Code, w.Body)
	}
	before, _ := os.ReadFile(path)
	for _, typ := range []string{"direct", "desync", "desync2", "selector", "urltest", "fallback"} {
		w := put("B", `{"type":"`+typ+`"}`)
		if body := w.Body.String(); w.Code != http.StatusConflict ||
			!strings.Contains(body, `"error":"tunnel_referenced"`) || !strings.Contains(body, `"singboxTunnels":["A"]`) {
			t.Errorf("%s: %d %s", typ, w.Code, body)
		}
	}
	if after, _ := os.ReadFile(path); string(after) != string(before) {
		t.Fatalf("slot changed on refusal: %s", after)
	}

	if w := put("B", `{"type":"trojan","server":"new.example","server_port":8443,"password":"p"}`); w.Code != http.StatusOK {
		t.Fatalf("edit held target: %d %s", w.Code, w.Body)
	}
	if after, _ := os.ReadFile(path); !strings.Contains(string(after), "new.example") {
		t.Fatalf("edit not saved: %s", after)
	}
	if w := put("A", `{"type":"direct"}`); w.Code != http.StatusOK {
		t.Fatalf("free tunnel: %d %s", w.Code, w.Body)
	}
}

// Выход AWG держит каскад — 409 с перечнем; держит другое — прежний CONFLICT.
func TestAWGOutbounds_ReferencedByCascade(t *testing.T) {
	svc := &fakeAWGOutbounds{err: fmt.Errorf("%w: nl", awgoutbounds.ErrReferenced)}
	h := NewAWGOutboundsHandler(svc, cascadeFunc(func(tags []string) ([]string, []string, error) {
		if tags[0] == "nl" {
			return []string{"S"}, []string{"A"}, nil
		}
		return nil, nil, nil
	}))
	for name, w := range map[string]*httptest.ResponseRecorder{
		"delete": doAWG(h.Delete, http.MethodPost, `{"tag":"nl"}`),
		"update": doAWG(h.Update, http.MethodPost, `{"tag":"nl","outbound":{"tag":"nl2","bind_interface":"nwg0"}}`),
	} {
		if body := w.Body.String(); w.Code != http.StatusConflict || !strings.Contains(body, `"error":"tunnel_referenced"`) ||
			!strings.Contains(body, `"subscriptions":["S"],"singboxTunnels":["A"]`) {
			t.Errorf("%s: %d %s", name, w.Code, body)
		}
	}
	if w := doAWG(h.Delete, http.MethodPost, `{"tag":"de"}`); w.Code != http.StatusConflict || !strings.Contains(w.Body.String(), `"CONFLICT"`) {
		t.Errorf("de: %d %s", w.Code, w.Body)
	}
}
