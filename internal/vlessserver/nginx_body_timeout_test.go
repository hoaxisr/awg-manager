package vlessserver

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestWantNginxBodyTimeout(t *testing.T) {
	ep := func(way, mode string, enabled bool) EndpointConfig {
		return EndpointConfig{ID: "ep", Enabled: enabled, ConnectionWay: way, PublicDomain: "vpn.example.keenetic.pro", Mode: mode}
	}
	cases := []struct {
		name string
		cfg  Config
		want bool
	}{
		{"keendns stream-one", Config{Enabled: true, Endpoints: []EndpointConfig{ep("direct", "stream-one", true)}}, true},
		{"keendns stream-up", Config{Enabled: true, Endpoints: []EndpointConfig{ep("direct", "stream-up", true)}}, true},
		{"keendns packet-up", Config{Enabled: true, Endpoints: []EndpointConfig{ep("direct", "packet-up", true)}}, false},
		{"keendns without mode", Config{Enabled: true, Endpoints: []EndpointConfig{ep("direct", "", true)}}, false},
		{"cdn stream-one", Config{Enabled: true, Endpoints: []EndpointConfig{ep("external_https", "stream-one", true)}}, false},
		{"disabled endpoint", Config{Enabled: true, Endpoints: []EndpointConfig{ep("direct", "stream-one", false)}}, false},
		{"server disabled", Config{Enabled: false, Endpoints: []EndpointConfig{ep("direct", "stream-one", true)}}, false},
	}
	for _, c := range cases {
		if got := wantNginxBodyTimeout(c.cfg); got != c.want {
			t.Errorf("%s: got %v, want %v", c.name, got, c.want)
		}
	}
}

type nginxFake struct {
	dir     string
	cmds    []string
	failCmd string
}

func withNginxFake(t *testing.T, mounted bool, ours bool) *nginxFake {
	t.Helper()
	f := &nginxFake{dir: t.TempDir()}
	oldComp, oldOurs, oldMounts, oldRun := nginxCompOffPath, nginxBodyConfPath, procMountsPath, runNginxBodyCmd
	nginxCompOffPath = filepath.Join(f.dir, "comp_off.conf")
	nginxBodyConfPath = filepath.Join(f.dir, "nginx-body-timeout.conf")
	procMountsPath = filepath.Join(f.dir, "mounts")
	runNginxBodyCmd = func(args ...string) error {
		cmd := strings.Join(args, " ")
		f.cmds = append(f.cmds, cmd)
		if f.failCmd != "" && strings.HasPrefix(cmd, f.failCmd) {
			return errors.New("fail")
		}
		return nil
	}
	t.Cleanup(func() {
		nginxCompOffPath, nginxBodyConfPath, procMountsPath, runNginxBodyCmd = oldComp, oldOurs, oldMounts, oldRun
	})
	mustWrite(t, nginxCompOffPath, "gzip off;\n")
	mounts := "/dev/root / squashfs ro 0 0\n"
	if mounted {
		mounts += "/dev/sda1 " + nginxCompOffPath + " ext4 rw 0 0\n"
	}
	mustWrite(t, procMountsPath, mounts)
	if ours {
		mustWrite(t, nginxBodyConfPath, "gzip off;\nclient_body_timeout 3600s;\n")
	}
	return f
}

func mustWrite(t *testing.T, p, s string) {
	t.Helper()
	if err := os.WriteFile(p, []byte(s), 0o644); err != nil {
		t.Fatal(err)
	}
}

func TestSyncNginxBodyTimeout_Apply(t *testing.T) {
	f := withNginxFake(t, false, false)
	if err := syncNginxBodyTimeout(true); err != nil {
		t.Fatal(err)
	}
	got, _ := os.ReadFile(nginxBodyConfPath)
	if string(got) != "gzip off;\nclient_body_timeout 3600s;\n" {
		t.Fatalf("our conf = %q", got)
	}
	want := "mount --bind " + nginxBodyConfPath + " " + nginxCompOffPath + "|nginx -t|nginx -s reload"
	if strings.Join(f.cmds, "|") != want {
		t.Fatalf("cmds = %v", f.cmds)
	}
}

func TestSyncNginxBodyTimeout_AlreadyAppliedIsNoop(t *testing.T) {
	f := withNginxFake(t, true, true)
	if err := syncNginxBodyTimeout(true); err != nil || len(f.cmds) != 0 {
		t.Fatalf("err=%v cmds=%v", err, f.cmds)
	}
}

// После перезагрузки роутера монтирования нет, а наш файл остался:
// правку надо поставить заново, взяв исходный файл прошивки.
func TestSyncNginxBodyTimeout_ReappliesAfterReboot(t *testing.T) {
	f := withNginxFake(t, false, true)
	if err := syncNginxBodyTimeout(true); err != nil {
		t.Fatal(err)
	}
	if len(f.cmds) != 3 || !strings.HasPrefix(f.cmds[0], "mount --bind") {
		t.Fatalf("cmds = %v", f.cmds)
	}
}

func TestSyncNginxBodyTimeout_Remove(t *testing.T) {
	f := withNginxFake(t, true, true)
	if err := syncNginxBodyTimeout(false); err != nil {
		t.Fatal(err)
	}
	if strings.Join(f.cmds, "|") != "umount "+nginxCompOffPath+"|nginx -s reload" {
		t.Fatalf("cmds = %v", f.cmds)
	}
	if _, err := os.Stat(nginxBodyConfPath); !os.IsNotExist(err) {
		t.Fatal("our conf left behind")
	}
}

func TestSyncNginxBodyTimeout_NothingToRemove(t *testing.T) {
	f := withNginxFake(t, false, false)
	if err := syncNginxBodyTimeout(false); err != nil || len(f.cmds) != 0 {
		t.Fatalf("err=%v cmds=%v", err, f.cmds)
	}
}

// Чужое монтирование поверх comp_off.conf (нашего файла нет) не трогаем.
func TestSyncNginxBodyTimeout_ForeignMountUntouched(t *testing.T) {
	for _, want := range []bool{true, false} {
		f := withNginxFake(t, true, false)
		if err := syncNginxBodyTimeout(want); err != nil || len(f.cmds) != 0 {
			t.Fatalf("want=%v err=%v cmds=%v", want, err, f.cmds)
		}
	}
}

// nginx -t отверг конфиг: снимаем монтирование, nginx не перечитываем.
func TestSyncNginxBodyTimeout_RollbackOnBadConfig(t *testing.T) {
	f := withNginxFake(t, false, false)
	f.failCmd = "nginx -t"
	if err := syncNginxBodyTimeout(true); err == nil {
		t.Fatal("expected error")
	}
	joined := strings.Join(f.cmds, "|")
	if !strings.Contains(joined, "umount "+nginxCompOffPath) || strings.Contains(joined, "reload") {
		t.Fatalf("cmds = %v", f.cmds)
	}
	if _, err := os.Stat(nginxBodyConfPath); !os.IsNotExist(err) {
		t.Fatal("our conf left behind")
	}
}

// Остановка сервера и сброс к заводским снимают правку; Shutdown демона
// (рестарт, обновление) — нет: иначе два reload nginx на каждый рестарт.
func TestService_StopAndFactoryResetReleaseNginxBodyTimeout(t *testing.T) {
	for name, op := range map[string]func(*Service) error{
		"stop":          func(s *Service) error { return s.Stop() },
		"factory reset": func(s *Service) error { return s.FactoryReset(t.Context()) },
	} {
		f := withNginxFake(t, true, true)
		if err := op(New(t.TempDir(), nil)); err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		if !strings.Contains(strings.Join(f.cmds, "|"), "umount") {
			t.Fatalf("%s: patch not released, cmds=%v", name, f.cmds)
		}
	}
	f := withNginxFake(t, true, true)
	_ = New(t.TempDir(), nil).Shutdown(t.Context())
	if len(f.cmds) != 0 {
		t.Fatalf("shutdown touched nginx: %v", f.cmds)
	}
}

// umount не удался: наш файл остаётся — иначе монтирование сочтётся чужим и
// повтор (с правильным PATH, после перезапуска) его уже не снимет.
func TestSyncNginxBodyTimeout_FailedUmountKeepsOwnership(t *testing.T) {
	f := withNginxFake(t, true, true)
	f.failCmd = "umount"
	if err := syncNginxBodyTimeout(false); err == nil {
		t.Fatal("expected error")
	}
	if _, err := os.Stat(nginxBodyConfPath); err != nil {
		t.Fatal("our conf removed before umount succeeded")
	}
	f.failCmd = ""
	f.cmds = nil
	if err := syncNginxBodyTimeout(false); err != nil || !strings.Contains(strings.Join(f.cmds, "|"), "umount") {
		t.Fatalf("retry did not release: err=%v cmds=%v", err, f.cmds)
	}
}

// Отказ правки виден в статусе сервера, а не только в stderr.
func TestService_NginxBodyTimeoutErrorInStatus(t *testing.T) {
	f := withNginxFake(t, true, true)
	f.failCmd = "umount"
	s := New(t.TempDir(), nil)
	s.mu.Lock()
	s.config.Enabled = true
	s.syncNginxBodyTimeoutLocked()
	s.mu.Unlock()
	if got := s.GetStatus().UnavailableReason; !strings.Contains(got, "nginx") {
		t.Fatalf("status reason = %q", got)
	}
}

// Выключение через UpdateConfig и откат транзакции гасят демон мимо
// syncDaemonLocked — правку надо снять и там.
func TestService_UpdateConfigDisabledReleasesNginxBodyTimeout(t *testing.T) {
	f := withNginxFake(t, true, true)
	s := New(t.TempDir(), nil)
	if err := s.UpdateConfig(Config{Enabled: false, PublicDomain: "vpn.example.keenetic.pro", PublicPort: 443}); err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(strings.Join(f.cmds, "|"), "umount") {
		t.Fatalf("cmds = %v", f.cmds)
	}
}
