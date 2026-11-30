package api

import (
	"context"
	"errors"
	"net/http"
	"os"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
)

const (
	desyncScanAttempts = 3  // «найден» — все пробы успешны
	desyncScanWanted   = 3  // сколько найденных достаточно
	desyncGoldenCount  = 45 // профили Golden — zapret-1…zapret-45
)

// desyncScanBaseline — без desync: понять, нужен ли он вообще.
var desyncScanBaseline = router.DesyncFields{Preset: "custom", Mode: "none"}

// desyncScanSet — кандидаты набора; nil — набора нет. Пресет целиком, без
// полей формы: fake-поля при не-fake режиме и любые TCP-поля при chain форк
// отвергает.
func desyncScanSet(name string) []string {
	switch name {
	case "base":
		return []string{"split", "tlsrec", "disorder", "fake", "fake_split", "oob"}
	case "golden":
		presets := make([]string, desyncGoldenCount)
		for i := range presets {
			presets[i] = "zapret-" + strconv.Itoa(i+1)
		}
		return presets
	}
	return nil
}

// desyncScanJob — одна фоновая задача подбора на демон; состояние в памяти.
type desyncScanJob struct {
	mu     sync.Mutex
	run    uint64 // поколение: остановленный прогон не пишет в следующий
	cancel context.CancelFunc
	state  SingboxRouterDesyncScanState
	// probe подменяется в тестах; nil — runDesyncProbe.
	probe func(context.Context, router.Outbound, string, string, time.Duration) (SingboxRouterDesyncProbeResult, error)
}

func (j *desyncScanJob) snapshot() SingboxRouterDesyncScanState {
	j.mu.Lock()
	defer j.mu.Unlock()
	s := j.state
	s.Rows = append([]SingboxRouterDesyncScanRow{}, s.Rows...)
	return s
}

// updateScan меняет состояние прогона run; false — прогон уже не текущий.
func (h *SingboxRouterHandler) updateScan(run uint64, mut func(*SingboxRouterDesyncScanState)) bool {
	h.scan.mu.Lock()
	current := run == h.scan.run && h.scan.state.Running
	if current {
		mut(&h.scan.state)
	}
	h.scan.mu.Unlock()
	if current {
		h.bus.PublishInvalidated(events.ResourceSingboxDesyncScan, "progress")
	}
	return current
}

func (h *SingboxRouterHandler) runScan(ctx context.Context, run uint64, candidates []string, bind, target, protocol string) {
	probe := h.scan.probe
	if probe == nil {
		probe = runDesyncProbe
	}
	finish := func(outcome, msg string) {
		h.updateScan(run, func(s *SingboxRouterDesyncScanState) {
			s.Running, s.Outcome, s.Error = false, outcome, msg
		})
	}
	for i, preset := range slices.Concat([]string{""}, candidates) {
		baseline := i == 0
		fields := router.DesyncFields{Preset: preset}
		row := SingboxRouterDesyncScanRow{Label: preset, Preset: preset}
		if baseline {
			fields = desyncScanBaseline
			row = SingboxRouterDesyncScanRow{Label: "none", Preset: fields.Preset, Mode: fields.Mode}
		}
		o := router.Outbound{Type: "desync", Tag: "scan", BindInterface: bind, DesyncFields: fields}
		for row.Attempts < desyncScanAttempts && row.Successes == row.Attempts {
			res, err := probe(ctx, o, target, protocol, desyncScanProbeTimeout)
			if ctx.Err() != nil {
				return // «Стоп»: состояние уже записано
			}
			row.Attempts++
			if err != nil {
				var input errProbeInput
				if baseline && errors.As(err, &input) {
					finish("error", input.msg) // цель или аргументы негодны для всех
					return
				}
				res = SingboxRouterDesyncProbeResult{Target: target, Protocol: protocol, Error: err.Error()}
			}
			if baseline && !res.Success && res.Stage == "dns" {
				finish("error", res.Error) // цель не разрешилась — так же упадут все
				return
			}
			row.Result = res
			if res.Success {
				row.Successes++
			}
		}
		works := row.Successes == desyncScanAttempts
		found := 0
		if !h.updateScan(run, func(s *SingboxRouterDesyncScanState) {
			s.Rows = append(s.Rows, row)
			if !baseline {
				s.Done++
				if works {
					s.Found++
				}
			}
			found = s.Found
		}) {
			return
		}
		switch {
		case baseline && works:
			finish("direct_ok", "")
			return
		case found == desyncScanWanted:
			finish("found", "")
			return
		}
	}
	finish("exhausted", "")
}

// DesyncScan runs the strategy search as one background job.
//
//	@Summary		Background desync strategy scan
//	@Description	POST starts the scan (set base = preset modes, golden = zapret-1..45; TLS or https only for golden): "no desync" first, then candidates one by one, 3 of 3 successful probes count as found, stops at 3 found. Only bind_interface of outbound is used. GET returns the state, DELETE stops. Progress is announced by resource:invalidated singbox.router.desyncScan.
//	@Tags			singbox-router
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			body	body		SingboxRouterDesyncScanRequest	false	"POST only"
//	@Success		200		{object}	SingboxRouterDesyncScanResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		405		{object}	APIErrorEnvelope
//	@Failure		409		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/singbox/router/desync/scan [get]
//	@Router			/singbox/router/desync/scan [post]
//	@Router			/singbox/router/desync/scan [delete]
func (h *SingboxRouterHandler) DesyncScan(w http.ResponseWriter, r *http.Request) {
	switch r.Method {
	case http.MethodGet:
	case http.MethodDelete:
		h.scan.mu.Lock()
		stopped := h.scan.state.Running
		if stopped {
			h.scan.cancel()
			h.scan.state.Running, h.scan.state.Outcome = false, "stopped"
		}
		h.scan.mu.Unlock()
		if stopped {
			h.bus.PublishInvalidated(events.ResourceSingboxDesyncScan, "stopped")
		}
	default:
		if !h.startScan(w, r) {
			return
		}
	}
	response.Success(w, h.scan.snapshot())
}

// startScan запускает задачу; false — ответ уже записан.
func (h *SingboxRouterHandler) startScan(w http.ResponseWriter, r *http.Request) bool {
	body, ok := decodeDesyncProbe(w, r)
	if !ok {
		return false
	}
	candidates := desyncScanSet(body.Set)
	if candidates == nil {
		response.BadRequest(w, "set must be base or golden")
		return false
	}
	// Профили — цепочки по TLS ClientHello: обычный HTTP они не меняют.
	if body.Set == "golden" && body.Protocol == "http" && !strings.HasPrefix(strings.ToLower(body.Target), "https://") {
		response.BadRequest(w, "golden set needs TLS or an https:// target")
		return false
	}
	if _, err := os.Stat(desyncBinary()); err != nil {
		response.InternalError(w, err.Error())
		return false
	}
	h.scan.mu.Lock()
	if h.scan.state.Running {
		h.scan.mu.Unlock()
		response.ErrorWithStatus(w, http.StatusConflict, "desync scan is already running", "DESYNC_SCAN_BUSY")
		return false
	}
	// Задача переживает запрос: окно можно закрыть.
	ctx, cancel := context.WithCancel(context.Background())
	h.scan.run++
	run := h.scan.run
	h.scan.cancel = cancel
	h.scan.state = SingboxRouterDesyncScanState{
		Running: true, Set: body.Set, Target: body.Target, Protocol: body.Protocol,
		BindInterface: body.Outbound.BindInterface, Total: len(candidates),
	}
	h.scan.mu.Unlock()
	h.bus.PublishInvalidated(events.ResourceSingboxDesyncScan, "started")
	go func() {
		defer cancel()
		h.runScan(ctx, run, candidates, body.Outbound.BindInterface, body.Target, body.Protocol)
	}()
	return true
}
