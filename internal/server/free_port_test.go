package server

import (
	"testing"

	"github.com/hoaxisr/awg-manager/internal/serveringress"
	"github.com/hoaxisr/awg-manager/internal/testutil"
	"github.com/hoaxisr/awg-manager/internal/tgwebproxy"
)

// Порт остановленного внешнего бэкенда свободен, но панель его не берёт: публичный
// домен бэкенда вёл бы на неё. Мутация: в FindFreePort звать IsPortFree вместо
// usable → красный.
func TestFindFreePort_SkipsTelegramBackend(t *testing.T) {
	preferred := testutil.FreePort(t)
	tg := tgwebproxy.New(t.TempDir(), nil)
	t.Cleanup(func() { _ = tg.Close() })
	cfg := tg.GetInternalConfig()
	taken := map[int]bool{preferred: true, DefaultPort: true, FallbackPortStart: true}
	for port := range taken {
		cfg.Endpoints = append(cfg.Endpoints, tgwebproxy.WebProxyEndpoint{Hostname: "ext.example.com", ListenPort: port, Enabled: true, ExternalBackend: true})
	}
	if err := tg.UpdateConfig(cfg); err != nil {
		t.Fatal(err)
	}
	if port, err := (&Server{}).FindFreePort(preferred); err != nil || port != preferred {
		t.Fatalf("без координатора: %d, %v", port, err)
	}
	s := &Server{serverIngressCoordinator: serveringress.New(t.TempDir(), nil, nil, tg)}
	// Ошибка — заняты все запасные порты: порт бэкенда и тогда не взят.
	if port, err := s.FindFreePort(preferred); err == nil && taken[port] {
		t.Errorf("панель заняла порт бэкенда %d", port)
	}
}
