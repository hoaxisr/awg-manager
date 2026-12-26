package api

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"io"
	"net"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/fircmigrate"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
)

// pkgDaemon — поддельный демон пакета firc.
type pkgDaemon struct {
	mu            sync.Mutex
	running       bool
	autostart     bool
	starts        int
	stops         int
	startDeadline time.Duration // сколько оставалось до срока ctx при Start
}

// Start, как настоящий демон, ждёт сокета под ctx: отменённый ctx — сбой.
func (d *pkgDaemon) Start(ctx context.Context) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	d.mu.Lock()
	defer d.mu.Unlock()
	if dl, ok := ctx.Deadline(); ok {
		d.startDeadline = time.Until(dl)
	}
	d.starts++
	d.running, d.autostart = true, true
	return nil
}

func (d *pkgDaemon) Stop(context.Context) error {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.stops++
	d.running = false
	return nil
}

func (d *pkgDaemon) Running(context.Context) bool {
	d.mu.Lock()
	defer d.mu.Unlock()
	return d.running
}

func (d *pkgDaemon) SetAutostart(on bool) error {
	d.mu.Lock()
	defer d.mu.Unlock()
	d.autostart = on
	return nil
}

func (d *pkgDaemon) Autostart() bool {
	d.mu.Lock()
	defer d.mu.Unlock()
	return d.autostart
}

// pkgOpkg — opkg, которого тесты обработчика не должны касаться.
type pkgOpkg struct{ calls atomic.Int32 }

func (o *pkgOpkg) Update(context.Context) error { o.calls.Add(1); return errors.New("opkg touched") }
func (o *pkgOpkg) Install(context.Context, string) error {
	o.calls.Add(1)
	return errors.New("opkg touched")
}
func (o *pkgOpkg) Remove(context.Context, string) error {
	o.calls.Add(1)
	return errors.New("opkg touched")
}
func (o *pkgOpkg) Available(context.Context, string) (string, error) {
	o.calls.Add(1)
	return "", errors.New("opkg touched")
}
func (o *pkgOpkg) Download(context.Context, string, string) (string, string, error) {
	o.calls.Add(1)
	return "", "", errors.New("opkg touched")
}

type pkgFixture struct {
	t        *testing.T
	root     string
	conf     string
	daemon   *pkgDaemon
	opkg     *pkgOpkg
	engine   *fircpkg.Engine
	h        *FircPkgHandler
	bus      *events.Bus
	ch       <-chan events.Event
	webUIOff []bool

	mu          sync.Mutex
	routing     string
	singboxBusy bool
	stopped     []string
}

func newPkgFixture(t *testing.T, state fircpkg.State, socket string) *pkgFixture {
	t.Helper()
	f := &pkgFixture{t: t, root: t.TempDir(), daemon: &pkgDaemon{}, opkg: &pkgOpkg{}, routing: "sing-box"}
	f.conf = filepath.Join(f.root, "opt/etc/firc/firc.conf")
	f.setState(state)
	det := fircpkg.NewDetector(f.root)
	f.engine = fircpkg.NewEngine(det, f.daemon, fircpkg.Hooks{
		GetCurrentEngine: func(context.Context) (string, error) {
			f.mu.Lock()
			defer f.mu.Unlock()
			return f.routing, nil
		},
		CommitSettings: func(_ context.Context, e string) error {
			f.mu.Lock()
			defer f.mu.Unlock()
			f.routing = e
			return nil
		},
		StopEngine: func(_ context.Context, e string) error {
			f.mu.Lock()
			defer f.mu.Unlock()
			f.stopped = append(f.stopped, e)
			f.singboxBusy = false
			return nil
		},
		SingboxBusy: func(context.Context) bool {
			f.mu.Lock()
			defer f.mu.Unlock()
			return f.singboxBusy
		},
		ReleaseSingbox: func(context.Context) error { return nil },
		ParkForStartup: func(context.Context) error { return nil },
	})
	mgr := fircpkg.NewManager(f.engine, det, f.daemon, f.opkg, f.conf, func(on bool) error {
		f.webUIOff = append(f.webUIOff, on)
		return nil
	}, nil, func(context.Context) (string, error) {
		f.opkg.calls.Add(1) // загрузка пакета — тоже работа с пакетом
		return "", errors.New("opkg touched")
	})
	f.h = NewFircPkgHandler(det, f.engine, mgr, f.daemon, f.conf, socket)
	f.bus = events.NewBus()
	f.h.SetEventBus(f.bus)
	_, ch, unsub := f.bus.Subscribe()
	t.Cleanup(unsub)
	f.ch = ch
	return f
}

func (f *pkgFixture) write(rel, body string) {
	f.t.Helper()
	p := filepath.Join(f.root, rel)
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		f.t.Fatal(err)
	}
	if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
		f.t.Fatal(err)
	}
}

func (f *pkgFixture) setState(s fircpkg.State) {
	switch s {
	case fircpkg.StateAbsent:
	case fircpkg.StateLegacy:
		f.write("opt/lib/opkg/info/awgm-route.list", "/opt/sbin/fircd\n")
	case fircpkg.StateReady:
		f.write("opt/lib/opkg/info/firc.control", "Package: firc\nVersion: 1.2.3\n")
	case fircpkg.StateUnsupported:
		f.write("opt/sbin/fircd", "")
	default:
		f.t.Fatalf("state %q", s)
	}
}

func (f *pkgFixture) set(routing string, singboxBusy, running bool) {
	f.mu.Lock()
	f.routing, f.singboxBusy = routing, singboxBusy
	f.mu.Unlock()
	f.daemon.mu.Lock()
	f.daemon.running = running
	f.daemon.mu.Unlock()
}

func (f *pkgFixture) serve(method, target, body string) *httptest.ResponseRecorder {
	f.t.Helper()
	mux := http.NewServeMux()
	f.h.RegisterRoutes(mux, func(h http.HandlerFunc) http.HandlerFunc { return h })
	var rd io.Reader
	if body != "" {
		rd = strings.NewReader(body)
	}
	rec := httptest.NewRecorder()
	mux.ServeHTTP(rec, httptest.NewRequest(method, target, rd))
	return rec
}

func (f *pkgFixture) drain() []events.ResourceInvalidatedEvent {
	var out []events.ResourceInvalidatedEvent
	for {
		select {
		case ev := <-f.ch:
			if d, ok := ev.Data.(events.ResourceInvalidatedEvent); ok {
				out = append(out, d)
			}
		case <-time.After(100 * time.Millisecond):
			return out
		}
	}
}

func hasInvalidation(evs []events.ResourceInvalidatedEvent, res events.Resource, reason string) bool {
	for _, e := range evs {
		if e.Resource == res && e.Reason == reason {
			return true
		}
	}
	return false
}

func expectRefusal(t *testing.T, rec *httptest.ResponseRecorder, code, message string) {
	t.Helper()
	if rec.Code != http.StatusConflict {
		t.Fatalf("status %d, want 409: %s", rec.Code, rec.Body.String())
	}
	var body struct {
		Message string `json:"message"`
		Code    string `json:"code"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &body); err != nil {
		t.Fatal(err)
	}
	if body.Code != code {
		t.Fatalf("code %q, want %q", body.Code, code)
	}
	if message != "" && body.Message != message {
		t.Fatalf("message %q, want %q", body.Message, message)
	}
}

func decodePkgStatus(t *testing.T, rec *httptest.ResponseRecorder) (FircStatus, map[string]any) {
	t.Helper()
	if rec.Code != http.StatusOK {
		t.Fatalf("status %d: %s", rec.Code, rec.Body.String())
	}
	var env struct {
		Data json.RawMessage `json:"data"`
	}
	if err := json.Unmarshal(rec.Body.Bytes(), &env); err != nil {
		t.Fatal(err)
	}
	var st FircStatus
	if err := json.Unmarshal(env.Data, &st); err != nil {
		t.Fatal(err)
	}
	var raw map[string]any
	if err := json.Unmarshal(env.Data, &raw); err != nil {
		t.Fatal(err)
	}
	return st, raw
}

const singboxActiveText = "Работает sing-box. Остановите его, чтобы запустить AWGM Route, или оставайтесь на sing-box."

func TestStatus_ShapePerState(t *testing.T) {
	cases := []struct {
		name    string
		state   fircpkg.State
		version string
		reason  bool
		running bool
		webUI   bool
		oldPkg  bool // пакет firc ниже MinVersion
	}{
		{"absent", fircpkg.StateAbsent, "", false, false, false, false},
		{"legacy", fircpkg.StateLegacy, "", false, true, false, false},
		{"ready", fircpkg.StateReady, "1.2.3", false, true, true, false},
		{"unsupported fircd without package", fircpkg.StateUnsupported, "", true, true, false, false},
		{"unsupported package older than MinVersion", fircpkg.StateUnsupported, "1.2.3", true, true, false, true},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			var f *pkgFixture
			if tc.oldPkg {
				prev := fircpkg.MinVersion
				fircpkg.MinVersion = "2.0"
				t.Cleanup(func() { fircpkg.MinVersion = prev })
				f = newPkgFixture(t, fircpkg.StateReady, "")
			} else {
				f = newPkgFixture(t, tc.state, "")
			}
			f.write("opt/etc/firc/firc.conf", "app:\n  httpWeb:\n    enabled: true\n    host:\n      port: 667\n")
			f.set("firc", false, tc.running)

			st, raw := decodePkgStatus(t, f.serve(http.MethodGet, "/api/firc/status", ""))
			if st.State != string(tc.state) || st.Version != tc.version || st.MinVersion != fircpkg.MinVersion {
				t.Fatalf("status %+v", st)
			}
			if (st.Reason != "") != tc.reason {
				t.Fatalf("reason %q", st.Reason)
			}
			if !st.Selected || st.Running != tc.running || st.Conflict {
				t.Fatalf("status %+v", st)
			}
			if st.WebUI.Enabled != tc.webUI || (tc.webUI && st.WebUI.Port != 667) {
				t.Fatalf("webUi %+v", st.WebUI)
			}
			for _, k := range []string{"state", "minVersion", "selected", "running", "webUi", "op"} {
				if _, ok := raw[k]; !ok {
					t.Fatalf("no %q in %v", k, raw)
				}
			}
			op, _ := raw["op"].(map[string]any)
			for _, k := range []string{"busy", "busyAction", "progress"} {
				if _, ok := op[k]; !ok {
					t.Fatalf("no op.%s in %v", k, op)
				}
			}
		})
	}
}

// R3-1/R3-2: legacy по файлам — статус несёт noRuntime, «Запустить» отказывает
// понятным текстом, sing-box не тронут.
func TestControl_NoLegacyRuntime(t *testing.T) {
	f := newPkgFixture(t, fircpkg.StateAbsent, "")
	ext := filepath.Join(f.root, "opt/etc/firc/awgm-ext.json")
	if err := os.MkdirAll(filepath.Dir(ext), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(ext, []byte("{}"), 0o644); err != nil {
		t.Fatal(err)
	}
	f.write("opt/etc/firc/groups.yaml", "configVersion: 0.7.0\ngroups: []\n")
	st, raw := decodePkgStatus(t, f.serve(http.MethodGet, "/api/firc/status", ""))
	if st.State != "legacy" || raw["noRuntime"] != true {
		t.Fatalf("status %v", raw)
	}
	expectRefusal(t, f.serve(http.MethodPost, "/api/firc/control", `{"action":"start"}`), "FIRC_NO_RUNTIME", fircpkg.ErrNoLegacyRuntime.Error())
	if len(f.stopped) != 0 {
		t.Errorf("sing-box тронут: %v", f.stopped)
	}
}

func TestControl_StartRefusedWhileSingboxBusy(t *testing.T) {
	f := newPkgFixture(t, fircpkg.StateReady, "")
	f.set("sing-box", true, false)

	expectRefusal(t, f.serve(http.MethodPost, "/api/firc/control", `{"action":"start"}`), "SINGBOX_ACTIVE", singboxActiveText)
	if f.daemon.starts != 0 || f.routing != "sing-box" {
		t.Fatalf("starts=%d routing=%s", f.daemon.starts, f.routing)
	}
}

// В legacy «Запустить» поднимает прежний демон (обратен «Стопу»).
func TestControl_StartInLegacy(t *testing.T) {
	f := newPkgFixture(t, fircpkg.StateLegacy, "")
	f.set("sing-box", false, false)
	if rec := f.serve(http.MethodPost, "/api/firc/control", `{"action":"start"}`); rec.Code != http.StatusOK {
		t.Fatalf("status %d: %s", rec.Code, rec.Body.String())
	}
	if f.daemon.starts != 1 || f.routing != "firc" {
		t.Fatalf("starts=%d routing=%s", f.daemon.starts, f.routing)
	}
}

func TestControl_NotReady(t *testing.T) {
	for _, s := range []fircpkg.State{fircpkg.StateAbsent, fircpkg.StateUnsupported} {
		t.Run(string(s), func(t *testing.T) {
			f := newPkgFixture(t, s, "")
			rec := f.serve(http.MethodPost, "/api/firc/control", `{"action":"start"}`)
			expectRefusal(t, rec, "FIRC_NOT_READY", "")
			if !strings.Contains(rec.Body.String(), string(s)) {
				t.Fatalf("message does not name the state: %s", rec.Body.String())
			}
			if f.daemon.starts != 0 {
				t.Fatal("daemon started")
			}
		})
	}
}

func TestControl_StopAndRestartAllowedInLegacy(t *testing.T) {
	f := newPkgFixture(t, fircpkg.StateLegacy, "")
	f.set("firc", false, true)

	rec := f.serve(http.MethodPost, "/api/firc/control", `{"action":"restart"}`)
	if rec.Code != http.StatusOK {
		t.Fatalf("restart: %d %s", rec.Code, rec.Body.String())
	}
	if f.daemon.stops != 1 || f.daemon.starts != 1 {
		t.Fatalf("restart: stops=%d starts=%d", f.daemon.stops, f.daemon.starts)
	}

	rec = f.serve(http.MethodPost, "/api/firc/control", `{"action":"stop"}`)
	st, _ := decodePkgStatus(t, rec)
	if f.daemon.Running(context.Background()) || f.daemon.Autostart() || f.routing != "sing-box" {
		t.Fatalf("stop: running=%v autostart=%v routing=%s", f.daemon.running, f.daemon.autostart, f.routing)
	}
	if st.Selected || st.State != "legacy" {
		t.Fatalf("stop: status %+v", st)
	}
}

// conflictFixture — работающий firc рядом с занятым sing-box на старте (п. 6.5).
func conflictFixture(t *testing.T) *pkgFixture {
	t.Helper()
	f := newPkgFixture(t, fircpkg.StateReady, "")
	f.set("sing-box", true, true)
	if err := f.engine.Startup(context.Background()); err != nil {
		t.Fatal(err)
	}
	st, _ := decodePkgStatus(t, f.serve(http.MethodGet, "/api/firc/status", ""))
	if !st.Conflict {
		t.Fatal("no conflict after startup")
	}
	f.drain()
	return f
}

func TestControl_KeepFircAndKeepSingbox(t *testing.T) {
	t.Run("keep-firc", func(t *testing.T) {
		f := conflictFixture(t)
		st, _ := decodePkgStatus(t, f.serve(http.MethodPost, "/api/firc/control", `{"action":"keep-firc"}`))
		if f.routing != "firc" || len(f.stopped) != 1 || f.stopped[0] != "sing-box" || !f.daemon.Running(context.Background()) {
			t.Fatalf("routing=%s stopped=%v", f.routing, f.stopped)
		}
		if st.Conflict || !st.Selected {
			t.Fatalf("status %+v", st)
		}
	})
	t.Run("keep-singbox", func(t *testing.T) {
		f := conflictFixture(t)
		st, _ := decodePkgStatus(t, f.serve(http.MethodPost, "/api/firc/control", `{"action":"keep-singbox"}`))
		if f.routing != "sing-box" || len(f.stopped) != 0 || f.daemon.Running(context.Background()) || f.daemon.Autostart() {
			t.Fatalf("routing=%s stopped=%v running=%v", f.routing, f.stopped, f.daemon.running)
		}
		if st.Conflict || st.Selected {
			t.Fatalf("status %+v", st)
		}
	})
	t.Run("no conflict", func(t *testing.T) {
		f := newPkgFixture(t, fircpkg.StateReady, "")
		f.set("sing-box", false, true)
		expectRefusal(t, f.serve(http.MethodPost, "/api/firc/control", `{"action":"keep-firc"}`), "FIRC_NO_CONFLICT", "")
		if f.routing != "sing-box" || f.daemon.stops != 0 {
			t.Fatal("state changed without a conflict")
		}
	})
}

// Браузер ушёл посреди запуска: запуск доводится до конца, а не откатывается.
func TestControl_StartSurvivesDroppedRequest(t *testing.T) {
	f := newPkgFixture(t, fircpkg.StateReady, "")
	mux := http.NewServeMux()
	f.h.RegisterRoutes(mux, func(h http.HandlerFunc) http.HandlerFunc { return h })
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	req := httptest.NewRequest(http.MethodPost, "/api/firc/control", strings.NewReader(`{"action":"start"}`)).WithContext(ctx)
	rec := httptest.NewRecorder()
	mux.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("start with dropped request: %d %s", rec.Code, rec.Body.String())
	}
	f.mu.Lock()
	routing := f.routing
	f.mu.Unlock()
	if routing != "firc" || !f.daemon.Running(context.Background()) {
		t.Fatalf("Enable откатился: routing=%q running=%v", routing, f.daemon.Running(context.Background()))
	}
	if d := f.daemon.startDeadline; d <= fircpkg.ControlTimeout-5*time.Second || d > fircpkg.ControlTimeout {
		t.Fatalf("срок запуска %s, want ~%s", d, fircpkg.ControlTimeout)
	}
}

func TestControl_PublishesInvalidation(t *testing.T) {
	f := newPkgFixture(t, fircpkg.StateReady, "")
	f.set("sing-box", true, false)
	f.serve(http.MethodPost, "/api/firc/control", `{"action":"start"}`)
	if evs := f.drain(); len(evs) != 0 {
		t.Fatalf("refusal published %v", evs)
	}

	f.set("sing-box", false, false)
	if rec := f.serve(http.MethodPost, "/api/firc/control", `{"action":"start"}`); rec.Code != http.StatusOK {
		t.Fatalf("start: %d %s", rec.Code, rec.Body.String())
	}
	evs := f.drain()
	if !hasInvalidation(evs, events.ResourceFirc, "control-start") || !hasInvalidation(evs, events.ResourceSingboxStatus, "control-start") {
		t.Fatalf("start events %v", evs)
	}

	if rec := f.serve(http.MethodPost, "/api/firc/control", `{"action":"restart"}`); rec.Code != http.StatusOK {
		t.Fatalf("restart: %d %s", rec.Code, rec.Body.String())
	}
	if evs := f.drain(); len(evs) != 1 || !hasInvalidation(evs, events.ResourceFirc, "control-restart") {
		t.Fatalf("restart events %v", evs)
	}

	if rec := f.serve(http.MethodPost, "/api/firc/control", `{"action":"bogus"}`); rec.Code != http.StatusBadRequest {
		t.Fatalf("bogus: %d", rec.Code)
	}
	if evs := f.drain(); len(evs) != 0 {
		t.Fatalf("bad request published %v", evs)
	}
}

func TestPackageOps_UninstallRefusedWhileSelected(t *testing.T) {
	f := newPkgFixture(t, fircpkg.StateReady, "")
	f.set("firc", false, true)
	expectRefusal(t, f.serve(http.MethodPost, "/api/firc/uninstall", ""), "FIRC_ACTIVE", "Сначала остановите AWGM Route.")
	expectRefusal(t, f.serve(http.MethodPost, "/api/firc/install", ""), "FIRC_NOT_READY", "")
	if f.opkg.calls.Load() != 0 {
		t.Fatal("opkg touched")
	}
	if evs := f.drain(); len(evs) != 0 {
		t.Fatalf("refusal published %v", evs)
	}
}

// fakeFircd — поддельный демон на unix-сокете.
type fakeFircd struct {
	sock string
	hits atomic.Int32
}

func startFakeFircd(t *testing.T, h http.HandlerFunc) *fakeFircd {
	t.Helper()
	dir, err := os.MkdirTemp("", "fp")
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = os.RemoveAll(dir) })
	d := &fakeFircd{sock: filepath.Join(dir, "s")}
	ln, err := net.Listen("unix", d.sock)
	if err != nil {
		t.Fatal(err)
	}
	srv := &http.Server{Handler: http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		d.hits.Add(1)
		h(w, r)
	})}
	go func() { _ = srv.Serve(ln) }()
	t.Cleanup(func() { _ = srv.Close() })
	return d
}

func TestV1Proxy_ClosedUnlessReady(t *testing.T) {
	d := startFakeFircd(t, func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusOK) })
	for _, s := range []fircpkg.State{fircpkg.StateAbsent, fircpkg.StateLegacy, fircpkg.StateUnsupported} {
		t.Run(string(s), func(t *testing.T) {
			f := newPkgFixture(t, s, d.sock)
			for _, m := range []string{http.MethodGet, http.MethodPut} {
				expectRefusal(t, f.serve(m, "/api/firc/v1/groups", "{}"), "FIRC_NOT_READY", "")
			}
		})
	}
	if n := d.hits.Load(); n != 0 {
		t.Fatalf("daemon got %d requests", n)
	}
}

// M-8: на verify пакет уже ready, но переезд сверяет число групп и туннелей —
// мутация из другой вкладки дала бы ложный сбой. Прокси закрыт до конца переезда.
func TestV1Proxy_ClosedWhileMigrationUnfinished(t *testing.T) {
	var hits atomic.Int32
	d := startFakeFircd(t, func(w http.ResponseWriter, _ *http.Request) { hits.Add(1) })
	f := newPkgFixture(t, fircpkg.StateReady, d.sock)
	f.withMigration(&fircmigrate.Journal{Phase: fircmigrate.PhaseVerify, Stamp: "20261202T200000Z"})
	for _, method := range []string{http.MethodGet, http.MethodPost} {
		expectRefusal(t, f.serve(method, "/api/firc/v1/groups", ""), "FIRC_BUSY", "")
	}
	if hits.Load() != 0 {
		t.Fatalf("daemon reached %d times", hits.Load())
	}
}

func TestV1Proxy_PassesBodyAndStatusUntouched(t *testing.T) {
	var got struct {
		method, path, query, body, header string
	}
	d := startFakeFircd(t, func(w http.ResponseWriter, r *http.Request) {
		b, _ := io.ReadAll(r.Body)
		got.method, got.path, got.query, got.body, got.header = r.Method, r.URL.Path, r.URL.RawQuery, string(b), r.Header.Get("X-Test")
		w.Header().Set("X-Daemon", "yes")
		w.Header().Set("Content-Type", "text/plain")
		w.WriteHeader(http.StatusTeapot)
		_, _ = w.Write([]byte("daemon says no"))
	})
	f := newPkgFixture(t, fircpkg.StateReady, d.sock)
	mux := http.NewServeMux()
	f.h.RegisterRoutes(mux, func(h http.HandlerFunc) http.HandlerFunc { return h })
	req := httptest.NewRequest(http.MethodPatch, "/api/firc/v1/groups/g1/list/rules?x=1", strings.NewReader(`{"a":1}`))
	req.Header.Set("X-Test", "abc")
	rec := httptest.NewRecorder()
	mux.ServeHTTP(rec, req)

	if got.method != http.MethodPatch || got.path != "/api/v1/groups/g1/list/rules" || got.query != "x=1" || got.body != `{"a":1}` || got.header != "abc" {
		t.Fatalf("daemon got %+v", got)
	}
	if rec.Code != http.StatusTeapot || rec.Body.String() != "daemon says no" || rec.Header().Get("X-Daemon") != "yes" || rec.Header().Get("Content-Type") != "text/plain" {
		t.Fatalf("panel answered %d %q %v", rec.Code, rec.Body.String(), rec.Header())
	}
}

// Ручки стратегий desync firc 0.10.0: метод, путь, запрос, тело и ответ без
// тела доходят как есть; файл стратегии едет в JSON (base64) одним запросом.
func TestV1Proxy_StrategyEndpoints(t *testing.T) {
	var got string
	var size int
	d := startFakeFircd(t, func(w http.ResponseWriter, r *http.Request) {
		body, _ := io.ReadAll(r.Body)
		got, size = r.Method+" "+r.URL.RequestURI(), len(body)
		w.WriteHeader(http.StatusNoContent)
	})
	f := newPkgFixture(t, fircpkg.StateReady, d.sock)
	file := `{"data":"` + strings.Repeat("A", 900<<10) + `"}`
	for _, tc := range []struct{ method, path, body string }{
		{http.MethodGet, "/strategies", ""},
		{http.MethodPost, "/strategies", "{}"},
		{http.MethodPost, "/strategies/parse", "{}"},
		{http.MethodDelete, "/strategies/my-one_2", ""},
		{http.MethodGet, "/strategy-files", ""},
		{http.MethodPut, "/strategy-files/tls_clienthello.v2.bin", file},
		{http.MethodDelete, "/strategy-files/tls_clienthello.v2.bin", ""},
		{http.MethodPost, "/strategy-check", "{}"},
		{http.MethodGet, "/strategy-check", ""},
		{http.MethodDelete, "/strategy-check?id=7", ""},
		{http.MethodGet, "/strategy-finds", ""},
		{http.MethodGet, "/groups/list/preview?url=https%3A%2F%2Fexample.com%2Fl.txt&via=iface%3Anwg0", ""},
	} {
		rec := f.serve(tc.method, "/api/firc/v1"+tc.path, tc.body)
		if want := tc.method + " /api/v1" + tc.path; rec.Code != http.StatusNoContent || got != want || size != len(tc.body) {
			t.Errorf("%s %s: код %d, демон получил %q (%d байт)", tc.method, tc.path, rec.Code, got, size)
		}
	}
}

func TestV1Proxy_StripsPanelCookie(t *testing.T) {
	var cookie, authz, other string
	d := startFakeFircd(t, func(w http.ResponseWriter, r *http.Request) {
		cookie, authz, other = r.Header.Get("Cookie"), r.Header.Get("Authorization"), r.Header.Get("X-Test")
		w.Header().Set("Set-Cookie", "fircsid=1; Path=/")
		w.Header().Set("X-Daemon", "yes")
		w.WriteHeader(http.StatusOK)
	})
	f := newPkgFixture(t, fircpkg.StateReady, d.sock)
	req := httptest.NewRequest(http.MethodGet, "/api/firc/v1/groups", nil)
	req.Header.Set("Cookie", "session=panel-secret")
	req.Header.Set("Authorization", "Bearer panel-api-key")
	req.Header.Set("X-Test", "abc")
	rec := httptest.NewRecorder()
	f.h.handleV1Proxy(rec, req)

	if cookie != "" || authz != "" || other != "abc" {
		t.Fatalf("daemon got Cookie=%q Authorization=%q X-Test=%q", cookie, authz, other)
	}
	if rec.Header().Get("Set-Cookie") != "" || rec.Header().Get("X-Daemon") != "yes" {
		t.Fatalf("panel answered headers %v", rec.Header())
	}
}

func TestV1Proxy_StreamsChunks(t *testing.T) {
	release := make(chan struct{})
	d := startFakeFircd(t, func(w http.ResponseWriter, _ *http.Request) {
		w.Header().Set("Content-Type", "application/x-ndjson") // не event-stream: тот ReverseProxy сбрасывает и без FlushInterval
		_, _ = w.Write([]byte("data: one\n\n"))
		w.(http.Flusher).Flush()
		<-release
		_, _ = w.Write([]byte("data: two\n\n"))
	})
	f := newPkgFixture(t, fircpkg.StateReady, d.sock)
	srv := httptest.NewServer(http.HandlerFunc(f.h.handleV1Proxy))
	defer srv.Close()
	defer close(release)

	resp, err := http.Get(srv.URL + "/api/firc/v1/system/events")
	if err != nil {
		t.Fatal(err)
	}
	defer resp.Body.Close()
	line := make(chan string, 1)
	go func() {
		l, _ := bufio.NewReader(resp.Body).ReadString('\n')
		line <- l
	}()
	select {
	case l := <-line:
		if l != "data: one\n" {
			t.Fatalf("first line %q", l)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("first chunk held back until the daemon finished")
	}
}

func TestV1Proxy_MutationPublishesInvalidation(t *testing.T) {
	status := http.StatusOK
	d := startFakeFircd(t, func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(status) })
	f := newPkgFixture(t, fircpkg.StateReady, d.sock)

	f.serve(http.MethodGet, "/api/firc/v1/groups", "")
	f.serve(http.MethodPost, "/api/firc/v1/tunnels/preview", "{}")
	f.serve(http.MethodPost, "/api/firc/v1/strategies/parse", "{}")
	f.serve(http.MethodPost, "/api/firc/v1/strategy-check", "{}")
	f.serve(http.MethodDelete, "/api/firc/v1/strategy-check?id=1", "")
	if evs := f.drain(); len(evs) != 0 {
		t.Fatalf("reads published %v", evs)
	}

	f.serve(http.MethodPut, "/api/firc/v1/groups", "{}")
	if evs := f.drain(); len(evs) != 1 || !hasInvalidation(evs, events.ResourceFirc, "v1-groups") {
		t.Fatalf("mutation events %v", evs)
	}

	status = http.StatusBadRequest
	f.serve(http.MethodPut, "/api/firc/v1/groups", "{}")
	if evs := f.drain(); len(evs) != 0 {
		t.Fatalf("failed mutation published %v", evs)
	}
}

func TestV1Proxy_RejectsPathTraversal(t *testing.T) {
	d := startFakeFircd(t, func(w http.ResponseWriter, _ *http.Request) { w.WriteHeader(http.StatusOK) })
	f := newPkgFixture(t, fircpkg.StateReady, d.sock)
	for _, p := range []string{
		"/api/firc/v1/../status",
		"/api/firc/v1/groups/%2e%2e/x",
		"/api/firc/v1/groups%2f..%2fx",
		"/api/firc/v1/a%5cb",
		"/api/firc/v1/a%00b",
		"/api/firc/v1x",
	} {
		rec := httptest.NewRecorder()
		f.h.handleV1Proxy(rec, httptest.NewRequest(http.MethodGet, p, nil))
		if rec.Code != http.StatusBadRequest {
			t.Fatalf("%s: %d", p, rec.Code)
		}
	}
	if n := d.hits.Load(); n != 0 {
		t.Fatalf("daemon got %d requests", n)
	}
}

func TestWebUI_Put(t *testing.T) {
	f := newPkgFixture(t, fircpkg.StateReady, "")
	f.write("opt/etc/firc/firc.conf", "app:\n  httpWeb:\n    enabled: true # keep\n")
	f.set("firc", false, true)

	if rec := f.serve(http.MethodPut, "/api/firc/webui", `{}`); rec.Code != http.StatusBadRequest {
		t.Fatalf("missing enabled: %d", rec.Code)
	}
	if evs := f.drain(); len(evs) != 0 {
		t.Fatalf("bad request published %v", evs)
	}

	st, _ := decodePkgStatus(t, f.serve(http.MethodPut, "/api/firc/webui", `{"enabled":false}`))
	raw, _ := os.ReadFile(f.conf)
	if string(raw) != "app:\n  httpWeb:\n    enabled: false # keep\n" {
		t.Fatalf("conf %q", raw)
	}
	if st.WebUI.Enabled || f.daemon.stops != 1 || f.daemon.starts != 1 || len(f.webUIOff) != 1 || !f.webUIOff[0] {
		t.Fatalf("webUi=%+v stops=%d starts=%d mark=%v", st.WebUI, f.daemon.stops, f.daemon.starts, f.webUIOff)
	}
	if evs := f.drain(); !hasInvalidation(evs, events.ResourceFirc, "webui") {
		t.Fatalf("events %v", evs)
	}

	g := newPkgFixture(t, fircpkg.StateLegacy, "")
	expectRefusal(t, g.serve(http.MethodPut, "/api/firc/webui", `{"enabled":true}`), "FIRC_NOT_READY", "")
}

// Браузер ушёл посреди переключения веб-интерфейса: демон, остановленный ради
// правки, запускается снова, а не остаётся лежать.
func TestWebUI_PutSurvivesDroppedRequest(t *testing.T) {
	f := newPkgFixture(t, fircpkg.StateReady, "")
	f.write("opt/etc/firc/firc.conf", "app:\n  httpWeb:\n    enabled: true\n")
	f.set("firc", false, true)
	mux := http.NewServeMux()
	f.h.RegisterRoutes(mux, func(h http.HandlerFunc) http.HandlerFunc { return h })
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	req := httptest.NewRequest(http.MethodPut, "/api/firc/webui", strings.NewReader(`{"enabled":false}`)).WithContext(ctx)
	rec := httptest.NewRecorder()
	mux.ServeHTTP(rec, req)
	if rec.Code != http.StatusOK {
		t.Fatalf("webui with dropped request: %d %s", rec.Code, rec.Body.String())
	}
	if !f.daemon.Running(context.Background()) || f.daemon.starts != 1 {
		t.Fatalf("демон не поднят после правки: running=%v starts=%d", f.daemon.Running(context.Background()), f.daemon.starts)
	}
	if d := f.daemon.startDeadline; d <= fircpkg.ControlTimeout-5*time.Second || d > fircpkg.ControlTimeout {
		t.Fatalf("срок запуска %s, want ~%s", d, fircpkg.ControlTimeout)
	}
}

// migSteps — шаги переезда: обработчику нужны только DropCopy и Copies.
type migSteps struct {
	fircmigrate.Steps
	dropped []string
	copies  []string
}

func (s *migSteps) Copies() ([]string, error) { return s.copies, nil }

func (s *migSteps) DropCopy(stamp string) error {
	s.dropped = append(s.dropped, stamp)
	return nil
}

// migFake — настоящий Runner на журнале во временном каталоге; план, Kick и
// «идёт шаг» подделаны.
type migFake struct {
	*fircmigrate.Runner
	steps     *migSteps
	plan      fircmigrate.Report
	planCalls atomic.Int32
	kicks     atomic.Int32
	running   atomic.Bool
	started   atomic.Bool
}

func (m *migFake) PlanCached() (fircmigrate.Report, error) {
	m.planCalls.Add(1)
	return m.plan, nil
}
func (m *migFake) Kick()  { m.kicks.Add(1) }
func (m *migFake) Start() { m.started.Store(true); m.kicks.Add(1) }
func (m *migFake) AwaitsUser(noRuntime bool) bool {
	return noRuntime && !m.started.Load() && m.Journal().Phase == ""
}
func (m *migFake) Running() bool { return m.running.Load() }

// withMigration подключает переезд с журналом j (nil — журнала нет); Runner
// читает его с диска, как после перезапуска панели.
func (f *pkgFixture) withMigration(j *fircmigrate.Journal) *migFake {
	f.t.Helper()
	path := filepath.Join(f.root, "firc-migration.json")
	if j != nil {
		b, err := json.Marshal(j)
		if err != nil {
			f.t.Fatal(err)
		}
		f.write("firc-migration.json", string(b))
	}
	m := &migFake{steps: &migSteps{}, plan: fircmigrate.Report{LostGlobal: true, LostGroupChecks: []string{"plan"}}}
	m.Runner = fircmigrate.NewRunner(fircmigrate.Deps{JournalPath: path, Steps: m.steps})
	f.h.SetMigration(m)
	return m
}

func decodeMigration(t *testing.T, rec *httptest.ResponseRecorder) *FircMigrationStatus {
	t.Helper()
	st, _ := decodePkgStatus(t, rec)
	return st.Migration
}

func TestStatus_MigrationWaitingShowsReasonAndNextAttempt(t *testing.T) {
	f := newPkgFixture(t, fircpkg.StateLegacy, "")
	next := time.Date(2026, 12, 2, 20, 15, 0, 0, time.UTC)
	m := f.withMigration(&fircmigrate.Journal{Phase: fircmigrate.PhaseFetch, Error: "нет сети", Attempts: 2, NextAttempt: next})
	m.running.Store(false)

	mig := decodeMigration(t, f.serve(http.MethodGet, "/api/firc/status", ""))
	if mig == nil {
		t.Fatal("no migration")
	}
	if mig.Phase != "fetch" || mig.Error != "нет сети" || mig.Attempts != 2 || mig.Running {
		t.Fatalf("migration %+v", mig)
	}
	if mig.NextAttempt == nil || !mig.NextAttempt.Equal(next) {
		t.Fatalf("nextAttempt %v, want %v", mig.NextAttempt, next)
	}
	if mig.Report == nil || !mig.Report.LostGlobal {
		t.Fatalf("plan not shown while waiting: %+v", mig.Report)
	}
}

func TestStatus_MigrationPlanShownBeforeCutover(t *testing.T) {
	t.Run("no journal yet", func(t *testing.T) {
		f := newPkgFixture(t, fircpkg.StateLegacy, "")
		m := f.withMigration(nil)
		m.running.Store(true)
		mig := decodeMigration(t, f.serve(http.MethodGet, "/api/firc/status", ""))
		if mig == nil || mig.Phase != "plan" || !mig.Running || mig.NextAttempt != nil {
			t.Fatalf("migration %+v", mig)
		}
		if mig.Report == nil || len(mig.Report.LostGroupChecks) != 1 || mig.Report.LostGroupChecks[0] != "plan" {
			t.Fatalf("report %+v", mig.Report)
		}
	})
	t.Run("from copy the journal report wins", func(t *testing.T) {
		f := newPkgFixture(t, fircpkg.StateLegacy, "")
		m := f.withMigration(&fircmigrate.Journal{Phase: fircmigrate.PhaseCopy, Stamp: "20261202T200000Z",
			Report: &fircmigrate.Report{LostGroupChecks: []string{"journal"}}})
		mig := decodeMigration(t, f.serve(http.MethodGet, "/api/firc/status", ""))
		if mig == nil || mig.Report == nil || mig.Report.LostGroupChecks[0] != "journal" {
			t.Fatalf("migration %+v", mig)
		}
		if m.planCalls.Load() != 0 {
			t.Fatalf("Plan read the live config after copy: %d", m.planCalls.Load())
		}
	})
	t.Run("no migration outside legacy without journal", func(t *testing.T) {
		f := newPkgFixture(t, fircpkg.StateReady, "")
		m := f.withMigration(nil)
		_, raw := decodePkgStatus(t, f.serve(http.MethodGet, "/api/firc/status", ""))
		if _, ok := raw["migration"]; ok {
			t.Fatalf("migration in %v", raw)
		}
		if m.planCalls.Load() != 0 {
			t.Fatal("Plan called outside legacy")
		}
	})
}

// I-2: переезд ждал репозитория, а firc поставили руками (или восстановили
// бэкап): фаза до cutover вне legacy — не переезд, вкладка не заперта.
func TestStatus_PreCutoverJournalOutsideLegacyHidden(t *testing.T) {
	for _, phase := range []fircmigrate.Phase{fircmigrate.PhasePlan, fircmigrate.PhaseFetch, fircmigrate.PhaseCopy} {
		for _, state := range []fircpkg.State{fircpkg.StateReady, fircpkg.StateAbsent, fircpkg.StateUnsupported} {
			t.Run(string(phase)+"/"+string(state), func(t *testing.T) {
				f := newPkgFixture(t, state, "")
				f.withMigration(&fircmigrate.Journal{Phase: phase, Error: "нет сети", Attempts: 3})
				_, raw := decodePkgStatus(t, f.serve(http.MethodGet, "/api/firc/status", ""))
				if _, ok := raw["migration"]; ok {
					t.Fatalf("migration in %v", raw)
				}
			})
		}
	}
}

func TestStatus_ShowsUnfinishedMigrationAfterRestart(t *testing.T) {
	// После cutover прежнего пакета нет, нового ещё нет: состояние absent.
	f := newPkgFixture(t, fircpkg.StateAbsent, "")
	m := f.withMigration(&fircmigrate.Journal{Phase: fircmigrate.PhaseInstall, Stamp: "20261202T200000Z",
		Error: "opkg install: сбой", Attempts: 1, Report: &fircmigrate.Report{VlessServerToDirect: true}})

	mig := decodeMigration(t, f.serve(http.MethodGet, "/api/firc/status", ""))
	if mig == nil || mig.Phase != "install" || mig.Error != "opkg install: сбой" || mig.Stamp != "20261202T200000Z" {
		t.Fatalf("migration %+v", mig)
	}
	if mig.CopyPath != fircmigrate.CopiesDir+"/20261202T200000Z" || mig.CopiesDir != fircmigrate.CopiesDir {
		t.Fatalf("copyPath %q", mig.CopyPath)
	}
	if mig.Report == nil || !mig.Report.VlessServerToDirect {
		t.Fatalf("report %+v", mig.Report)
	}
	if m.planCalls.Load() != 0 {
		t.Fatal("Plan called after cutover")
	}
}

func TestMigration_RetryKicks(t *testing.T) {
	for _, tc := range []struct {
		name  string
		state fircpkg.State
		j     *fircmigrate.Journal
	}{
		{"legacy without journal", fircpkg.StateLegacy, nil},
		{"legacy waiting for repository", fircpkg.StateLegacy, &fircmigrate.Journal{Phase: fircmigrate.PhaseFetch, Error: "нет сети"}},
		{"unfinished after cutover", fircpkg.StateAbsent, &fircmigrate.Journal{Phase: fircmigrate.PhaseVerify, Error: "verify"}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			f := newPkgFixture(t, tc.state, "")
			m := f.withMigration(tc.j)
			rec := f.serve(http.MethodPost, "/api/firc/migration", `{"action":"retry"}`)
			if rec.Code != http.StatusOK {
				t.Fatalf("status %d: %s", rec.Code, rec.Body.String())
			}
			if m.kicks.Load() != 1 {
				t.Fatalf("kicks %d", m.kicks.Load())
			}
			if !hasInvalidation(f.drain(), events.ResourceFirc, "migration-retry") {
				t.Fatal("no firc invalidation")
			}
		})
	}
}

// Попытка уже идёт: «Повторить» — 409, и пинок не копится до следующего сбоя
// (иначе тот повторился бы сразу, мимо лестницы).
func TestMigration_RetryBusyWhileRunning(t *testing.T) {
	f := newPkgFixture(t, fircpkg.StateAbsent, "")
	m := f.withMigration(&fircmigrate.Journal{Phase: fircmigrate.PhaseInstall, Stamp: "s"})
	m.running.Store(true)
	expectRefusal(t, f.serve(http.MethodPost, "/api/firc/migration", `{"action":"retry"}`), "FIRC_BUSY", "")
	if m.kicks.Load() != 0 {
		t.Fatalf("kicks %d", m.kicks.Load())
	}
}

func TestMigration_RetryRefusedWhenNothingToDo(t *testing.T) {
	for _, tc := range []struct {
		name  string
		state fircpkg.State
		j     *fircmigrate.Journal
	}{
		{"done", fircpkg.StateReady, &fircmigrate.Journal{Phase: fircmigrate.PhaseDone, Stamp: "s"}},
		{"ready without journal", fircpkg.StateReady, nil},
		{"absent without journal", fircpkg.StateAbsent, nil},
	} {
		t.Run(tc.name, func(t *testing.T) {
			f := newPkgFixture(t, tc.state, "")
			m := f.withMigration(tc.j)
			expectRefusal(t, f.serve(http.MethodPost, "/api/firc/migration", `{"action":"retry"}`), "FIRC_NOTHING_TO_MIGRATE", "")
			if m.kicks.Load() != 0 {
				t.Fatalf("kicks %d", m.kicks.Load())
			}
		})
	}
}

const (
	migStamp    = "20261202T101500Z"
	migOldStamp = "20261101T000000Z"
)

func TestMigration_DismissAndDeleteCopyOnlyAfterDone(t *testing.T) {
	t.Run("before done", func(t *testing.T) {
		f := newPkgFixture(t, fircpkg.StateAbsent, "")
		m := f.withMigration(&fircmigrate.Journal{Phase: fircmigrate.PhaseInstall, Stamp: migStamp})
		for _, body := range []string{`{"action":"dismiss"}`, `{"action":"delete-copy","name":"` + migStamp + `"}`} {
			expectRefusal(t, f.serve(http.MethodPost, "/api/firc/migration", body), "FIRC_MIGRATION_NOT_DONE", "")
		}
		if len(m.steps.dropped) != 0 || m.Journal().Dismissed {
			t.Fatalf("dropped %v journal %+v", m.steps.dropped, m.Journal())
		}
	})
	t.Run("after done", func(t *testing.T) {
		f := newPkgFixture(t, fircpkg.StateReady, "")
		m := f.withMigration(&fircmigrate.Journal{Phase: fircmigrate.PhaseDone, Stamp: migStamp, Report: &fircmigrate.Report{}})

		mig := decodeMigration(t, f.serve(http.MethodPost, "/api/firc/migration", `{"action":"delete-copy","name":"`+migStamp+`"}`))
		if len(m.steps.dropped) != 1 || m.steps.dropped[0] != migStamp || mig == nil || !mig.CopyDeleted {
			t.Fatalf("dropped %v migration %+v", m.steps.dropped, mig)
		}
		mig = decodeMigration(t, f.serve(http.MethodPost, "/api/firc/migration", `{"action":"dismiss"}`))
		if mig == nil || !mig.Dismissed || mig.Phase != "done" {
			t.Fatalf("migration %+v", mig)
		}
		evs := f.drain()
		if !hasInvalidation(evs, events.ResourceFirc, "migration-dismiss") || !hasInvalidation(evs, events.ResourceFirc, "migration-delete-copy") {
			t.Fatalf("invalidations %v", evs)
		}
	})
}

// R3-3: вкладка видит все копии; удалить можно любую, кроме нужной
// незаконченному переезду; имя — только штамп.
func TestMigration_CopiesListAndDeleteByName(t *testing.T) {
	f := newPkgFixture(t, fircpkg.StateLegacy, "")
	m := f.withMigration(&fircmigrate.Journal{Phase: fircmigrate.PhaseInstall, Stamp: migStamp})
	m.steps.copies = []string{migOldStamp, migStamp}

	mig := decodeMigration(t, f.serve(http.MethodGet, "/api/firc/status", ""))
	if mig == nil || !slices.Equal(mig.Copies, m.steps.copies) {
		t.Fatalf("migration %+v", mig)
	}
	for _, bad := range []string{"", "..", "../settings.json", "a/b"} {
		rec := f.serve(http.MethodPost, "/api/firc/migration", `{"action":"delete-copy","name":"`+bad+`"}`)
		if rec.Code != http.StatusBadRequest {
			t.Errorf("name %q: status %d", bad, rec.Code)
		}
	}
	decodeMigration(t, f.serve(http.MethodPost, "/api/firc/migration", `{"action":"delete-copy","name":"`+migOldStamp+`"}`))
	if !slices.Equal(m.steps.dropped, []string{migOldStamp}) {
		t.Fatalf("dropped %v", m.steps.dropped)
	}
}

// Н6-2: «Перенести настройки» во время попытки — 409, пинок не копится
// (иначе после сбоя повтор пошёл бы сразу, мимо лестницы).
func TestMigration_StartRefusedWhileRunning(t *testing.T) {
	f := newPkgFixture(t, fircpkg.StateLegacy, "")
	m := f.withMigration(nil)
	m.running.Store(true)
	expectRefusal(t, f.serve(http.MethodPost, "/api/firc/migration", `{"action":"start"}`), "FIRC_BUSY", "")
	if m.kicks.Load() != 0 || m.started.Load() {
		t.Fatalf("kicks %d started %v", m.kicks.Load(), m.started.Load())
	}
}

func TestMigration_NoRunAction(t *testing.T) {
	f := newPkgFixture(t, fircpkg.StateLegacy, "")
	m := f.withMigration(nil)
	for _, body := range []string{`{"action":"run"}`, `{"action":""}`, `not json`} {
		rec := f.serve(http.MethodPost, "/api/firc/migration", body)
		if rec.Code != http.StatusBadRequest {
			t.Fatalf("%s: status %d", body, rec.Code)
		}
	}
	if m.kicks.Load() != 0 {
		t.Fatalf("kicks %d", m.kicks.Load())
	}
}

func TestMigration_NotWiredIsConflict(t *testing.T) {
	f := newPkgFixture(t, fircpkg.StateLegacy, "")
	expectRefusal(t, f.serve(http.MethodPost, "/api/firc/migration", `{"action":"retry"}`), "FIRC_MIGRATION_UNAVAILABLE", "")
}

type fakeFircLatest struct {
	v   string
	err error
	pkg string
}

func (f *fakeFircLatest) LatestPackageVersion(_ context.Context, name string) (string, error) {
	f.pkg = name
	return f.v, f.err
}

// F998: «Обновить» активна только при версии в репозитории новее установленной;
// проверка — только по кнопке, до неё статус версию репозитория не несёт.
func TestCheck_UpdateAvailableOnlyWhenNewer(t *testing.T) {
	for _, tc := range []struct {
		name      string
		latest    string
		err       error
		available bool
		checkErr  bool
	}{
		{"newer", "1.2.4-1", nil, true, false},
		{"same", "1.2.3", nil, false, false},
		{"repo down", "", errors.New("timeout"), false, true},
	} {
		t.Run(tc.name, func(t *testing.T) {
			f := newPkgFixture(t, fircpkg.StateReady, "")
			chk := &fakeFircLatest{v: tc.latest, err: tc.err}
			f.h.SetUpdateChecker(chk)
			if st, _ := decodePkgStatus(t, f.serve(http.MethodGet, "/api/firc/status", "")); st.LatestVersion != "" || st.UpdateAvailable {
				t.Fatalf("до проверки: %+v", st)
			}
			st, _ := decodePkgStatus(t, f.serve(http.MethodPost, "/api/firc/check", ""))
			if chk.pkg != fircpkg.PackageName || st.LatestVersion != tc.latest || st.UpdateAvailable != tc.available || (st.CheckError != "") != tc.checkErr {
				t.Fatalf("после проверки: %+v (pkg %q)", st, chk.pkg)
			}
		})
	}
}
