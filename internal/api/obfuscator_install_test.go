package api

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/obfuscator/install"
)

type obfInstallerStub struct {
	status       install.Status
	installErr   error
	uninstallErr error
	installed    []string
	uninstalled  []string
}

func (s *obfInstallerStub) Status(sub string) (install.Status, error) {
	if sub != "obf-phobos" {
		return install.Status{}, errors.New("неизвестная подсистема")
	}
	return s.status, nil
}
func (s *obfInstallerStub) EnsureInstalled(_ context.Context, sub string) (string, error) {
	s.installed = append(s.installed, sub)
	return "/opt/bin/x", s.installErr
}
func (s *obfInstallerStub) Uninstall(sub string) error {
	s.uninstalled = append(s.uninstalled, sub)
	return s.uninstallErr
}

func obfPost(h http.HandlerFunc, body string) *httptest.ResponseRecorder {
	rec := httptest.NewRecorder()
	h(rec, httptest.NewRequest(http.MethodPost, "/", strings.NewReader(body)))
	return rec
}

func obfCode(t *testing.T, rec *httptest.ResponseRecorder) string {
	t.Helper()
	var e struct {
		Code string `json:"code"`
	}
	_ = json.Unmarshal(rec.Body.Bytes(), &e)
	return e.Code
}

func TestObfuscatorInstall_Status(t *testing.T) {
	stub := &obfInstallerStub{status: install.Status{BinariesPresent: true, InstallVersion: "1", Instances: 2}}
	h := NewObfuscatorInstallHandler(stub)

	rec := httptest.NewRecorder()
	h.Status(rec, httptest.NewRequest(http.MethodGet, "/api/obfuscator/install/status?subsystem=obf-phobos", nil))
	if rec.Code != http.StatusOK {
		t.Fatalf("код = %d: %s", rec.Code, rec.Body.String())
	}
	var env struct {
		Success bool           `json:"success"`
		Data    map[string]any `json:"data"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &env); err != nil || !env.Success {
		t.Fatalf("конверт: %v %s", err, rec.Body.String())
	}
	// json-имена — контракт фронта.
	for _, k := range []string{"binariesPresent", "installAvailable", "updateAvailable", "installing", "instances", "installVersion"} {
		if _, ok := env.Data[k]; !ok {
			t.Errorf("в теле нет поля %q: %v", k, env.Data)
		}
	}

	rec = httptest.NewRecorder()
	h.Status(rec, httptest.NewRequest(http.MethodGet, "/x?subsystem=nope", nil))
	if rec.Code != http.StatusBadRequest {
		t.Errorf("неизвестная подсистема: код %d", rec.Code)
	}
	rec = httptest.NewRecorder()
	h.Status(rec, httptest.NewRequest(http.MethodPost, "/x?subsystem=obf-phobos", nil))
	if rec.Code != http.StatusMethodNotAllowed {
		t.Errorf("чужой метод: код %d", rec.Code)
	}
}

func TestObfuscatorInstall_InstallPublishesInvalidation(t *testing.T) {
	stub := &obfInstallerStub{}
	h := NewObfuscatorInstallHandler(stub)
	bus := events.NewBus()
	h.SetEventBus(bus)
	_, ch, unsub := bus.Subscribe()
	defer unsub()

	rec := obfPost(h.Install, `{"subsystem":"obf-phobos"}`)
	if rec.Code != http.StatusOK || len(stub.installed) != 1 || stub.installed[0] != "obf-phobos" {
		t.Fatalf("код=%d installed=%v body=%s", rec.Code, stub.installed, rec.Body.String())
	}
	ev := <-ch
	if ev.Type != events.EventResourceInvalidated {
		t.Fatalf("событие: %+v", ev)
	}
}

func TestObfuscatorInstall_Rejections(t *testing.T) {
	stub := &obfInstallerStub{installErr: errors.New("нет сети")}
	h := NewObfuscatorInstallHandler(stub)

	if rec := obfPost(h.Install, `{`); obfCode(t, rec) != "BAD_REQUEST" {
		t.Errorf("битое тело: %s", rec.Body.String())
	}
	if rec := obfPost(h.Install, `{"subsystem":"nope"}`); obfCode(t, rec) != "BAD_REQUEST" || len(stub.installed) != 0 {
		t.Errorf("неизвестная подсистема: %s", rec.Body.String())
	}
	if rec := obfPost(h.Install, `{"subsystem":"obf-phobos"}`); obfCode(t, rec) != "OBFUSCATOR_INSTALL_FAILED" {
		t.Errorf("отказ установки: %s", rec.Body.String())
	}
	rec := httptest.NewRecorder()
	h.Install(rec, httptest.NewRequest(http.MethodGet, "/", nil))
	if rec.Code != http.StatusMethodNotAllowed {
		t.Errorf("чужой метод: код %d", rec.Code)
	}
}

func TestObfuscatorInstall_Uninstall(t *testing.T) {
	stub := &obfInstallerStub{}
	h := NewObfuscatorInstallHandler(stub)
	if rec := obfPost(h.Uninstall, `{"subsystem":"obf-phobos"}`); rec.Code != http.StatusOK || stub.uninstalled[0] != "obf-phobos" {
		t.Fatalf("код=%d %s", rec.Code, rec.Body.String())
	}

	stub.uninstallErr = install.ErrInstancesExist
	rec := obfPost(h.Uninstall, `{"subsystem":"obf-phobos"}`)
	if rec.Code != http.StatusConflict || obfCode(t, rec) != "OBFUSCATOR_IN_USE" {
		t.Fatalf("гейт: код=%d %s", rec.Code, rec.Body.String())
	}

	stub.uninstallErr = errors.New("диск")
	if rec := obfPost(h.Uninstall, `{"subsystem":"obf-phobos"}`); obfCode(t, rec) != "OBFUSCATOR_UNINSTALL_FAILED" {
		t.Fatalf("отказ: %s", rec.Body.String())
	}
}

type clearStub struct {
	obfInstallerStub
	calls int
}

func (s *clearStub) ClearDownload(string) error { s.calls++; return s.uninstallErr }
func TestClearDownloadCannotUninstall(t *testing.T) {
	s := &clearStub{}
	h := NewObfuscatorInstallHandler(s)
	for _, want := range []int{200, 409} {
		if want == 409 {
			s.uninstallErr = install.ErrInstancesExist
		}
		if w := obfPost(h.ClearDownload, `{"subsystem":"obf-phobos"}`); w.Code != want {
			t.Fatal(w.Code, w.Body.String())
		}
	}
	if s.calls != 2 || len(s.uninstalled) != 0 {
		t.Fatal(s.calls, s.uninstalled)
	}
}
