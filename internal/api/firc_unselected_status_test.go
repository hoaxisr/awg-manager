package api

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"strconv"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/firc"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// Демон без выбранного AWGM Route (недоделанный откат) виден в статусе: по
// running панель показывает «Стоп».
func TestFircStatus_UnselectedReportsRunningDaemon(t *testing.T) {
	dir := t.TempDir()
	// Скан /proc идёт по всему хосту: имя уникально для процесса теста.
	bin := filepath.Join(dir, "fircd-t"+strconv.Itoa(os.Getpid()))
	store := storage.NewSettingsStore(t.TempDir())
	if err := store.Update(func(s *storage.Settings) error {
		s.SingboxRouter.RoutingEngine = "sing-box"
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	h := NewFircHandler(firc.NewOperator(firc.Options{ConfigDir: dir, SocketPath: filepath.Join(dir, "s"), FircdBinary: bin}))
	h.SetSettingsStore(store)
	mux := http.NewServeMux()
	h.RegisterRoutes(mux, func(next http.HandlerFunc) http.HandlerFunc { return next })
	status := func() firc.Status {
		rec := httptest.NewRecorder()
		mux.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/api/firc/status", nil))
		var out struct {
			Data firc.Status `json:"data"`
		}
		if err := json.Unmarshal(rec.Body.Bytes(), &out); err != nil || rec.Code != http.StatusOK {
			t.Fatalf("code %d err %v: %s", rec.Code, err, rec.Body.String())
		}
		return out.Data
	}

	if st := status(); st.Running || st.Selected {
		t.Fatalf("без демона: %+v", st)
	}
	// Процесс с именем демона; IPC при невыбранном AWGM Route не трогается.
	cmd := exec.Command("sh", "-c", "read x")
	cmd.Args[0] = bin
	stdin, err := cmd.StdinPipe()
	if err != nil {
		t.Fatal(err)
	}
	if err := cmd.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = stdin.Close(); _ = cmd.Wait() })
	if st := status(); !st.Running || st.Selected {
		t.Fatalf("демон запущен: %+v", st)
	}
	// Окно снимков читает ту же правду, что и статус.
	rec := httptest.NewRecorder()
	mux.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/api/firc/migrate/state", nil))
	var mig struct {
		Data firc.MigrationOverviewResponse `json:"data"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &mig); err != nil || !mig.Data.FircRunning {
		t.Fatalf("migrate state: err %v: %s", err, rec.Body.String())
	}
}
