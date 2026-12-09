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

	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
)

type fakeCaps []string

func (c fakeCaps) HasCapability(_ context.Context, token string) bool {
	for _, t := range c {
		if t == token {
			return true
		}
	}
	return false
}

func desync2Outbound() router.Outbound {
	return router.Outbound{Type: "desync2", Tag: "dpi2", BindInterface: "nwg0", DesyncFields: router.DesyncFields{
		Preset: "split", Profiles: json.RawMessage(`[{"network":"tcp","stages":[]}]`),
	}}
}

// Ядро без desync2: сохранять нельзя, бинарь не запускается.
func TestCheckDesync2_UnsupportedCore(t *testing.T) {
	marker := filepath.Join(t.TempDir(), "runs")
	fakeDesyncBinary(t, `echo run >> `+marker)
	for name, caps := range map[string]capabilityProbe{"old core": fakeCaps{"forkop-desync-v1"}, "unknown": nil} {
		if err := checkDesyncOutbound(context.Background(), desync2Outbound(), caps); !errors.Is(err, errDesync2Unsupported) {
			t.Errorf("%s: err = %v, want errDesync2Unsupported", name, err)
		}
	}
	if _, err := os.Stat(marker); err == nil {
		t.Error("binary must not run without the capability")
	}
	// v1 гейт не задевает.
	fakeDesyncBinary(t, `cat >/dev/null`)
	if err := checkDesyncOutbound(context.Background(), router.Outbound{Type: "desync", Tag: "d"}, nil); err != nil {
		t.Errorf("v1: %v", err)
	}
}

// Значения проверяет `awgm-box desync2 check`: неизвестный пресет — ошибка ядра.
func TestCheckDesync2_RunsCoreCheck(t *testing.T) {
	stdin := filepath.Join(t.TempDir(), "stdin")
	fakeDesyncBinary(t, `
case " $* " in *" desync2 check "*) ;; *) echo "Error: wrong command $*" >&2; exit 1;; esac
cat > `+stdin+`
grep -q '"preset":"nope"' `+stdin+` && { echo 'Error: unknown desync2 preset "nope"' >&2; exit 1; }
exit 0`)
	caps := fakeCaps{singbox.CapDesync2}
	if err := checkDesyncOutbound(context.Background(), desync2Outbound(), caps); err != nil {
		t.Fatalf("valid desync2: %v", err)
	}
	got, _ := os.ReadFile(stdin)
	if want := `{"preset":"split","profiles":[{"network":"tcp","stages":[]}]}`; string(got) != want {
		t.Errorf("check stdin:\n got %s\nwant %s", got, want)
	}
	bad := desync2Outbound()
	bad.Preset = "nope"
	err := checkDesyncOutbound(context.Background(), bad, caps)
	if err == nil || !strings.Contains(err.Error(), `unknown desync2 preset "nope"`) {
		t.Errorf("unknown preset: err = %v", err)
	}
}

func TestWriteDesyncCheckError(t *testing.T) {
	w := httptest.NewRecorder()
	if writeDesyncCheckError(w, errDesync2Unsupported) != true || w.Code != http.StatusPreconditionFailed || !strings.Contains(w.Body.String(), "DESYNC2_UNSUPPORTED") {
		t.Errorf("unsupported: %d %s", w.Code, w.Body)
	}
	w = httptest.NewRecorder()
	if writeDesyncCheckError(w, errors.New("bad ttl")) != true || w.Code != http.StatusBadRequest {
		t.Errorf("invalid: %d %s", w.Code, w.Body)
	}
	if writeDesyncCheckError(httptest.NewRecorder(), nil) {
		t.Error("nil error must not write")
	}
}

func TestDesync2Profiles(t *testing.T) {
	fakeDesyncBinary(t, `
case " $* " in *" desync2 profiles "*) ;; *) exit 1;; esac
echo '[{"name":"split","title":"split","options":{"preset":"split","profiles":[]}},{"name":"auto","title":"auto","options":{}}]'`)
	get := func(caps capabilityProbe) *httptest.ResponseRecorder {
		w := httptest.NewRecorder()
		h := &SingboxRouterHandler{caps: caps}
		h.Desync2Profiles(w, httptest.NewRequest(http.MethodGet, "/api/singbox/router/desync2/profiles", nil))
		return w
	}
	w := get(fakeCaps{singbox.CapDesync2})
	if w.Code != http.StatusOK {
		t.Fatalf("code %d: %s", w.Code, w.Body)
	}
	if want := `"data":[{"name":"split","title":"split"},{"name":"auto","title":"auto"}]`; !strings.Contains(w.Body.String(), want) {
		t.Errorf("body %s, want %s", w.Body, want)
	}
	if w := get(fakeCaps{}); w.Code != http.StatusPreconditionFailed {
		t.Errorf("old core: code %d", w.Code)
	}
}
