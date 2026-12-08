package main

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/deviceproxy"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// Ссылки вне config.d — выбранный выход прокси для устройств, глобальный
// выход маршрутизатора, класс QoS и маршрут загрузчика — удерживают outbound.
func TestMigrateAWGOutbounds_SettingsAndProxyReferences(t *testing.T) {
	dataDir, configDir := t.TempDir(), t.TempDir()
	var obs, srvs []string
	for _, tag := range []string{"awg-proxy", "awg-global", "awg-qos", "awg-dl", "awg-unused"} {
		obs = append(obs, `{"type":"direct","tag":"`+tag+`","bind_interface":"nwg0","domain_resolver":{"server":"dns-`+tag+`"}}`)
		srvs = append(srvs, `{"type":"udp","tag":"dns-`+tag+`","server":"1.1.1.1","detour":"`+tag+`"}`)
	}
	legacy := `{"outbounds":[` + strings.Join(obs, ",") + `],"dns":{"servers":[` + strings.Join(srvs, ",") + `]}}`
	if err := os.WriteFile(filepath.Join(configDir, "15-awg.json"), []byte(legacy), 0o644); err != nil {
		t.Fatal(err)
	}
	if err := deviceproxy.NewStore(filepath.Join(dataDir, "deviceproxy.json")).SaveInstance(deviceproxy.Instance{ID: "p2", Name: "P2", Port: 1081, SelectedOutbound: "awg-proxy"}); err != nil {
		t.Fatal(err)
	}
	settings := storage.NewSettingsStore(dataDir)
	if err := settings.Update(func(s *storage.Settings) error {
		s.SingboxRouter.GlobalOutbound = "awg-global"
		s.SingboxRouter.QoSClasses = []storage.SingboxQoSClass{{DSCP: 46, Outbound: "awg-qos"}}
		s.Download.RouteTag = "awg-dl"
		return nil
	}); err != nil {
		t.Fatal(err)
	}

	var logs []string
	changed, err := migrateAWGOutbounds(dataDir, configDir, settings, func(m string) { logs = append(logs, m) })
	if err != nil || !changed {
		t.Fatalf("changed=%v err=%v", changed, err)
	}
	raw, _ := os.ReadFile(filepath.Join(configDir, "15-awg.json"))
	got := string(raw)
	for _, keep := range []string{`"awg-proxy"`, `"awg-global"`, `"awg-qos"`, `"awg-dl"`, `"dns-awg-proxy"`} {
		if !strings.Contains(got, keep) {
			t.Errorf("%s удалён:\n%s", keep, got)
		}
	}
	if strings.Contains(got, "awg-unused") {
		t.Errorf("awg-unused остался:\n%s", got)
	}
	if len(logs) != 1 || !strings.Contains(logs[0], "awg-unused") {
		t.Errorf("журнал: %v", logs)
	}
}
