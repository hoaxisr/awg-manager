package cdndispatcher

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"slices"
	"sync"
	"testing"
	"testing/synctest"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/testutil"
)

type fakeProxies struct {
	mu       sync.Mutex
	entries  []ndmsquery.HTTPProxyEntry
	readErr  error
	absent   bool // роутер ответил 404
	writeErr error
	reads    int
	commands []string
	logs     []string
	onRead   func()
}

func (f *fakeProxies) FetchConfigUncached(context.Context) (*ndmsquery.HTTPProxyConfigSnapshot, error) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.reads++
	if f.onRead != nil {
		f.onRead()
	}
	if f.absent {
		return nil, nil
	}
	return &ndmsquery.HTTPProxyConfigSnapshot{Entries: f.entries}, f.readErr
}

func (f *fakeProxies) EnablePreserveHost(_ context.Context, name string) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.commands = append(f.commands, name)
	return f.writeErr
}

func (f *fakeProxies) AppLog(_ logging.Level, _, _, action, target, message string) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.logs = append(f.logs, action+"|"+target+"|"+message)
}

// runningDispatcher — работающий диспетчер без слушателя: проверка публикаций
// от сети не зависит, а synctest сетевое ожидание не поддерживает.
func runningDispatcher(t *testing.T, f *fakeProxies, addr string) *Dispatcher {
	d := NewWithDataDir(t.TempDir(), Config{ListenAddr: addr, PublicHostname: "cdn.example.com"})
	d.SetHTTPProxies(f, f)
	d.SetAppLogger(f)
	d.running = true
	return d
}

// Признак ставится только записям на loopback и настроенный порт диспетчера.
func TestDispatcher_PreserveHostOwnEntriesOnly(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		f := &fakeProxies{entries: []ndmsquery.HTTPProxyEntry{
			{Name: "cam", UpstreamHost: "192.168.1.50", UpstreamPort: "8085"},
			{Name: "nas", UpstreamHost: "192.168.1.51", UpstreamPort: "9109"},
			{Name: "app", UpstreamHost: "127.0.0.1", UpstreamPort: "8085"},
			{Name: "default", UpstreamHost: "127.0.0.1", UpstreamPort: "9009"},
			{Name: "done", UpstreamHost: "127.0.0.1", UpstreamPort: "9109", PreserveHost: true},
			{Name: "unread", UpstreamHost: "127.0.0.1", UpstreamPort: "9109", Incomplete: true},
			{Name: "tg", UpstreamHost: "Localhost", UpstreamPort: "9109"},
			{Name: "vless", UpstreamHost: "127.0.0.1", UpstreamPort: "9109"},
		}}
		runningDispatcher(t, f, ":9109").CheckPublications()
		synctest.Wait()
		if want := []string{"tg", "vless"}; !slices.Equal(f.commands, want) {
			t.Errorf("команды %v, ждали %v", f.commands, want)
		}
		if want := []string{"preserve-host|unread|запись пропущена: часть полей в неизвестной форме"}; !slices.Equal(f.logs, want) {
			t.Errorf("журнал %v, ждали %v", f.logs, want)
		}
	})
}

// Отказ роутера не повторяется: ни запросы, ни время новых команд не дают.
func TestDispatcher_PreserveHostRefusalNotRepeated(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		f := &fakeProxies{
			entries:  []ndmsquery.HTTPProxyEntry{{Name: "vless", UpstreamHost: "127.0.0.1", UpstreamPort: "9009"}},
			writeErr: errors.New("no such command"),
		}
		d := runningDispatcher(t, f, ":9009")
		d.CheckPublications()
		for range 120 {
			req := httptest.NewRequest(http.MethodGet, "/unknown", nil)
			req.RemoteAddr, req.Host = "127.0.0.1:51000", "127.0.0.1:9009"
			d.ServeHTTP(httptest.NewRecorder(), req)
			time.Sleep(5 * time.Second)
		}
		synctest.Wait()
		if len(f.commands) != 1 || f.reads != 1 {
			t.Errorf("команд %d, чтений %d; ждали по одной", len(f.commands), f.reads)
		}
		if want := []string{"preserve-host|vless|no such command"}; !slices.Equal(f.logs, want) {
			t.Errorf("журнал %v, ждали %v", f.logs, want)
		}
	})
}

// Публикации не прочитаны — одна строка в журнал, без повтора.
func TestDispatcher_PublicationsNotReadLogged(t *testing.T) {
	for _, tc := range []struct {
		f    *fakeProxies
		want string
	}{
		{&fakeProxies{readErr: errors.New("rci down")}, "публикации роутера не прочитаны: rci down"},
		{&fakeProxies{absent: true}, "публикации роутера не проверены: роутер их не отдаёт"},
	} {
		synctest.Test(t, func(t *testing.T) {
			runningDispatcher(t, tc.f, ":9009").CheckPublications()
			time.Sleep(time.Hour)
			synctest.Wait()
			if want := []string{"preserve-host||" + tc.want}; tc.f.reads != 1 || !slices.Equal(tc.f.logs, want) {
				t.Errorf("чтений %d, журнал %v; ждали 1, %v", tc.f.reads, tc.f.logs, want)
			}
		})
	}
}

// Проверку вызывают смена настройки и завершённая транзакция; повтор той же
// настройки и незавершённая транзакция — нет.
func TestDispatcher_PublicationsCheckedOnChange(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		f := &fakeProxies{}
		d := runningDispatcher(t, f, ":9009")
		step := func(name string, err error, want int) {
			t.Helper()
			synctest.Wait()
			if err != nil || f.reads != want {
				t.Fatalf("%s: ошибка %v, чтений %d; ждали %d", name, err, f.reads, want)
			}
		}
		step("та же настройка", d.ApplyConfig(d.GetConfig()), 0)
		cfg := d.GetConfig()
		cfg.PublicHostname = "new.example.com"
		step("новая настройка", d.ApplyConfig(cfg), 1)
		cfg.PublicHostname = "patched.example.com"
		step("новая настройка, Reconfigure", d.Reconfigure(cfg), 2)

		cfg.PublicHostname = "tx.example.com"
		tx, err := d.PrepareCandidate("tx-1", Candidate{Enabled: true, Config: cfg})
		step("подготовка", err, 2)
		step("применение", d.CommitPrepared(tx), 2)
		step("завершение", d.FinalizePrepared(tx), 3)

		d.running = false
		d.CheckPublications()
		step("остановлен", nil, 3)
	})
}

func TestDispatcher_PublicationsCheckedOnStart(t *testing.T) {
	read := make(chan struct{}, 8)
	f := &fakeProxies{onRead: func() { read <- struct{}{} }}
	d := NewWithDataDir(t.TempDir(), Config{ListenAddr: fmt.Sprintf("127.0.0.1:%d", testutil.FreePort(t))})
	d.SetHTTPProxies(f, f)
	if err := d.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = d.Stop() })
	select {
	case <-read:
	case <-time.After(30 * time.Second):
		t.Fatal("старт не проверил публикации")
	}
}
