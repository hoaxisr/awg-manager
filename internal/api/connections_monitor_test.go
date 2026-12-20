package api

import (
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/connections"
)

func TestInvalidMonitorParams(t *testing.T) {
	h := NewConnectionsHandler(nil)
	for _, q := range []string{"monitor=q", "clientKey=name", "dstIP=host", "clientOffset=-1", "hideWait=bad", "active=2"} {
		w := httptest.NewRecorder()
		h.List(w, httptest.NewRequest("GET", "/connections?"+q, nil))
		if w.Code != 400 {
			t.Fatalf("%s: %d", q, w.Code)
		}
	}
}

func TestKillFlowIDGuardReturnsConflict(t *testing.T) {
	svc := connections.NewService(nil, nil, nil)
	h := NewConnectionsHandler(svc)
	for _, flowID := range []string{"", "0123456789abcdef01234567-0"} {
		t.Run("flowId="+flowID, func(t *testing.T) {
			w := httptest.NewRecorder()
			url := "/connections?flowId=" + flowID + "&src=10.1.1.1&dst=1.1.1.1&srcPort=1111&dstPort=443&protocol=tcp"
			h.Kill(w, httptest.NewRequest(http.MethodDelete, url, nil))
			if w.Code != http.StatusConflict {
				t.Fatalf("code = %d, want %d (body=%s)", w.Code, http.StatusConflict, w.Body.String())
			}
			if !strings.Contains(w.Body.String(), "FLOW_CHANGED") {
				t.Fatalf("expected FLOW_CHANGED in body, got %s", w.Body.String())
			}
		})
	}
}
