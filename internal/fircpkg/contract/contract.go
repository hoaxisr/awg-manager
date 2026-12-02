// Package contract — поведение включения и выключения AWGM Route, общее для
// старого рантайма (internal/firc) и ядра пакета firc: запуск и стоп демона,
// взаимоисключение с sing-box, откат неудачного запуска, стартовая сверка.
package contract

import (
	"context"
	"errors"
	"testing"
)

// Harness — реализация под проверкой и её заглушки. Каждый подтест получает
// свежий Harness: движок sing-box, демон стоит, автостарта нет.
type Harness struct {
	Enable, Disable, Restart, Startup func(ctx context.Context) error

	Engine        func() string // "firc" | "sing-box"
	DaemonRunning func() bool
	Autostart     func() bool // метки «выключено» нет

	SingboxParked        func() int // сколько раз звали StopEngine (старая заглушка считает любой аргумент)
	SingboxStartupParked func() int // сколько раз выполнена стартовая парковка sing-box
	SingboxReleased      func() int

	SetSingboxBusy func(bool)
	FailStart      func(error) // запуск демона вернёт ошибку (в старом харнессе — и все последующие)
	KillDaemon     func()      // демон упал сам
	// Preset — состояние, оставленное до старта панели: выбранный движок и
	// автостарт; демон не запущен. Вызывается только на свежем Harness.
	Preset func(engine string, autostart bool)

	IsSingboxActive, IsNotSelected func(error) bool
}

// Run прогоняет контракт; mk строит свежий Harness на каждый подтест.
func Run(t *testing.T, mk func(t *testing.T) *Harness) {
	ctx := context.Background()
	boom := errors.New("contract: start failed")

	// wantState — движок, демон и автостарт после действия.
	wantState := func(t *testing.T, h *Harness, engine string, running, autostart bool) {
		t.Helper()
		if got := h.Engine(); got != engine {
			t.Errorf("Engine() = %q, want %q", got, engine)
		}
		if got := h.DaemonRunning(); got != running {
			t.Errorf("DaemonRunning() = %v, want %v", got, running)
		}
		if got := h.Autostart(); got != autostart {
			t.Errorf("Autostart() = %v, want %v", got, autostart)
		}
	}
	mustEnable := func(t *testing.T, h *Harness) {
		t.Helper()
		if err := h.Enable(ctx); err != nil {
			t.Fatalf("Enable: %v", err)
		}
	}

	t.Run("EnableRefusedWhileSingboxBusy", func(t *testing.T) {
		h := mk(t)
		h.SetSingboxBusy(true)
		if err := h.Enable(ctx); !h.IsSingboxActive(err) {
			t.Fatalf("Enable err = %v, want sing-box active", err)
		}
		wantState(t, h, "sing-box", false, false)
		if n := h.SingboxParked(); n != 0 {
			t.Errorf("SingboxParked() = %d, want 0", n)
		}
	})

	t.Run("EnableStartsParksCommits", func(t *testing.T) {
		h := mk(t)
		mustEnable(t, h)
		wantState(t, h, "firc", true, true)
		if n := h.SingboxParked(); n < 1 {
			t.Errorf("SingboxParked() = %d, want >= 1", n)
		}
	})

	t.Run("EnableFailureRollsBack", func(t *testing.T) {
		h := mk(t)
		h.FailStart(boom)
		if err := h.Enable(ctx); err == nil {
			t.Fatal("Enable: want error")
		}
		wantState(t, h, "sing-box", false, false)
		if n := h.SingboxReleased(); n != 1 {
			t.Errorf("SingboxReleased() = %d, want 1", n)
		}
	})

	t.Run("EnableFailureKeepsAlreadyEnabled", func(t *testing.T) {
		h := mk(t)
		mustEnable(t, h)
		h.KillDaemon()
		h.FailStart(boom)
		if err := h.Enable(ctx); err == nil {
			t.Fatal("Enable: want error")
		}
		if got := h.Engine(); got != "firc" {
			t.Errorf("Engine() = %q, want firc", got)
		}
	})

	t.Run("DisableStopsAndReleases", func(t *testing.T) {
		h := mk(t)
		mustEnable(t, h)
		if err := h.Disable(ctx); err != nil {
			t.Fatalf("Disable: %v", err)
		}
		wantState(t, h, "sing-box", false, false)
		if n := h.SingboxReleased(); n != 1 {
			t.Errorf("SingboxReleased() = %d, want 1", n)
		}
	})

	t.Run("DisableWhenNotEnabledLeavesSingbox", func(t *testing.T) {
		h := mk(t)
		if err := h.Disable(ctx); err != nil {
			t.Fatalf("Disable: %v", err)
		}
		if n := h.SingboxReleased(); n != 0 {
			t.Errorf("SingboxReleased() = %d, want 0", n)
		}
	})

	t.Run("CrashedDaemonStaysEnabled", func(t *testing.T) {
		h := mk(t)
		mustEnable(t, h)
		h.KillDaemon()
		if got := h.Engine(); got != "firc" {
			t.Errorf("after crash Engine() = %q, want firc", got)
		}
		mustEnable(t, h)
		wantState(t, h, "firc", true, true)
	})

	t.Run("RestartRefusedWhenNotEnabled", func(t *testing.T) {
		h := mk(t)
		if err := h.Restart(ctx); !h.IsNotSelected(err) {
			t.Fatalf("Restart err = %v, want not selected", err)
		}
	})

	t.Run("RestartRestartsEnabled", func(t *testing.T) {
		h := mk(t)
		mustEnable(t, h)
		h.KillDaemon()
		if err := h.Restart(ctx); err != nil {
			t.Fatalf("Restart: %v", err)
		}
		if !h.DaemonRunning() {
			t.Error("DaemonRunning() = false after restart")
		}
		if got := h.Engine(); got != "firc" {
			t.Errorf("Engine() = %q, want firc", got)
		}
	})

	t.Run("StartupEnabledParksAndStarts", func(t *testing.T) {
		h := mk(t)
		h.Preset("firc", true)
		if err := h.Startup(ctx); err != nil {
			t.Fatalf("Startup: %v", err)
		}
		if !h.DaemonRunning() {
			t.Error("DaemonRunning() = false after startup")
		}
		if n := h.SingboxStartupParked(); n < 1 {
			t.Errorf("SingboxStartupParked() = %d, want >= 1", n)
		}
	})

	t.Run("StartupEnabledButStoppedBecomesOff", func(t *testing.T) {
		h := mk(t)
		h.Preset("firc", false)
		if err := h.Startup(ctx); err != nil {
			t.Fatalf("Startup: %v", err)
		}
		if got := h.Engine(); got != "sing-box" {
			t.Errorf("Engine() = %q, want sing-box", got)
		}
		if h.DaemonRunning() {
			t.Error("DaemonRunning() = true, want stopped")
		}
	})

	t.Run("StartupOffLeavesDaemonAlone", func(t *testing.T) {
		h := mk(t)
		h.Preset("sing-box", false)
		if err := h.Startup(ctx); err != nil {
			t.Fatalf("Startup: %v", err)
		}
		if h.DaemonRunning() {
			t.Error("DaemonRunning() = true, want not started")
		}
		if n := h.SingboxStartupParked(); n != 0 {
			t.Errorf("SingboxStartupParked() = %d, want 0", n)
		}
		if n := h.SingboxParked(); n != 0 {
			t.Errorf("SingboxParked() = %d, want 0", n)
		}
	})
}
