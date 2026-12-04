package api

import (
	"bytes"
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel/service"
)

// importStubSvc — импортёр, отдающий запись, которой НЕТ в сторе: пост-импортная
// дозапись дефолтов упадёт с ErrNotFound.
type importStubSvc struct {
	stubTunnelSvc
	imported *service.TunnelWithStatus
	// link — связь, с которой хендлер позвал Import: она обязана уехать в
	// СОЗДАНИЕ записи, а не дописываться после (PF21).
	link service.ImportLink
	// content/name — то, что хендлер отдал сервису: по ним видно, каким
	// конфиг доехал до разбора (декодированная ссылка, снятые `= none`).
	content string
	name    string
	// importErr — отказ импортёра, если тест его задал.
	importErr error
}

func (s *importStubSvc) Import(_ context.Context, content, name, _ string, link service.ImportLink) (*service.TunnelWithStatus, error) {
	s.link, s.content, s.name = link, content, name
	if s.importErr != nil {
		return nil, s.importErr
	}
	return s.imported, nil
}

// Get переопределён, потому что после дозаписи хендлер идёт в
// BuildTunnelResponse: без него ответ стал бы IMPORT_FAILED по чужой причине.
func (s *importStubSvc) Get(context.Context, string) (*service.TunnelWithStatus, error) {
	return s.imported, nil
}

type appLogSpy struct {
	entries []string
}

func (s *appLogSpy) AppLog(level logging.Level, group, subgroup, action, target, message string) {
	s.entries = append(s.entries, string(level)+"|"+action+"|"+message)
}

// F53: провал дозаписи пост-импортных дефолтов больше не глотается —
// импорт остаётся успешным, но отказ виден в журнале.
func TestImportConf_WarnsWhenPostImportDefaultsFail(t *testing.T) {
	store := storage.NewAWGTunnelStore(t.TempDir())
	svc := &importStubSvc{imported: &service.TunnelWithStatus{ID: "awg9", Name: "imported"}}
	spy := &appLogSpy{}
	h := NewImportHandler(svc, store, spy)

	body, _ := json.Marshal(map[string]string{"content": "[Interface]", "name": "imported"})
	req := httptest.NewRequest(http.MethodPost, "/api/tunnels/import", bytes.NewReader(body))
	rec := httptest.NewRecorder()
	h.ImportConf(rec, req)

	if rec.Code != http.StatusOK {
		t.Fatalf("status = %d, want 200 (импорт уже успешен, отказ дозаписи его не отменяет)", rec.Code)
	}
	found := false
	for _, e := range spy.entries {
		if bytes.Contains([]byte(e), []byte("persist post-import defaults")) {
			found = true
		}
	}
	if !found {
		t.Errorf("журнал = %v, want Warn о провале дозаписи пост-импортных дефолтов", spy.entries)
	}
}
