package api

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/routesmigrate"
)

type fakeMigrationRunner struct {
	pending  bool
	rules    []routesmigrate.RuleResult
	last     *routesmigrate.Report
	runRep   routesmigrate.Report
	runErr   error
	runCalls int
}

func (f *fakeMigrationRunner) Pending() bool { return f.pending }
func (f *fakeMigrationRunner) Preview(context.Context) ([]routesmigrate.RuleResult, error) {
	return f.rules, nil
}
func (f *fakeMigrationRunner) LastReport() (*routesmigrate.Report, error) { return f.last, nil }
func (f *fakeMigrationRunner) Run(context.Context) (routesmigrate.Report, error) {
	f.runCalls++
	return f.runRep, f.runErr
}
func (f *fakeMigrationRunner) Decline(context.Context) (routesmigrate.Report, error) {
	return f.runRep, f.runErr
}

func newMigrationFixture(r *fakeMigrationRunner, fircReady bool) (*RoutesMigrationHandler, <-chan events.Event) {
	h := NewRoutesMigrationHandler(r,
		func(context.Context) bool { return fircReady },
		func(context.Context) bool { return false })
	bus := events.NewBus()
	h.SetEventBus(bus)
	_, ch, _ := bus.Subscribe()
	return h, ch
}

func serveMigration(h *RoutesMigrationHandler, method, path string) *httptest.ResponseRecorder {
	mux := http.NewServeMux()
	h.RegisterRoutes(mux, func(f http.HandlerFunc) http.HandlerFunc { return f })
	w := httptest.NewRecorder()
	mux.ServeHTTP(w, httptest.NewRequest(method, path, nil))
	return w
}

func TestRoutesMigration_GetNotPending(t *testing.T) {
	h, _ := newMigrationFixture(&fakeMigrationRunner{}, true)
	w := serveMigration(h, http.MethodGet, "/api/routes-migration")
	if w.Code != http.StatusOK {
		t.Fatalf("code %d: %s", w.Code, w.Body)
	}
	var env struct {
		Data map[string]json.RawMessage `json:"data"`
	}
	if err := json.Unmarshal(w.Body.Bytes(), &env); err != nil {
		t.Fatal(err)
	}
	for k, want := range map[string]string{
		"pending": "false", "fircBlocked": "false", "rules": "[]", "report": "null",
	} {
		if got := string(env.Data[k]); got != want {
			t.Errorf("%s = %s, want %s", k, got, want)
		}
	}
}

func TestRoutesMigration_RunNotPending409(t *testing.T) {
	h, _ := newMigrationFixture(&fakeMigrationRunner{runErr: routesmigrate.ErrNotPending}, true)
	if w := serveMigration(h, http.MethodPost, "/api/routes-migration/run"); w.Code != http.StatusConflict {
		t.Fatalf("code %d, want 409: %s", w.Code, w.Body)
	}
}

func TestRoutesMigration_RunFircNotReady503(t *testing.T) {
	r := &fakeMigrationRunner{pending: true}
	h, _ := newMigrationFixture(r, false)
	if w := serveMigration(h, http.MethodPost, "/api/routes-migration/run"); w.Code != http.StatusServiceUnavailable {
		t.Fatalf("code %d, want 503: %s", w.Code, w.Body)
	}
	if r.runCalls != 0 {
		t.Fatal("Run вызван при неготовом firc")
	}
}

// Отчёт есть, но завершение (флаг, файлы) отказало: правила уже перенесены,
// ответ — отчёт, а не 500.
func TestRoutesMigration_RunReportWithError200(t *testing.T) {
	r := &fakeMigrationRunner{
		runRep: routesmigrate.Report{Outcome: "moved", Rules: []routesmigrate.RuleResult{{Name: "a"}}},
		runErr: errors.New("отметка переноса не сохранена"),
	}
	h, _ := newMigrationFixture(r, true)
	if w := serveMigration(h, http.MethodPost, "/api/routes-migration/run"); w.Code != http.StatusOK {
		t.Fatalf("code %d, want 200: %s", w.Code, w.Body)
	}
}

func TestRoutesMigration_RunNoReport500(t *testing.T) {
	h, _ := newMigrationFixture(&fakeMigrationRunner{runErr: errors.New("выходы firc: сокет")}, true)
	if w := serveMigration(h, http.MethodPost, "/api/routes-migration/run"); w.Code != http.StatusInternalServerError {
		t.Fatalf("code %d, want 500: %s", w.Code, w.Body)
	}
}

func TestRoutesMigration_DeclinePublishes(t *testing.T) {
	h, ch := newMigrationFixture(&fakeMigrationRunner{runRep: routesmigrate.Report{Outcome: "declined"}}, false)
	w := serveMigration(h, http.MethodPost, "/api/routes-migration/decline")
	if w.Code != http.StatusOK {
		t.Fatalf("code %d: %s", w.Code, w.Body)
	}
	select {
	case ev := <-ch:
		inv, ok := ev.Data.(events.ResourceInvalidatedEvent)
		if !ok || inv.Resource != events.ResourceRoutesMigration {
			t.Fatalf("событие %+v", ev)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("подсказка инвалидации не опубликована")
	}
}

func TestRoutesMigration_DeclineNotPending409(t *testing.T) {
	h, _ := newMigrationFixture(&fakeMigrationRunner{runErr: routesmigrate.ErrNotPending}, true)
	if w := serveMigration(h, http.MethodPost, "/api/routes-migration/decline"); w.Code != http.StatusConflict {
		t.Fatalf("code %d, want 409: %s", w.Code, w.Body)
	}
}
