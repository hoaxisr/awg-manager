package api

import (
	"net/http"
	"time"

	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/traffic"
)

// monitorPeriods — периоды «Монитора трафика» и их раскладка на интервалы.
var monitorPeriods = map[string]struct {
	step time.Duration
	n    int
}{
	"3m":  {10 * time.Second, 18},
	"1h":  {time.Minute, 60},
	"3h":  {3 * time.Minute, 60},
	"24h": {15 * time.Minute, 96},
}

// TrafficMonitor returns per-tunnel traffic volume in equal time buckets for
// every managed tunnel (AWG + NativeWG), aligned across tunnels.
// GET /api/traffic/monitor?period=3m|1h|3h|24h
//
//	@Summary		Traffic monitor
//	@Tags			tunnels
//	@Produce		json
//	@Security		CookieAuth
//	@Param			period	query	string	true	"3m, 1h, 3h, or 24h"
//	@Success		200	{object}	TrafficMonitorResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/traffic/monitor [get]
func (h *TunnelsHandler) TrafficMonitor(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	period := r.URL.Query().Get("period")
	p, ok := monitorPeriods[period]
	if !ok {
		response.Error(w, "period must be one of: 3m, 1h, 3h, 24h", "INVALID_PERIOD")
		return
	}
	list, err := h.store.List()
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	hist := h.traffic
	if hist == nil {
		hist = &traffic.History{} // нет истории — нулевые интервалы, список тот же
	}
	now := time.Now()
	out := TrafficMonitorData{Period: period, StepSec: int(p.step / time.Second), Now: now.Unix(), Tunnels: make([]TrafficMonitorTunnel, 0, len(list))}
	for _, t := range list {
		bs := hist.Buckets(t.ID, now, p.step, p.n)
		dto := make([]TrafficMonitorBucket, len(bs))
		for i, b := range bs {
			dto[i] = TrafficMonitorBucket(b)
		}
		out.Tunnels = append(out.Tunnels, TrafficMonitorTunnel{ID: t.ID, Name: t.Name, Buckets: dto})
	}
	response.Success(w, out)
}

// TrafficMonitorBucket mirrors traffic.Bucket for swagger (swag не сканирует internal/traffic).
type TrafficMonitorBucket struct {
	Start   int64 `json:"t" example:"1734372000"`
	RxBytes int64 `json:"rx" example:"52428800"`
	TxBytes int64 `json:"tx" example:"1048576"`
}

// TrafficMonitorTunnel is one tunnel's bucketed volume.
type TrafficMonitorTunnel struct {
	ID      string                 `json:"id" example:"awg1"`
	Name    string                 `json:"name" example:"WARP"`
	Buckets []TrafficMonitorBucket `json:"buckets"`
}

// TrafficMonitorData is the payload of GET /traffic/monitor.
type TrafficMonitorData struct {
	Period  string `json:"period" example:"1h"`
	StepSec int    `json:"stepSec" example:"60"`
	// Now — момент ответа (unix с): последний интервал содержит его и ещё не
	// закончился, скорость в нём — на (now - t), а не на stepSec.
	Now     int64                  `json:"now" example:"1734372030"`
	Tunnels []TrafficMonitorTunnel `json:"tunnels"`
}

// TrafficMonitorResponse is the envelope for GET /traffic/monitor.
type TrafficMonitorResponse struct {
	Success bool               `json:"success" example:"true"`
	Data    TrafficMonitorData `json:"data"`
}
