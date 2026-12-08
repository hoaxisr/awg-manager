package vlessserver

import (
	"fmt"
	"log"
	"os"
	"os/exec"
	"strings"
)

// Правка nginx роутера для stream-one/stream-up через KeenDNS (решение
// владельца 08.12). nginx прошивки рвёт запрос, если клиент 60 с не шлёт
// тело (client_body_timeout по умолчанию), а в stream-one/stream-up долгая
// закачка идёт как раз без отдачи от клиента. Ни RCI, ни клиент, ни наш
// сервер этот таймер не сдвигают (проба 08.12), поэтому поверх файла
// прошивки comp_off.conf (он подключается в location / каждой публикации)
// монтируется наша копия с одной добавленной строкой. Действует на все
// публикации роутера — цена принята владельцем. Монтирование живёт до
// перезагрузки; при старте демона syncDaemonLocked ставит его заново.
// Путь копии не comp_off.conf: тот снимает RemoveLegacyNginxTuning (#1274).
const nginxBodyTimeoutLine = "client_body_timeout 3600s;\n"

var (
	nginxCompOffPath  = "/etc/nginx/comp_off.conf"
	nginxBodyConfPath = "/opt/etc/awg-manager/nginx-body-timeout.conf"
	procMountsPath    = "/proc/mounts"
	runNginxBodyCmd   = func(args ...string) error {
		out, err := exec.Command(args[0], args[1:]...).CombinedOutput()
		if err != nil {
			return fmt.Errorf("%s: %w: %s", strings.Join(args, " "), err, strings.TrimSpace(string(out)))
		}
		return nil
	}
)

// wantNginxBodyTimeout: правка нужна, пока включённый сервер публикует хотя бы
// один включённый вход через nginx роутера (direct = KeenDNS) в режиме
// stream-one или stream-up.
func wantNginxBodyTimeout(cfg Config) bool {
	if !cfg.Enabled {
		return false
	}
	for _, ep := range SynthesizeEndpoints(cfg) {
		mode := strings.ToLower(strings.TrimSpace(ep.Mode))
		if ep.Enabled && ep.ConnectionWay == "direct" && (mode == "stream-one" || mode == "stream-up") {
			return true
		}
	}
	return false
}

func compOffMounted() bool {
	data, err := os.ReadFile(procMountsPath)
	if err != nil {
		return false
	}
	for line := range strings.SplitSeq(string(data), "\n") {
		if f := strings.Fields(line); len(f) > 1 && f[1] == nginxCompOffPath {
			return true
		}
	}
	return false
}

// syncNginxBodyTimeout приводит правку к want. Владение — по нашей копии:
// монтирование без неё чужое, его не трогаем.
func syncNginxBodyTimeout(want bool) error {
	mounted := compOffMounted()
	_, statErr := os.Stat(nginxBodyConfPath)
	ours := statErr == nil
	if mounted && !ours {
		return nil
	}
	if !want {
		if !ours {
			return nil
		}
		if !mounted {
			return os.Remove(nginxBodyConfPath)
		}
		// Файл — метка владения: удаляем только после umount, иначе неудачное
		// снятие оставит монтирование «чужим» до перезагрузки.
		if err := runNginxBodyCmd("umount", nginxCompOffPath); err != nil {
			return err
		}
		_ = os.Remove(nginxBodyConfPath)
		return runNginxBodyCmd("nginx", "-s", "reload")
	}
	if mounted {
		return nil
	}
	orig, err := os.ReadFile(nginxCompOffPath)
	if err != nil {
		return nil // нет nginx прошивки — править нечего
	}
	if len(orig) > 0 && orig[len(orig)-1] != '\n' {
		orig = append(orig, '\n')
	}
	if err := os.WriteFile(nginxBodyConfPath, append(orig, nginxBodyTimeoutLine...), 0o644); err != nil {
		return err
	}
	if err := runNginxBodyCmd("mount", "--bind", nginxBodyConfPath, nginxCompOffPath); err != nil {
		_ = os.Remove(nginxBodyConfPath)
		return err
	}
	if err := runNginxBodyCmd("nginx", "-t"); err != nil {
		_ = runNginxBodyCmd("umount", nginxCompOffPath)
		_ = os.Remove(nginxBodyConfPath)
		return err
	}
	return runNginxBodyCmd("nginx", "-s", "reload")
}

// syncNginxBodyTimeoutLocked: правка держится, только пока демон запущен.
// С testRuntimeHook (тесты сервиса) nginx не трогаем.
func (s *Service) syncNginxBodyTimeoutLocked() {
	if s.testRuntimeHook != nil {
		return
	}
	want := s.daemon != nil && s.daemon.IsRunning() && wantNginxBodyTimeout(s.config)
	s.nginxPatchErr = ""
	if err := syncNginxBodyTimeout(want); err != nil {
		s.nginxPatchErr = err.Error()
		log.Printf("vlessserver: nginx client_body_timeout: %v", err)
	}
}

// ReleaseNginxBodyTimeout снимает правку при удалении пакета (--cleanup).
func ReleaseNginxBodyTimeout() {
	if err := syncNginxBodyTimeout(false); err != nil {
		fmt.Fprintf(os.Stderr, "nginx body timeout cleanup: %v\n", err)
	}
}
