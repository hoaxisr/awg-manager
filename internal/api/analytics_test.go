package api

import (
	"net/http/httptest"
	"testing"
)

func TestInvalidConnectionPresentation(t *testing.T) {
	for _, q := range []string{"presentation=monitor", "monitor=true&presentation=invalid", "monitor=true&presentation=analytics&dimension=group", "monitor=true&presentation=monitor&rankOffset=1", "monitor=true&presentation=monitor&destinationKey=ip:bad", "monitor=true&presentation=analytics&dimension=group&metric=bytes&rankOffset=3"} {
		r := httptest.NewRequest("GET", "/connections?"+q, nil)
		w := httptest.NewRecorder()
		NewConnectionsHandler(nil).List(w, r)
		if w.Code != 400 {
			t.Fatalf("%s: %d", q, w.Code)
		}
	}
}
