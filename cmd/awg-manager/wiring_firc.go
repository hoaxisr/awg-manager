package main

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

func (a *app) routerLifecycle() routerExternalEngineLifecycle {
	if a.routerCoord != nil {
		return a.routerCoord
	}
	if a.routerSvc != nil {
		return a.routerSvc
	}
	return nil
}

// isFircEngineActive reports whether firc is configured as the active routing engine.
func (a *app) isFircEngineActive() bool {
	if a.settingsStore != nil {
		if s, err := a.settingsStore.Get(); err == nil && s != nil {
			if s.SingboxRouter.RoutingEngine == "firc" {
				return true
			}
		}
	}
	return false
}

// suppressAndStopSingbox serializes engine suppression with any in-flight
// orchestrator Reload() cold-start/restart, then ensures sing-box is stopped.
func (a *app) suppressAndStopSingbox(verifyTimeout time.Duration) error {
	stopFn := func() error {
		if a.singboxOp == nil {
			return nil
		}
		if running, _ := a.singboxOp.IsRunning(); running {
			if err := a.singboxOp.Stop(); err != nil {
				return fmt.Errorf("stop sing-box: %w", err)
			}
		}
		if verifyTimeout > 0 {
			deadline := time.Now().Add(verifyTimeout)
			for {
				running, _ := a.singboxOp.IsRunning()
				if !running {
					break
				}
				if time.Now().After(deadline) {
					return errors.New("sing-box is still running after Stop")
				}
				time.Sleep(25 * time.Millisecond)
			}
		}
		return nil
	}
	if a.sbOrch != nil {
		return a.sbOrch.SuppressAndStop(stopFn)
	}
	return stopFn()
}

// buildProductionEngineSwitchHooks — связь ядра пакета firc с sing-box и
// настройками панели.
func (a *app) buildProductionEngineSwitchHooks() fircpkg.Hooks {
	getCurrent := func(_ context.Context) (string, error) {
		if a.settingsStore == nil {
			return "", errors.New("settings store is not initialized")
		}
		s, err := a.settingsStore.Get()
		if err != nil || s == nil {
			return "", fmt.Errorf("read current settings: %w", err)
		}
		eng := strings.TrimSpace(s.SingboxRouter.RoutingEngine)
		if eng == "" {
			eng = "sing-box"
		}
		return eng, nil
	}

	parkSingboxSlotsFallback := func() {
		if a.sbOrch != nil {
			_ = a.sbOrch.SetEnabledSilent(router.RouterSlotForMode("tproxy"), false)
			_ = a.sbOrch.SetEnabledSilent(router.OtherRouterSlot("tproxy"), false)
			_ = a.sbOrch.SetEnabledSilent(orchestrator.SlotQoSRoutes, false)
		}
	}

	stopEngine := func(ctx context.Context, engine string) error {
		switch engine {
		case "sing-box":
			if a.sbOrch != nil {
				releaseHold := a.sbOrch.HoldReloads()
				defer func() {
					a.sbOrch.CancelPendingReload()
					releaseHold()
				}()
			}
			prevByEngine := false
			if a.singboxOp != nil {
				prevByEngine = a.singboxOp.IsStoppedByEngine()
				if err := a.singboxOp.SetStoppedByEngine(true); err != nil {
					return fmt.Errorf("persist singboxStoppedByEngine: %w", err)
				}
			}
			if rl := a.routerLifecycle(); rl != nil {
				if err := rl.ParkForExternalEngine(ctx); err != nil {
					if a.singboxOp != nil {
						_ = a.singboxOp.SetStoppedByEngine(prevByEngine)
					}
					return fmt.Errorf("park sing-box router: %w", err)
				}
			} else {
				parkSingboxSlotsFallback()
			}
			if a.singboxOp != nil {
				if err := a.singboxOp.ParkOwnedNDMSProxies(ctx); err != nil {
					if err2 := a.singboxOp.SetStoppedByEngine(prevByEngine); err2 != nil {
						return fmt.Errorf("park sing-box NDMS proxies (%w) + restore flag (%v)", err, err2)
					}
					return fmt.Errorf("park sing-box NDMS proxies: %w", err)
				}
			}
			if a.sbOrch != nil {
				a.sbOrch.CancelPendingReload()
			}
			if err := a.suppressAndStopSingbox(2 * time.Second); err != nil {
				return err
			}
			return nil

		default:
			return fmt.Errorf("unsupported non-firc engine %q for StopEngine", engine)
		}
	}

	commitSettings := func(_ context.Context, targetEngine string) error {
		if a.settingsStore == nil {
			return errors.New("settings store is not initialized")
		}
		return a.settingsStore.Update(func(s *storage.Settings) error {
			s.FircChoiceRevision++
			s.FircAdoptionID = ""
			s.SingboxRouter.RoutingEngine = targetEngine
			return nil
		})
	}

	return fircpkg.Hooks{
		GetCurrentEngine: getCurrent,
		CommitSettings:   commitSettings,
		ChoiceRevision: func() (uint64, error) {
			s, err := a.settingsStore.Get()
			if err != nil {
				return 0, err
			}
			return s.FircChoiceRevision, nil
		},
		CommitChoice: func(_ context.Context, id string, revision uint64, expectedEngine string) error {
			if a.settingsStore == nil {
				return errors.New("settings store is not initialized")
			}
			return a.settingsStore.Update(func(s *storage.Settings) error {
				engine, err := fircpkg.NormalizeEngine(s.SingboxRouter.RoutingEngine)
				// A legacy mihomo choice can be adopted just like at startup,
				// but only if both the engine and its revision are unchanged.
				if err != nil || s.FircChoiceRevision != revision || engine != expectedEngine || engine == "firc" {
					return errors.New("routing engine changed")
				}
				s.SingboxRouter.RoutingEngine = "firc"
				s.FircChoiceRevision++
				s.FircAdoptionID = id
				return nil
			})
		},
		OwnsAdoption: func(id string) bool {
			if a.settingsStore == nil {
				return false
			}
			s, e := a.settingsStore.Get()
			return e == nil && s.SingboxRouter.RoutingEngine == "firc" && s.FircAdoptionID == id
		},
		StopEngine:     stopEngine,
		SingboxBusy:    a.singboxBusy,
		ReleaseSingbox: a.releaseSingbox,
		ParkForStartup: func(context.Context) error {
			return a.parkSingboxForFirc()
		},
	}
}

func (a *app) syncSingboxAuxiliarySlots(ctx context.Context) error {
	if a.singboxOp == nil {
		return nil
	}
	a.singboxOp.EnsureConfigDirInitialized()
	if a.dnsRewriteSvc != nil {
		_ = a.dnsRewriteSvc.Resync()
	}
	if a.routerSvc != nil {
		a.routerSvc.SyncKeenDNSPreset(ctx)
	}
	if a.sbOrch != nil {
		return a.sbOrch.Bootstrap()
	}
	return nil
}

// singboxWantsToRun — у sing-box есть работа: включённые слоты или включённая
// маршрутизация (её слоты при AWGM Route запаркованы и в первое не входят).
func (a *app) singboxWantsToRun() bool {
	if a.sbOrch != nil && a.sbOrch.HasActiveWork() {
		return true
	}
	if a.settingsStore == nil {
		return false
	}
	st, err := a.settingsStore.Get()
	return err == nil && st != nil && st.SingboxRouter.Enabled
}

// singboxBusy — sing-box работает или запустится сам: пока это так, AWGM Route
// не запускается.
func (a *app) singboxBusy(_ context.Context) bool {
	if a.singboxOp == nil {
		return false
	}
	if running, _ := a.singboxOp.IsRunning(); running {
		return true
	}
	return a.singboxOp.IsPresent() && !a.singboxOp.IsManuallyStopped() && a.singboxWantsToRun()
}

// releaseSingbox отпускает sing-box после выключения AWGM Route. Сам он не
// стартует: настроенная работа ставится на ручную паузу, работающий (прежний
// standby) останавливается, запуск — за пользователем. Пауза пишется до снятия
// блокировки, иначе в зазоре успел бы сработать сторож.
func (a *app) releaseSingbox(_ context.Context) error {
	if a.singboxOp == nil {
		return nil
	}
	running, _ := a.singboxOp.IsRunning()
	if running || a.singboxWantsToRun() {
		if err := a.singboxOp.SetManuallyStopped(true); err != nil {
			return err
		}
	}
	if running {
		if err := a.suppressAndStopSingbox(2 * time.Second); err != nil {
			return err
		}
	}
	if err := a.singboxOp.SetStoppedByEngine(false); err != nil {
		return err
	}
	a.singboxOp.SetProxiesParked(false)
	return nil
}

// parkSingboxForFirc на старте с выбранным AWGM Route блокирует запуск
// sing-box, снимает его маршрутизацию и ProxyN и останавливает процесс.
func (a *app) parkSingboxForFirc() error {
	var failure error
	if a.singboxOp != nil {
		if err := a.singboxOp.SetStoppedByEngine(true); err != nil {
			failure = errors.Join(failure, err)
			if a.bootLog != nil {
				a.bootLog.Warn("firc-startup", "hold-singbox", err.Error())
			}
		}
		a.singboxOp.SetProxiesParked(true)
		parkCtx, parkCancel := context.WithTimeout(context.Background(), 10*time.Second)
		if err := a.singboxOp.ParkOwnedNDMSProxies(parkCtx); err != nil {
			failure = errors.Join(failure, err)
			if a.bootLog != nil {
				a.bootLog.Warn("firc-startup", "park-proxies", err.Error())
			}
		}
		parkCancel()
	}
	var releaseHold func()
	if a.sbOrch != nil {
		releaseHold = a.sbOrch.HoldReloads()
	}
	if rl := a.routerLifecycle(); rl != nil {
		parkCtx, parkCancel := context.WithTimeout(context.Background(), 15*time.Second)
		if err := rl.ParkForExternalEngine(parkCtx); err != nil {
			failure = errors.Join(failure, err)
			if a.bootLog != nil {
				a.bootLog.Warn("firc-startup", "park-router", err.Error())
			}
		}
		parkCancel()
	}
	if a.sbOrch != nil {
		a.sbOrch.CancelPendingReload()
		releaseHold()
	}
	if a.singboxOp != nil {
		if err := a.suppressAndStopSingbox(0); err != nil {
			failure = errors.Join(failure, err)
			if a.bootLog != nil {
				a.bootLog.Warn("firc-startup", "stop-singbox", err.Error())
			}
		}
	}
	return failure
}
