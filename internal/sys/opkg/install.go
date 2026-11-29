package opkg

import (
	"context"
	"errors"
	"fmt"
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
)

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
	res, err := exec.RunWithOptions(ctx, bin, append([]string{"install"}, args...), exec.Options{Timeout: installTimeout})
	var out string
	if res != nil {
		out = strings.TrimSpace(strings.TrimSpace(res.Stdout) + "\n" + res.Stderr)
	}
	return out, err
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
