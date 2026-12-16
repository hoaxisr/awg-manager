package api

import (
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/traffic"
)

func monitorHandler(t *testing.T, withHistory bool) *TunnelsHandler {
	t.Helper()
	store := storage.NewAWGTunnelStoreWithLockDir(t.TempDir(), t.TempDir())
	for _, tn := range []storage.AWGTunnel{{ID: "awg1", Name: "WARP", Backend: "kernel"}, {ID: "nwg0", Name: "Дом", Backend: "nativewg"}} {
		if err := store.Create(&tn); err != nil {
			t.Fatal(err)
		}
	}
	h := &TunnelsHandler{store: store}
	if withHistory {
		hist := traffic.New()
		t.Cleanup(hist.Stop)
		hist.Feed("awg1", 0, 0)
		h.SetTrafficHistory(hist)
	}
	return h
}

func getMonitor(h *TunnelsHandler, period string) *httptest.ResponseRecorder {
	rr := httptest.NewRecorder()
	h.TrafficMonitor(rr, httptest.NewRequest(http.MethodGet, "/api/traffic/monitor?period="+period, nil))
	return rr
}

func TestTrafficMonitor_RejectsUnknownPeriod(t *testing.T) {
	h := monitorHandler(t, true)
	for _, p := range []string{"5m", "", "1d"} {
		if rr := getMonitor(h, p); rr.Code != http.StatusBadRequest {
			t.Errorf("period=%q: want 400, got %d", p, rr.Code)
		}
	}
}

type monitorResp struct {
	Data struct {
		Period  string `json:"period"`
		StepSec int    `json:"stepSec"`
		Now     int64  `json:"now"`
		Tunnels []struct {
			ID      string           `json:"id"`
			Name    string           `json:"name"`
			Buckets []traffic.Bucket `json:"buckets"`
		} `json:"tunnels"`
	} `json:"data"`
}

func decodeMonitor(t *testing.T, rr *httptest.ResponseRecorder) monitorResp {
	t.Helper()
	if rr.Code != http.StatusOK {
		t.Fatalf("status %d: %s", rr.Code, rr.Body)
	}
	var r monitorResp
	if err := json.Unmarshal(rr.Body.Bytes(), &r); err != nil {
		t.Fatal(err)
	}
	return r
}

func TestTrafficMonitor_ListsStoreTunnelsWithBuckets(t *testing.T) {
	r := decodeMonitor(t, getMonitor(monitorHandler(t, true), "1h"))
	if r.Data.Period != "1h" || r.Data.StepSec != 60 || len(r.Data.Tunnels) != 2 {
		t.Fatalf("got %+v", r.Data)
	}
	names := map[string]string{}
	for _, tn := range r.Data.Tunnels {
		if len(tn.Buckets) != 60 {
			t.Fatalf("%s: %d buckets, want 60", tn.ID, len(tn.Buckets))
		}
		names[tn.ID] = tn.Name
	}
	if names["awg1"] != "WARP" || names["nwg0"] != "Дом" {
		t.Fatalf("names %v", names)
	}
}

func TestTrafficMonitor_NoHistoryWired(t *testing.T) {
	r := decodeMonitor(t, getMonitor(monitorHandler(t, false), "3m"))
	if r.Data.StepSec != 10 || len(r.Data.Tunnels) != 2 || len(r.Data.Tunnels[0].Buckets) != 18 {
		t.Fatalf("got %+v", r.Data)
	}
}

// now — чтобы фронт делил незавершённый последний интервал на прошедшее время.
func TestTrafficMonitor_ReturnsNowInsideLastBucket(t *testing.T) {
	r := decodeMonitor(t, getMonitor(monitorHandler(t, true), "3m"))
	last := r.Data.Tunnels[0].Buckets[len(r.Data.Tunnels[0].Buckets)-1].Start
	if r.Data.Now < last || r.Data.Now >= last+10 {
		t.Fatalf("now %d not inside last bucket [%d,%d)", r.Data.Now, last, last+10)
	}
}
