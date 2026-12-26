package ops

import (
	"context"
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/tunnel"
)

// WAN вернулся, а имя сервера всё не резолвится: отложенная правка уходит в
// ядро с адресом, который у пира уже стоит, и остаётся ждать имени.
func TestResume_NameUnresolved_KnownAddress(t *testing.T) {
	old := tunnel.ConfDir
	tunnel.ConfDir = t.TempDir()
	t.Cleanup(func() { tunnel.ConfDir = old })
	conf := tunnel.NewNames("awg10").ConfPath
	ctx := context.Background()

	for name, tc := range map[string]struct{ endpoint, kernel, want string }{
		"имя":               {"vpn.example.com:2408", "198.51.100.7:51820", "198.51.100.7:2408"},
		"имя, адрес IPv6":   {"vpn.example.com:2408", "[2001:db8::7]:51820", "[2001:db8::7]:2408"},
		"адреса в ядре нет": {"vpn.example.com:2408", "", ""},
		"сервер — IPv4":     {"203.0.113.9:2408", "198.51.100.7:51820", ""},
		"сервер — IPv6":     {"[2001:db8::9]:2408", "198.51.100.7:51820", ""},
	} {
		t.Run(name, func(t *testing.T) {
			body := "[Interface]\nPrivateKey = NEW\n[Peer]\nEndpoint = " + tc.endpoint + "\nAllowedIPs = 0.0.0.0/0\n"
			if err := os.WriteFile(conf, []byte(body), 0600); err != nil {
				t.Fatal(err)
			}
			osv5, _, _ := newOS5Lifecycle(t)
			wg4 := &MockWGClient{}
			for op, w := range map[interface {
				ApplyConfig(context.Context, string, string) error
				Resume(context.Context, string) error
			}]*MockWGClient{
				osv5: osv5.wg.(*MockWGClient),
				NewOperatorOS4(nil, nil, wg4, &MockBackend{}, &MockFirewall{}): wg4,
			} {
				var applied, tmp string
				w.endpoint = tc.kernel
				w.setConf = func(path string) error {
					b, _ := os.ReadFile(path)
					if path == conf {
						return errors.New("resolve")
					}
					applied, tmp = string(b), path
					return nil
				}
				if err := op.ApplyConfig(ctx, "awg10", conf); err == nil {
					t.Fatal("ожидался отказ")
				}
				if err := op.Resume(ctx, "awg10"); err != nil {
					t.Fatal(err)
				}
				want := ""
				if tc.want != "" {
					want = strings.Replace(body, tc.endpoint, tc.want, 1)
				}
				if applied != want {
					t.Fatalf("в ядро ушло %q, ожидалось %q", applied, want)
				}
				if tmp != "" {
					if _, err := os.Stat(tmp); !os.IsNotExist(err) || filepath.Dir(tmp) == tunnel.ConfDir {
						t.Errorf("временный файл с ключами остался: %s, %v", tmp, err)
					}
				}
				calls := len(w.SetConfCalls)
				w.setConf = nil // имя узналось
				if err := op.Resume(ctx, "awg10"); err != nil || len(w.SetConfCalls) != calls+1 || w.SetConfCalls[calls].Path != conf {
					t.Fatalf("правка больше не ждёт имени: %v, %v", w.SetConfCalls, err)
				}
			}
		})
	}
}
