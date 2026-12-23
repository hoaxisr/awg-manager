package api

import (
	"context"
	"crypto/sha1"
	"encoding/base64"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/testutil"
)

// fakeTerminalManager — минимальный terminal.Manager для теста прокси:
// «ttyd запущен» на порту тестового эхо-сервера.
type fakeTerminalManager struct {
	port          int
	installed     bool
	installs      int
	starts        int
	stops         int
	stopped       bool
	sessionActive atomic.Bool
}

func (f *fakeTerminalManager) IsInstalled(context.Context) bool { return f.installed }
func (f *fakeTerminalManager) Install(context.Context) error {
	f.installs++
	f.installed = true
	return nil
}
func (f *fakeTerminalManager) Start(context.Context) (int, error) {
	f.starts++
	return f.port, nil
}
func (f *fakeTerminalManager) Stop(context.Context) error {
	f.stops++
	return nil
}
func (f *fakeTerminalManager) Shutdown(context.Context) error { return nil }
func (f *fakeTerminalManager) IsRunning() bool                { return !f.stopped }
func (f *fakeTerminalManager) HasActiveSession() bool         { return f.sessionActive.Load() }
func (f *fakeTerminalManager) Port() int                      { return f.port }
func (f *fakeTerminalManager) AcquireSession() (func(), bool) {
	return func() { f.sessionActive.Store(false) }, f.sessionActive.CompareAndSwap(false, true)
}

// startFakeTtyd поднимает ws-эхо-сервер, изображающий ttyd (subprotocol "tty").
func startFakeTtyd(t *testing.T) int {
	t.Helper()
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		conn, err := websocket.Accept(w, r, &websocket.AcceptOptions{
			Subprotocols: []string{"tty"},
		})
		if err != nil {
			return
		}
		defer conn.CloseNow()
		for {
			typ, data, err := conn.Read(r.Context())
			if err != nil {
				return
			}
			if err := conn.Write(r.Context(), typ, data); err != nil {
				return
			}
		}
	}))
	t.Cleanup(srv.Close)
	return serverPort(t, srv)
}

func serverPort(t *testing.T, srv *httptest.Server) int {
	t.Helper()
	port, err := strconv.Atoi(srv.URL[strings.LastIndex(srv.URL, ":")+1:])
	if err != nil {
		t.Fatalf("порт fake-ttyd: %v", err)
	}
	return port
}

func terminalWSURL(srv *httptest.Server) string {
	return "ws" + strings.TrimPrefix(srv.URL, "http")
}

// Два одновременных подключения: второе получает 409, пока первое ещё жмёт
// руку ttyd, — а не вторую оболочку.
func TestTerminalWS_ConcurrentConnectGetsOneShell(t *testing.T) {
	arrived, proceed := make(chan struct{}, 2), make(chan struct{})
	ttyd := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		arrived <- struct{}{}
		<-proceed
		if conn, err := websocket.Accept(w, r, &websocket.AcceptOptions{Subprotocols: []string{"tty"}}); err == nil {
			_, _, _ = conn.Read(r.Context())
			conn.CloseNow()
		}
	}))
	defer ttyd.Close()
	h := NewTerminalHandler(&fakeTerminalManager{port: serverPort(t, ttyd)}, nil)
	srv := httptest.NewServer(http.HandlerFunc(h.WebSocket))
	defer srv.Close()

	ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
	defer cancel()
	first, _, err := websocket.Dial(ctx, terminalWSURL(srv), nil)
	if err != nil {
		t.Fatal(err)
	}
	defer first.CloseNow()
	<-arrived

	second, resp, err := websocket.Dial(ctx, terminalWSURL(srv), nil)
	if err == nil {
		second.CloseNow()
	}
	close(proceed)
	if err == nil || resp == nil || resp.StatusCode != http.StatusConflict {
		t.Fatalf("второе подключение: err = %v, want 409", err)
	}
}

// Каждый отказ до начала сеанса возвращает его свободным.
func TestTerminalWS_RefusalFreesSession(t *testing.T) {
	dead := httptest.NewServer(nil)
	deadPort := serverPort(t, dead)
	dead.Close()

	for name, c := range map[string]struct {
		mgr *fakeTerminalManager
		ws  bool
	}{
		"ttyd не запущен":     {mgr: &fakeTerminalManager{stopped: true}},
		"запрос не WebSocket": {mgr: &fakeTerminalManager{}},
		"ttyd не отвечает":    {mgr: &fakeTerminalManager{port: deadPort}, ws: true},
	} {
		h := NewTerminalHandler(c.mgr, nil)
		if !c.ws {
			perform(h.WebSocket, http.MethodGet, "/api/terminal/ws", "")
		} else {
			done := make(chan struct{})
			srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				defer close(done)
				h.WebSocket(w, r)
			}))
			ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
			if conn, _, err := websocket.Dial(ctx, terminalWSURL(srv), nil); err == nil {
				_, _, _ = conn.Read(ctx)
				conn.CloseNow()
			}
			<-done
			cancel()
			srv.Close()
		}
		if c.mgr.HasActiveSession() {
			t.Errorf("%s: сеанс остался занятым", name)
		}
	}
}

// Конец оболочки (ttyd прислал кадр закрытия) фронт отличает от обрыва по
// коду 4000. Кадр пишется руками: библиотека не даёт отправить 1006, а ttyd
// 1.7 шлёт именно его при ненулевом коде выхода.
func TestTerminalWS_ShellExitIsNotConnectionLoss(t *testing.T) {
	for name, c := range map[string]struct {
		frame []byte
		want  websocket.StatusCode
	}{
		"exit 0":                 {[]byte{0x88, 2, 0x03, 0xE8}, 4000}, // 1000
		"exit 1, ttyd 1.7":       {[]byte{0x88, 2, 0x03, 0xEE}, 4000}, // 1006
		"exit 1, ttyd 1.6":       {[]byte{0x88, 2, 0x03, 0xF3}, 4000}, // 1011
		"ttyd завершается, 1001": {[]byte{0x88, 2, 0x03, 0xE9}, -1},
		"ttyd умер":              {nil, -1},
	} {
		t.Run(name, func(t *testing.T) {
			ttyd := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				sum := sha1.Sum([]byte(r.Header.Get("Sec-WebSocket-Key") + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"))
				conn, buf, err := http.NewResponseController(w).Hijack()
				if err != nil {
					return
				}
				defer conn.Close()
				fmt.Fprintf(buf, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"+
					"Sec-WebSocket-Accept: %s\r\nSec-WebSocket-Protocol: tty\r\n\r\n", base64.StdEncoding.EncodeToString(sum[:]))
				buf.Write([]byte{0x82, 4, '0', 'b', 'y', 'e'})
				buf.Write(c.frame)
				buf.Flush()
				if c.frame != nil {
					_, _ = buf.ReadByte() // ответный кадр закрытия
				}
			}))
			defer ttyd.Close()
			mgr := &fakeTerminalManager{port: serverPort(t, ttyd)}
			srv := httptest.NewServer(http.HandlerFunc(NewTerminalHandler(mgr, nil).WebSocket))
			defer srv.Close()

			ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
			defer cancel()
			conn, _, err := websocket.Dial(ctx, terminalWSURL(srv), nil)
			if err != nil {
				t.Fatal(err)
			}
			defer conn.CloseNow()
			if _, data, err := conn.Read(ctx); err != nil || string(data) != "0bye" {
				t.Fatalf("последний вывод = %q, %v", data, err)
			}
			_, _, err = conn.Read(ctx)
			if got := websocket.CloseStatus(err); got != c.want {
				t.Fatalf("код закрытия %d (%v), want %d", got, err, c.want)
			}
			// «Начать новый сеанс» сразу после конца не должен встретить 409.
			if c.want == 4000 && mgr.HasActiveSession() {
				t.Fatal("сеанс ещё занят, а фронт уже знает о конце")
			}
		})
	}
}

// TestTerminalWS_KeepalivePings — прокси должен слать WS-ping'и клиенту,
// чтобы промежуточные прокси (KeenDNS и т.п.) не рвали idle-соединение (#588).
func TestTerminalWS_KeepalivePings(t *testing.T) {
	mgr := &fakeTerminalManager{port: startFakeTtyd(t), installed: true}
	h := NewTerminalHandler(mgr, nil)
	h.pingInterval = 30 * time.Millisecond
	srv := httptest.NewServer(http.HandlerFunc(h.WebSocket))
	defer srv.Close()

	var pings atomic.Int32
	ctx, cancel := context.WithTimeout(context.Background(), time.Minute)
	defer cancel()
	conn, _, err := websocket.Dial(ctx, "ws"+strings.TrimPrefix(srv.URL, "http"), &websocket.DialOptions{
		OnPingReceived: func(context.Context, []byte) bool {
			pings.Add(1)
			return true // ответить pong
		},
	})
	if err != nil {
		t.Fatalf("dial: %v", err)
	}
	defer conn.CloseNow()

	// Фоновый reader: обслуживает ping/pong и принимает эхо.
	echo := make(chan []byte, 4)
	go func() {
		for {
			_, data, err := conn.Read(ctx)
			if err != nil {
				close(echo)
				return
			}
			echo <- data
		}
	}()

	// Живой roundtrip до пингов.
	if err := conn.Write(ctx, websocket.MessageBinary, []byte("hi")); err != nil {
		t.Fatalf("write: %v", err)
	}
	select {
	case d := <-echo:
		if string(d) != "hi" {
			t.Fatalf("echo = %q", d)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("нет эха от fake-ttyd через прокси")
	}

	testutil.WaitFor(t, func() bool { return pings.Load() >= 2 }, "прокси не шлёт keepalive-ping'и")

	// Соединение по-прежнему работает после пингов.
	if err := conn.Write(ctx, websocket.MessageBinary, []byte("still-alive")); err != nil {
		t.Fatalf("write после пингов: %v", err)
	}
	select {
	case d := <-echo:
		if string(d) != "still-alive" {
			t.Fatalf("echo = %q", d)
		}
	case <-time.After(10 * time.Second):
		t.Fatal("соединение мертво после пингов")
	}

	if !mgr.HasActiveSession() {
		t.Fatal("sessionActive должен быть true при живой сессии")
	}
}

// TestTerminalWS_MissedPongClosesSession — клиент, не отвечающий pong'ом
// (спящая вкладка), должен быть отключён: сессия закрывается и освобождает
// single-session слот, иначе реконнект вечно ловил бы 409.
func TestTerminalWS_MissedPongClosesSession(t *testing.T) {
	mgr := &fakeTerminalManager{port: startFakeTtyd(t), installed: true}
	h := NewTerminalHandler(mgr, nil)
	h.pingInterval, h.pongTimeout = 30*time.Millisecond, 100*time.Millisecond
	srv := httptest.NewServer(http.HandlerFunc(h.WebSocket))
	defer srv.Close()

	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	conn, _, err := websocket.Dial(ctx, "ws"+strings.TrimPrefix(srv.URL, "http"), &websocket.DialOptions{
		OnPingReceived: func(context.Context, []byte) bool {
			return false // подавить pong — изображаем замороженную вкладку
		},
	})
	if err != nil {
		t.Fatalf("dial: %v", err)
	}
	defer conn.CloseNow()

	// Reader вернёт ошибку, когда сервер закроет соединение по missed pong.
	readDone := make(chan error, 1)
	go func() {
		for {
			if _, _, err := conn.Read(ctx); err != nil {
				readDone <- err
				return
			}
		}
	}()

	select {
	case <-readDone: // сервер разорвал соединение
	case <-time.After(time.Minute):
		t.Fatal("сервер не закрыл сессию при отсутствии pong")
	}
	testutil.WaitFor(t, func() bool { return !mgr.HasActiveSession() },
		"sessionActive не освобождён после разрыва по missed pong")
}

// nopAppLogger — TerminalHandler.log хранится сырым интерфейсом без nil-гарда,
// поэтому не-WS ручкам нужен настоящий логгер-пустышка.
type nopAppLogger struct{}

func (nopAppLogger) AppLog(logging.Level, string, string, string, string, string) {}

// Install при уже установленном ttyd не должен звать opkg повторно: установка
// идёт по сети и на роутере занимает десятки секунд.
func TestTerminalInstall_SkipsWhenInstalled(t *testing.T) {
	mgr := &fakeTerminalManager{installed: true}
	h := NewTerminalHandler(mgr, nopAppLogger{})

	rr := perform(h.Install, http.MethodPost, "/api/terminal/install", "")

	if rr.Code != http.StatusOK {
		t.Fatalf("код=%d, ожидался 200 (тело=%s)", rr.Code, rr.Body.String())
	}
	if !strings.Contains(rr.Body.String(), `"installed":true`) {
		t.Fatalf("тело=%s", rr.Body.String())
	}
	if mgr.installs != 0 {
		t.Fatalf("installs=%d, ожидался 0 — установка запущена поверх установленного", mgr.installs)
	}
}

func TestTerminalInstall_InstallsWhenMissing(t *testing.T) {
	mgr := &fakeTerminalManager{}
	h := NewTerminalHandler(mgr, nopAppLogger{})

	rr := perform(h.Install, http.MethodPost, "/api/terminal/install", "")

	if rr.Code != http.StatusOK {
		t.Fatalf("код=%d, ожидался 200 (тело=%s)", rr.Code, rr.Body.String())
	}
	if mgr.installs != 1 {
		t.Fatalf("installs=%d, ожидался 1", mgr.installs)
	}
}

// Start без установленного ttyd — 400 NOT_INSTALLED и НИ ОДНОГО запуска:
// иначе менеджер полез бы стартовать несуществующий бинарь.
func TestTerminalStart_GatedByInstalled(t *testing.T) {
	mgr := &fakeTerminalManager{}
	h := NewTerminalHandler(mgr, nopAppLogger{})

	rr := perform(h.Start, http.MethodPost, "/api/terminal/start", "")

	if rr.Code != http.StatusBadRequest {
		t.Fatalf("код=%d, ожидался 400 (тело=%s)", rr.Code, rr.Body.String())
	}
	if body := decodeJSONBody(t, rr); body["code"] != "NOT_INSTALLED" {
		t.Fatalf("code=%v, ожидался NOT_INSTALLED (тело=%s)", body["code"], rr.Body.String())
	}
	if mgr.starts != 0 {
		t.Fatalf("starts=%d, ожидался 0", mgr.starts)
	}
}

func TestTerminalStart_ReturnsPortWhenInstalled(t *testing.T) {
	mgr := &fakeTerminalManager{port: 7681, installed: true}
	h := NewTerminalHandler(mgr, nopAppLogger{})

	rr := perform(h.Start, http.MethodPost, "/api/terminal/start", "")

	if rr.Code != http.StatusOK {
		t.Fatalf("код=%d, ожидался 200 (тело=%s)", rr.Code, rr.Body.String())
	}
	if !strings.Contains(rr.Body.String(), `"port":7681`) {
		t.Fatalf("тело=%s", rr.Body.String())
	}
	if mgr.starts != 1 {
		t.Fatalf("starts=%d, ожидался 1", mgr.starts)
	}
}

// Stop гейта по установке не имеет — остановить надо уметь всегда.
func TestTerminalStop_StopsManager(t *testing.T) {
	mgr := &fakeTerminalManager{installed: true}
	h := NewTerminalHandler(mgr, nopAppLogger{})

	rr := perform(h.Stop, http.MethodPost, "/api/terminal/stop", "")

	if rr.Code != http.StatusOK {
		t.Fatalf("код=%d, ожидался 200 (тело=%s)", rr.Code, rr.Body.String())
	}
	if mgr.stops != 1 {
		t.Fatalf("stops=%d, ожидался 1", mgr.stops)
	}
}

// Мутирующие ручки терминала принимают только POST.
func TestTerminalControls_RejectNonPost(t *testing.T) {
	mgr := &fakeTerminalManager{installed: true}
	h := NewTerminalHandler(mgr, nopAppLogger{})

	for name, fn := range map[string]http.HandlerFunc{
		"install": h.Install, "start": h.Start, "stop": h.Stop,
	} {
		t.Run(name, func(t *testing.T) {
			if rr := perform(fn, http.MethodGet, "/api/terminal/"+name, ""); rr.Code != http.StatusMethodNotAllowed {
				t.Fatalf("код=%d, ожидался 405 (тело=%s)", rr.Code, rr.Body.String())
			}
		})
	}
	if mgr.installs+mgr.starts+mgr.stops != 0 {
		t.Fatalf("менеджер тронут на не-POST: %d/%d/%d", mgr.installs, mgr.starts, mgr.stops)
	}
}
