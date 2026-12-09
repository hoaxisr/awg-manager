package api

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
)

// scanProbe — поддельная проба: решает по пресету и номеру попытки.
type scanProbe struct {
	mu    sync.Mutex
	calls map[string]int
	last  router.Outbound
	reply func(ctx context.Context, preset string, attempt int) (bool, error)
}

func (p *scanProbe) run(ctx context.Context, o router.Outbound, _, _ string, _ time.Duration) (SingboxRouterDesyncProbeResult, error) {
	p.mu.Lock()
	p.calls[o.Preset]++
	n := p.calls[o.Preset]
	p.last = o
	p.mu.Unlock()
	ok, err := p.reply(ctx, o.Preset, n)
	return SingboxRouterDesyncProbeResult{Success: ok, Protocol: "tls"}, err
}

func (p *scanProbe) count(preset string) int {
	p.mu.Lock()
	defer p.mu.Unlock()
	return p.calls[preset]
}

func newScan(t *testing.T, reply func(ctx context.Context, preset string, attempt int) (bool, error)) (*SingboxRouterHandler, *scanProbe) {
	t.Helper()
	fakeDesyncBinary(t, "exit 0")
	p := &scanProbe{calls: map[string]int{}, reply: reply}
	h := &SingboxRouterHandler{}
	h.scan.probe = p.run
	return h, p
}

func scanCall(t *testing.T, h *SingboxRouterHandler, method, body string) (int, SingboxRouterDesyncScanState) {
	t.Helper()
	w := httptest.NewRecorder()
	h.DesyncScan(w, httptest.NewRequest(method, "/api/singbox/router/desync/scan", strings.NewReader(body)))
	var resp struct {
		Data SingboxRouterDesyncScanState `json:"data"`
	}
	if w.Code == http.StatusOK {
		if err := json.Unmarshal(w.Body.Bytes(), &resp); err != nil {
			t.Fatal(err)
		}
	}
	return w.Code, resp.Data
}

func scanBody(set string) string {
	return `{"outbound":{"type":"desync","tag":"d","bind_interface":"nwg0","preset":"auto"},"target":"a:443","protocol":"tls","set":"` + set + `"}`
}

func waitScan(t *testing.T, h *SingboxRouterHandler) SingboxRouterDesyncScanState {
	t.Helper()
	for deadline := time.Now().Add(5 * time.Second); time.Now().Before(deadline); time.Sleep(time.Millisecond) {
		if _, s := scanCall(t, h, http.MethodGet, ""); !s.Running {
			return s
		}
	}
	t.Fatal("scan did not finish")
	return SingboxRouterDesyncScanState{}
}

func runScan(t *testing.T, set string, reply func(ctx context.Context, preset string, attempt int) (bool, error)) (SingboxRouterDesyncScanState, *scanProbe) {
	t.Helper()
	h, p := newScan(t, reply)
	if code, _ := scanCall(t, h, http.MethodPost, scanBody(set)); code != http.StatusOK {
		t.Fatalf("start: %d", code)
	}
	return waitScan(t, h), p
}

func TestDesyncScanDirectOK(t *testing.T) {
	s, _ := runScan(t, "golden", func(context.Context, string, int) (bool, error) { return true, nil })
	if s.Outcome != "direct_ok" || s.Done != 0 || len(s.Rows) != 1 || s.Rows[0].Label != "none" || s.Rows[0].Successes != 3 {
		t.Fatalf("%+v", s)
	}
}

func TestDesyncScanStopsAtThreeFound(t *testing.T) {
	good := []string{"zapret-2", "zapret-5", "zapret-7", "zapret-9"}
	s, p := runScan(t, "golden", func(_ context.Context, preset string, _ int) (bool, error) {
		return slices.Contains(good, preset), nil
	})
	if s.Outcome != "found" || s.Found != 3 || s.Done != 7 || s.Total != 45 || p.count("zapret-9") != 0 {
		t.Fatalf("%+v", s)
	}
	for _, row := range s.Rows {
		if slices.Contains(good, row.Preset) && (row.Attempts != 3 || row.Successes != 3) {
			t.Fatalf("row %+v", row)
		}
	}
	if p.last.BindInterface != "nwg0" || p.last.Mode != "" || s.BindInterface != "nwg0" || s.Target != "a:443" || s.Set != "golden" {
		t.Fatalf("outbound %+v state %+v", p.last, s)
	}
}

func TestDesyncScanFlakyCandidateNotFound(t *testing.T) {
	s, p := runScan(t, "base", func(_ context.Context, preset string, attempt int) (bool, error) {
		return preset == "split" && attempt == 1, nil
	})
	if s.Outcome != "exhausted" || s.Found != 0 || p.count("split") != 2 {
		t.Fatalf("%+v split=%d", s, p.count("split"))
	}
}

func TestDesyncScanExhausted(t *testing.T) {
	s, _ := runScan(t, "base", func(context.Context, string, int) (bool, error) { return false, nil })
	if s.Outcome != "exhausted" || s.Done != 6 || s.Total != 6 || len(s.Rows) != 7 {
		t.Fatalf("%+v", s)
	}
}

func TestDesyncScanErrors(t *testing.T) {
	s, _ := runScan(t, "base", func(context.Context, string, int) (bool, error) { return false, errProbeInput{"bad target"} })
	if s.Outcome != "error" || s.Error != "bad target" {
		t.Fatalf("%+v", s)
	}
	// Отказ одного кандидата — строка с причиной, перебор идёт дальше.
	for name, failure := range map[string]error{
		"rejected": errProbeInput{"needs NET_ADMIN"},
		"timeout":  context.DeadlineExceeded,
		"other":    errors.New("boom"),
	} {
		t.Run(name, func(t *testing.T) {
			s, _ := runScan(t, "base", func(_ context.Context, preset string, _ int) (bool, error) {
				if preset == "split" {
					return false, failure
				}
				return false, nil
			})
			if s.Outcome != "exhausted" || s.Done != 6 || s.Rows[1].Result.Error != failure.Error() {
				t.Fatalf("%+v", s)
			}
		})
	}
}

func TestDesyncScanStopAndRestart(t *testing.T) {
	entered := make(chan struct{}, 1)
	release := make(chan struct{})
	finished := make(chan struct{})
	var once sync.Once
	h, _ := newScan(t, func(_ context.Context, preset string, _ int) (bool, error) {
		blocked := false
		if preset == "split" {
			once.Do(func() { blocked = true })
		}
		if blocked {
			entered <- struct{}{}
			<-release // старый прогон «возвращается» уже после нового старта
			defer close(finished)
			return false, errProbeInput{"stale"}
		}
		return false, nil
	})
	scanCall(t, h, http.MethodPost, scanBody("base"))
	<-entered
	if code, _ := scanCall(t, h, http.MethodPost, scanBody("base")); code != http.StatusConflict {
		t.Fatalf("second start: %d", code)
	}
	code, s := scanCall(t, h, http.MethodDelete, "")
	if code != http.StatusOK || s.Running || s.Outcome != "stopped" || len(s.Rows) != 1 {
		t.Fatalf("stop: %d %+v", code, s)
	}
	if code, _ := scanCall(t, h, http.MethodPost, scanBody("base")); code != http.StatusOK {
		t.Fatalf("restart: %d", code)
	}
	second := waitScan(t, h)
	close(release)
	<-finished
	time.Sleep(20 * time.Millisecond)
	_, after := scanCall(t, h, http.MethodGet, "")
	if after.Outcome != "exhausted" || len(after.Rows) != len(second.Rows) || after.Done != 6 {
		t.Fatalf("stale run wrote into the new one: %+v", after)
	}
}

func TestDesyncScanIdleAndValidation(t *testing.T) {
	h, _ := newScan(t, nil)
	w := httptest.NewRecorder()
	h.DesyncScan(w, httptest.NewRequest(http.MethodGet, "/x", nil))
	if w.Code != http.StatusOK || !strings.Contains(w.Body.String(), `"running":false`) || !strings.Contains(w.Body.String(), `"rows":[]`) {
		t.Fatalf("idle: %d %s", w.Code, w.Body)
	}
	for name, body := range map[string]string{
		"unknown set": scanBody("silver"),
		"golden http": `{"outbound":{"type":"desync","tag":"d"},"target":"http://a/","protocol":"http","set":"golden"}`,
		"no target":   `{"outbound":{"type":"desync","tag":"d"},"target":"","protocol":"tls","set":"base"}`,
	} {
		if code, _ := scanCall(t, h, http.MethodPost, body); code != http.StatusBadRequest {
			t.Errorf("%s: %d", name, code)
		}
	}
	desyncBinary = func() string { return "/nonexistent/awgm-box" }
	if code, _ := scanCall(t, h, http.MethodPost, scanBody("base")); code != http.StatusInternalServerError {
		t.Errorf("no binary: %d", code)
	}
}

func TestDesyncScanPublishes(t *testing.T) {
	h, _ := newScan(t, func(context.Context, string, int) (bool, error) { return false, nil })
	bus := events.NewBus()
	h.SetEventBus(bus)
	_, ch, unsubscribe := bus.Subscribe()
	defer unsubscribe()
	scanCall(t, h, http.MethodPost, scanBody("base"))
	waitScan(t, h)
	got := 0
	for deadline := time.After(time.Second); got < 9; { // старт, 7 строк, исход
		select {
		case e := <-ch:
			if ev, ok := e.Data.(events.ResourceInvalidatedEvent); ok && ev.Resource == events.ResourceSingboxDesyncScan {
				got++
			}
		case <-deadline:
			t.Fatalf("published %d times", got)
		}
	}
}

// Два процесса awgm-box разом роутеру не по памяти: запуски идут по одному.
func TestDesyncSingleProcessSlot(t *testing.T) {
	fakeDesyncBinary(t, `echo '{"success":true,"protocol":"tls"}'`)
	release, err := acquireDesyncSlot(context.Background())
	if err != nil {
		t.Fatal(err)
	}
	defer release()
	o := router.Outbound{Type: "desync", Tag: "t"}
	for name, call := range map[string]func(ctx context.Context) error{
		"probe": func(ctx context.Context) error {
			_, err := runDesyncProbe(ctx, o, "a:443", "tls", time.Second)
			return err
		},
		"check": func(ctx context.Context) error { return checkDesyncOutbound(ctx, o, nil) },
	} {
		ctx, cancel := context.WithTimeout(context.Background(), 100*time.Millisecond)
		if err := call(ctx); !errors.Is(err, context.DeadlineExceeded) {
			t.Errorf("%s ran beside another process: %v", name, err)
		}
		cancel()
	}
}

// Не разрешилась цель — перебирать нечего: все кандидаты упрутся в тот же DNS.
func TestDesyncScanStopsOnDNSFailure(t *testing.T) {
	h, _ := newScan(t, nil)
	calls := 0
	h.scan.probe = func(context.Context, router.Outbound, string, string, time.Duration) (SingboxRouterDesyncProbeResult, error) {
		calls++
		return SingboxRouterDesyncProbeResult{Protocol: "tls", Stage: "dns", Error: "lookup a: timeout"}, nil
	}
	scanCall(t, h, http.MethodPost, scanBody("golden"))
	s := waitScan(t, h)
	if s.Outcome != "error" || s.Error != "lookup a: timeout" || calls != 1 {
		t.Fatalf("calls %d, %+v", calls, s)
	}
}
