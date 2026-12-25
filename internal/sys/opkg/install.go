package opkg

import (
	"context"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"regexp"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/sys/exec"
)

// Установки, которые панель запускает сама: сначала Update, потом Install.
// Зависимости opkg качает по локальному списку, а у старого списка файл на
// сервере уже заменён новой версией (F933). Провал Update установку не отменяет
// (без сети зависимости могут уже стоять) и нужен только в ошибке упавшего
// Install.

const (
	updateTimeout  = time.Minute
	installTimeout = 3 * time.Minute
	// maxUpdateErr — сколько stderr от update (по строке на фид) уходит в ошибку.
	maxUpdateErr = 512
	// interruptGrace — сколько opkg после SIGINT может писать базу до SIGKILL.
	interruptGrace = time.Minute
)

// ErrNoChecksum — в списке пакетов репозитория нет контрольной суммы.
var ErrNoChecksum = errors.New("в списке пакетов репозитория нет контрольной суммы — пакет не скачан и не установлен")

// Update — `opkg update`.
func Update(ctx context.Context, bin string) error {
	res, err := exec.RunWithOptions(ctx, bin, []string{"update"}, exec.Options{Timeout: updateTimeout})
	if err == nil {
		return nil
	}
	var msg string
	if res != nil {
		msg = strings.TrimSpace(res.Stderr)
	}
	if len(msg) > maxUpdateErr {
		msg = strings.ToValidUTF8(msg[:maxUpdateErr], "")
	}
	return fmt.Errorf("opkg update: %w: %s", err, msg)
}

// Install — `opkg install <args>`. Весь вывод opkg — в первом значении, в
// ошибке его нет.
func Install(ctx context.Context, bin string, args ...string) (string, error) {
	return runOut(ctx, bin, "", append([]string{"install"}, args...)...)
}

// InstallFresh — Update и Install одним вызовом.
func InstallFresh(ctx context.Context, bin string, args ...string) (string, error) {
	updErr := Update(ctx, bin)
	out, err := Install(ctx, bin, args...)
	if err != nil {
		err = errors.Join(err, updErr)
	}
	return out, err
}

// Remove — `opkg remove <name>`. Вывод — как у Install.
func Remove(ctx context.Context, bin, name string) (string, error) {
	return runOut(ctx, bin, "", "remove", name)
}

// Download — `opkg download <name>` в каталог dir (opkg кладёт файл в текущий
// каталог); отдаёт путь скачанного .ipk. Прежние <name>_*.ipk в dir убираются
// до загрузки, чтобы найденный файл был именно скачанным.
func Download(ctx context.Context, bin, name, dir string) (string, error) {
	pattern := filepath.Join(dir, name+"_*.ipk")
	if err := os.MkdirAll(dir, 0o755); err != nil {
		return "", err
	}
	if err := removeGlob(pattern); err != nil {
		return "", err
	}
	out, err := runOut(ctx, bin, dir, "download", name)
	if err != nil {
		return "", fmt.Errorf("opkg download %s: %w: %.512s", name, err, out)
	}
	got, err := filepath.Glob(pattern)
	if err != nil {
		return "", err
	}
	// Без пакета в фидах opkg выходит с 0, причина — только в выводе.
	if len(got) != 1 {
		return "", fmt.Errorf("opkg download %s: в %s %d файлов %s_*.ipk, ждали один: %.512s", name, dir, len(got), name, out)
	}
	return got[0], nil
}

func removeGlob(pattern string) error {
	old, err := filepath.Glob(pattern)
	if err != nil {
		return err
	}
	for _, p := range old {
		if err := os.Remove(p); err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
	}
	return nil
}

// runOpkg — единственный запуск команд, меняющих установленные пакеты. Базу
// состояния opkg пишет один раз, в конце, а по SIGINT дописывает её и выходит
// (openwrt/opkg-lede, libopkg/opkg_cmd.c: sigint_handler). Снятый сразу SIGKILL
// оставил бы файлы уже поставленных пакетов без записи в базе, и следующая
// установка отказывала бы «file is already provided by <no package>». По той же
// причине opkg не должен зависеть от жизни панели: её останавливают и посреди
// установки, в том числе сам opkg, обновляя пакет панели (prerm).
func runOpkg(ctx context.Context, bin, dir string, timeout time.Duration, args []string) (*exec.Result, error) {
	opts := exec.Options{Timeout: timeout, Dir: dir}
	switch args[0] {
	case "install", "remove", "upgrade":
		opts.InterruptGrace = interruptGrace
		opts.SurviveParent = true
	}
	return exec.RunWithOptions(ctx, bin, args, opts)
}

func runOut(ctx context.Context, bin, dir string, args ...string) (string, error) {
	res, err := runOpkg(ctx, bin, dir, installTimeout, args)
	var out string
	if res != nil {
		out = strings.TrimSpace(strings.TrimSpace(res.Stdout) + "\n" + res.Stderr)
	}
	if err == nil {
		err = keptOldVersion(args[0], out)
	}
	return out, err
}

var missingDependency = regexp.MustCompile(`cannot find dependency (\S+) for (\S+)`)

// keptOldVersion — opkg не нашёл зависимость новой версии, оставил прежнюю
// («Package X (версия) installed in root is up to date») и вышел с 0. cmd —
// команда opkg: кроме install и upgrade, судить не о чем.
func keptOldVersion(cmd, out string) error {
	if cmd != "install" && cmd != "upgrade" {
		return nil
	}
	for _, m := range missingDependency.FindAllStringSubmatch(out, -1) {
		if strings.Contains(out, "Package "+m[2]+" (") {
			return fmt.Errorf("пакет %s остался прежней версии: в репозиториях нет зависимости %s", m[2], m[1])
		}
	}
	return nil
}
