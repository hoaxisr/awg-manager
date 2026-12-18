package api

import (
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/updater"
)

func TestE1176Confirmation(t *testing.T) {
	h := NewUpdateHandler(updater.New("1", nil, nil, t.TempDir(), nil), nil)
	for _, tc := range []struct {
		body string
		code int
	}{
		{"", 400}, {"{}", 400}, {`{"candidateId":"old","url":"other"}`, 400}, {`{"candidateId":"old"}`, 409},
	} {
		w := httptest.NewRecorder()
		h.Apply(w, httptest.NewRequest("POST", "/api/system/update/apply", strings.NewReader(tc.body)))
		if w.Code != tc.code {
			t.Fatal(tc, w.Code, w.Body.String())
		}
	}
}

func TestUpdateConflictReasons(t *testing.T) {
	for err, want := range map[error]string{
		updater.ErrUpgradeInProgress: "UPGRADE_IN_PROGRESS",
		updater.ErrMaintenanceBusy:   "MAINTENANCE_IN_PROGRESS",
		updater.ErrRestoreInProgress: "RESTORE_IN_PROGRESS",
	} {
		if _, code, ok := applyConflict(err); !ok || code != want {
			t.Fatal(err, code)
		}
	}
}
