package server

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
)

// Оба обработчика firc заняты одними путями: регистрируется один, иначе mux
// паникует на повторе.
func TestRegisterSingboxRoutes_FircPkgHandlerReplacesOld(t *testing.T) {
	root := t.TempDir()
	det := fircpkg.NewDetector(root)
	d := fircpkg.NewInitDaemon(root, nil, func() string { return fircpkg.FlagPath })
	eng := fircpkg.NewEngine(det, d, fircpkg.Hooks{
		GetCurrentEngine: func(context.Context) (string, error) { return "sing-box", nil },
	})
	mgr := fircpkg.NewManager(eng, det, d, nil, "", nil, nil)
	s := &Server{
		fircHandler:    api.NewFircHandler(nil),
		fircPkgHandler: api.NewFircPkgHandler(det, eng, mgr, d, "", ""),
	}
	mux := http.NewServeMux()
	s.registerSingboxRoutes(mux, &routeHandlers{guarded: func(f http.HandlerFunc) http.HandlerFunc { return f }})

	rec := httptest.NewRecorder()
	mux.ServeHTTP(rec, httptest.NewRequest(http.MethodGet, "/api/firc/status", nil))
	var env struct {
		Data struct {
			State string `json:"state"`
		} `json:"data"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &env); err != nil || rec.Code != http.StatusOK || env.Data.State != "absent" {
		t.Fatalf("status %d %s", rec.Code, rec.Body.String())
	}
}
