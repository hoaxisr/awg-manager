package query

import (
	"context"
	"encoding/json"
	"errors"
	"strings"
	"testing"
	"testing/synctest"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
)

// waitPeer ждёт адрес пира pk; addrs — его адреса в чтениях по порядку
// (последний повторяется, "-" — отказ чтения). Рядом чужой пир с готовым адресом.
func waitPeer(t *testing.T, endpoint string, addrs ...string) (reads int, took time.Duration, err error) {
	t.Helper()
	synctest.Test(t, func(t *testing.T) {
		f := NewFakeNDMS(ndms.Interface{ID: "Wireguard0", Type: "Wireguard"})
		f.OnPeerRead(func(n int) (json.RawMessage, error) {
			reads = n
			addr := addrs[min(n, len(addrs))-1]
			if addr == "-" {
				return nil, errors.New("отказ")
			}
			return json.RawMessage(`[{"public-key":"other","remote-endpoint-address":"198.51.100.7"},` +
				`{"public-key":"pk","remote-endpoint-address":"` + addr + `"}]`), nil
		})
		q := NewQueries(Deps{Getter: f, Logger: NopLogger()})
		start := time.Now()
		err = q.Peers.WaitEndpoint(context.Background(), Confirmed{name: "Wireguard0"}, "pk", endpoint)
		took = time.Since(start)
	})
	return reads, took, err
}

func TestWaitEndpoint(t *testing.T) {
	for name, tc := range map[string]struct {
		endpoint string
		addrs    []string
		reads    int
	}{
		"готов сразу":     {"198.51.100.7:2408", []string{"198.51.100.7"}, 1},
		"сначала нули":    {"198.51.100.7:2408", []string{"0.0.0.0", "0.0.0.0", "198.51.100.7"}, 3},
		"сначала пусто":   {"198.51.100.7:2408", []string{"", "198.51.100.7"}, 2},
		"сначала прежний": {"198.51.100.7:2408", []string{"203.0.113.1", "198.51.100.7"}, 2},
	} {
		t.Run(name, func(t *testing.T) {
			reads, took, err := waitPeer(t, tc.endpoint, tc.addrs...)
			if err != nil || reads != tc.reads || took != time.Duration(tc.reads-1)*100*time.Millisecond {
				t.Fatalf("чтений %d за %s, err=%v", reads, took, err)
			}
		})
	}
}

// Адрес не появился — ожидание кончается пределом, а не висит под замком туннеля.
func TestWaitEndpoint_Limit(t *testing.T) {
	_, took, err := waitPeer(t, "198.51.100.7:2408", "0.0.0.0")
	if err == nil || !strings.Contains(err.Error(), "198.51.100.7") || took != 5*time.Second {
		t.Fatalf("за %s: %v", took, err)
	}
}

// hungGetter — чтение висит до отмены.
type hungGetter struct{ *FakeNDMS }

func (hungGetter) Get(ctx context.Context, _ string, _ any) error {
	<-ctx.Done()
	return ctx.Err()
}

// Предел застал чтение на полпути — это «адреса нет», а не «роутер такого пути
// не знает»: по журналу их надо различать.
func TestWaitEndpoint_LimitMidRead(t *testing.T) {
	synctest.Test(t, func(t *testing.T) {
		q := NewQueries(Deps{Getter: hungGetter{NewFakeNDMS()}, Logger: NopLogger()})
		err := q.Peers.WaitEndpoint(context.Background(), Confirmed{name: "Wireguard0"}, "pk", "198.51.100.7:2408")
		if err == nil || !strings.HasPrefix(err.Error(), "адреса 198.51.100.7") {
			t.Fatalf("%v", err)
		}
	})
}

// Отказ чтения повторять незачем: прошивка такого пути не знает.
func TestWaitEndpoint_ReadRefused(t *testing.T) {
	if reads, _, err := waitPeer(t, "198.51.100.7:2408", "-"); err == nil || reads != 1 || !strings.HasPrefix(err.Error(), "роутер не отдаёт") {
		t.Fatalf("чтений %d, err=%v", reads, err)
	}
}
