package service

import (
	"context"
	"os"
	"path/filepath"
	"strconv"
	"strings"
	"sync"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/opkgtun"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
)

// .conf с HeaderProtectionKey проходил мимо ValidateAWG3: гейт стоял только на
// create/update. Битый ключ доезжал до ядра, туннель вставал с выключенной
// header protection, и ни одна строка об этом не говорила.
func awg31Conf(hpKey string, s1 int) string {
	return `[Interface]
PrivateKey = CA9lE1yLCcziI8Oq0dXDYr3QtdzFCEsKYw8sxAQ132o=
Address = 10.8.0.2/32
MTU = 1280
HeaderProtectionKey = ` + hpKey + `
S1 = ` + strconv.Itoa(s1) + `
S2 = 12
S3 = 12
S4 = 12

[Peer]
PublicKey = hOPHc7ZBk0dGrLLDFrCG7WHYzZ8SS5xBWMzOJ9CkNFo=
Endpoint = 192.0.2.1:51820
AllowedIPs = 0.0.0.0/0
`
}

func TestImportRejectsBadHeaderProtectionKey(t *testing.T) {
	s, tunnels, _ := serviceForImport(t)

	// 31 байт вместо 32 — pubKeyToHex ниже по течению молча вернёт "".
	_, err := s.Import(context.Background(), awg31Conf("MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZQ==", 12), "t", "kernel", ImportLink{})
	if err == nil {
		t.Fatal("импорт с битым HeaderProtectionKey обязан провалиться")
	}
	if !strings.Contains(err.Error(), "HeaderProtectionKey") {
		t.Errorf("ошибка должна называть ключ; got: %v", err)
	}
	if entries, _ := os.ReadDir(tunnels); len(entries) != 0 {
		t.Errorf("запись не должна появиться при провале валидации, got %d", len(entries))
	}
}

func TestImportRejectsShortPaddingWithHeaderProtection(t *testing.T) {
	s, _, _ := serviceForImport(t)

	_, err := s.Import(context.Background(), awg31Conf("MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=", 11), "t", "kernel", ImportLink{})
	if err == nil {
		t.Fatal("импорт с S1 < 12 при заданном HeaderProtectionKey обязан провалиться")
	}
}

func TestImportAcceptsValidAWG31Conf(t *testing.T) {
	s, _, _ := serviceForImport(t)

	if _, err := s.Import(context.Background(), awg31Conf("MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=", 12), "t", "kernel", ImportLink{}); err != nil {
		t.Fatalf("валидный AWG 3.1 .conf обязан импортироваться: %v", err)
	}
}

// serviceForImport — сервис над временным стором и каталогом .conf; оператор —
// голый MockOperator: импорт ресурсы NDMS не создаёт, их поднимает Start.
func serviceForImport(t *testing.T) (*ServiceImpl, string, string) {
	t.Helper()
	dir := t.TempDir()
	confs := filepath.Join(dir, "confs")
	old := tunnel.ConfDir
	tunnel.ConfDir = confs
	t.Cleanup(func() { tunnel.ConfDir = old })

	tunnels := filepath.Join(dir, "tunnels")
	store := storage.NewAWGTunnelStoreWithLockDir(tunnels, filepath.Join(dir, "locks"))
	// Пул номеров OpkgTun обязателен на пути OS5: без него выдача ID
	// отказывается работать намеренно. Харнесс подставляет пустую занятость —
	// в тестах на роутер не ходим, — но состав из одного источника настоящий.
	pool := opkgtun.NewPool(16, opkgtun.Source{
		Name: "тест",
		Read: func(context.Context) (opkgtun.Taken, error) { return nil, nil },
	})
	svc := &ServiceImpl{
		store:          store,
		legacyOperator: &MockOperator{},
		state:          NewMockStateManager(),
	}
	svc.SetOpkgTunPool(pool, func() bool { return true })
	return svc, tunnels, confs
}

// F318: на OS 4.x идентификатор awgm<N> выбирает перебор хранилища без
// резервации — импорты внахлёст брали один номер, и проигравший падал на
// «already exists». Замок выбора держит его до записи.
func TestImportConcurrentOS4DistinctIDs(t *testing.T) {
	s, _, _ := serviceForImport(t)
	s.opkgTunSupported = func() bool { return false }

	const n = 12
	errs := make(chan error, n)
	var wg sync.WaitGroup
	for i := range n {
		wg.Add(1)
		go func() {
			defer wg.Done()
			_, err := s.Import(context.Background(), awg31Conf("MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=", 12),
				"t"+strconv.Itoa(i), "kernel", ImportLink{})
			errs <- err
		}()
	}
	wg.Wait()
	close(errs)
	for err := range errs {
		if err != nil {
			t.Fatalf("параллельный импорт: %v", err)
		}
	}
	list, err := s.store.List()
	if err != nil || len(list) != n {
		t.Fatalf("записей %d (err %v), want %d", len(list), err, n)
	}
}
