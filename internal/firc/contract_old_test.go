package firc

import (
	"context"
	"errors"
	"os"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/fircpkg/contract"
)

// Контракт включения и выключения на старом Operator: эталон, по которому
// сверяется ядро пакета firc.
func TestContract_OldOperator(t *testing.T) {
	contract.Run(t, func(t *testing.T) *contract.Harness {
		h := &onOffHost{engine: "sing-box"}
		op := newOnOffOperator(t, h)
		startupParks := 0
		return &contract.Harness{
			Enable:  func(ctx context.Context) error { return op.Enable(ctx) },
			Disable: func(ctx context.Context) error { return op.Disable(ctx) },
			Restart: func(ctx context.Context) error { return op.Restart(ctx) },
			// Ветка completeFircStartup (cmd/awg-manager/wiring_firc.go) для
			// выбранного AWGM Route; парковка там — parkSingboxForFirc, не StopEngine.
			Startup: func(ctx context.Context) error {
				if h.engine != "firc" {
					return nil
				}
				if op.ManuallyDisabled() {
					return op.Disable(ctx)
				}
				startupParks++
				return op.Start(ctx)
			},
			Engine:               func() string { return h.engine },
			DaemonRunning:        func() bool { return op.IsRunning(context.Background()) },
			Autostart:            func() bool { return !op.ManuallyDisabled() },
			SingboxParked:        func() int { return h.parks },
			SingboxStartupParked: func() int { return startupParks },
			SingboxReleased:      func() int { return h.releases },
			SetSingboxBusy:       func(busy bool) { h.busy = busy },
			FailStart:            func(err error) { h.startErr = err },
			// Внутренний Stop не ставит метку «выключено» — как падение демона.
			KillDaemon: func() {
				if err := op.Stop(context.Background()); err != nil {
					t.Fatalf("kill daemon: %v", err)
				}
			},
			Preset: func(engine string, autostart bool) {
				h.engine = engine
				if autostart {
					if err := os.Remove(op.disabledPath()); err != nil && !os.IsNotExist(err) {
						t.Fatal(err)
					}
				}
			},
			IsSingboxActive: func(err error) bool { return errors.Is(err, ErrSingboxActive) },
			IsNotSelected:   func(err error) bool { return errors.Is(err, ErrNotSelected) },
		}
	})
}
