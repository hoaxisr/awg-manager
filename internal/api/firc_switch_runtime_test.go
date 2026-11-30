package api

import (
	"context"
	"errors"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/firc"
)

func startFirc(op *firc.Operator) *httptest.ResponseRecorder {
	mux := http.NewServeMux()
	NewFircHandler(op).RegisterRoutes(mux, func(next http.HandlerFunc) http.HandlerFunc { return next })
	rec := httptest.NewRecorder()
	mux.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/api/firc/control", strings.NewReader(`{"action":"start"}`)))
	return rec
}

// Запуск AWGM Route без рантайма отказывает до любых изменений — иначе
// пользователь видел «fircd binary missing» из глубины запуска.
func TestStartFirc_RuntimeMissingRejected(t *testing.T) {
	tmp := t.TempDir()
	op := firc.NewOperator(firc.Options{
		ConfigDir:   filepath.Join(tmp, "firc"),
		FircdBinary: filepath.Join(tmp, "missing", "fircd"),
		TunvlessBin: filepath.Join(tmp, "missing", "tunvless"),
		InboundPort: 1099,
	})
	rec := startFirc(op)
	if rec.Code != http.StatusConflict || !strings.Contains(rec.Body.String(), "FIRC_RUNTIME_NOT_INSTALLED") {
		t.Fatalf("want 409 FIRC_RUNTIME_NOT_INSTALLED, got %d %s", rec.Code, rec.Body.String())
	}
}

func TestStartFirc_SingboxActiveRejected(t *testing.T) {
	op := firc.NewOperator(firc.Options{ConfigDir: t.TempDir()})
	// Рантайм «установлен»: проверяется отказ из-за sing-box.
	op.SetLifecycleHooks(func(context.Context) error { return nil }, func(context.Context) error { return nil })
	op.SetDefaultEngineHooks(firc.EngineSwitchHooks{
		GetCurrentEngine: func(context.Context) (string, error) { return "sing-box", nil },
		CommitSettings:   func(context.Context, string) error { t.Error("commit"); return nil },
		StopEngine:       func(context.Context, string) error { t.Error("stop sing-box"); return nil },
		SingboxBusy:      func(context.Context) bool { return true },
		ReleaseSingbox:   func(context.Context) error { t.Error("release"); return nil },
	})
	rec := startFirc(op)
	if rec.Code != http.StatusConflict || !strings.Contains(rec.Body.String(), "SINGBOX_ACTIVE") ||
		!strings.Contains(rec.Body.String(), "Работает sing-box. Остановите его, чтобы запустить AWGM Route, или оставайтесь на sing-box.") {
		t.Fatalf("want 409 SINGBOX_ACTIVE, got %d %s", rec.Code, rec.Body.String())
	}
}

// Включённый AWGM Route с упавшим демоном: «Перезапустить» поднимает его —
// кнопки «Запустить» у включённого нет.
func TestReloadFirc_StartsCrashedDaemon(t *testing.T) {
	op := firc.NewOperator(firc.Options{ConfigDir: t.TempDir()})
	op.SetClient(firc.NewHTTPClient("http://127.0.0.1:1", http.DefaultClient))
	starts := 0
	boom := errors.New("daemon start called")
	op.SetLifecycleHooks(func(context.Context) error { starts++; return boom }, func(context.Context) error { return nil })
	op.SetDefaultEngineHooks(firc.EngineSwitchHooks{
		GetCurrentEngine: func(context.Context) (string, error) { return "firc", nil },
		CommitSettings: func(context.Context, string) error {
			t.Error("сбой перезапуска не меняет выбор")
			return nil
		},
		StopEngine:     func(context.Context, string) error { return nil },
		SingboxBusy:    func(context.Context) bool { return false },
		ReleaseSingbox: func(context.Context) error { t.Error("release"); return nil },
	})
	mux := http.NewServeMux()
	NewFircHandler(op).RegisterRoutes(mux, func(next http.HandlerFunc) http.HandlerFunc { return next })
	rec := httptest.NewRecorder()
	mux.ServeHTTP(rec, httptest.NewRequest(http.MethodPost, "/api/firc/control", strings.NewReader(`{"action":"reload"}`)))
	if starts == 0 || rec.Code != http.StatusInternalServerError || !strings.Contains(rec.Body.String(), "RELOAD_FAILED") {
		t.Fatalf("starts=%d: %d %s", starts, rec.Code, rec.Body.String())
	}
}
