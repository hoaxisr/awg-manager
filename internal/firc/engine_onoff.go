package firc

import (
	"context"
	"errors"
	"fmt"
	"strings"
	"time"
)

// rollbackTimeout — сколько даётся на откат неудачного включения.
const rollbackTimeout = 30 * time.Second

// ErrSingboxActive — sing-box работает: AWGM Route рядом с ним не запускается.
var ErrSingboxActive = errors.New("firc: sing-box is active")

// ErrNotSelected — действие требует включённого AWGM Route.
var ErrNotSelected = errors.New("firc: AWGM Route is not enabled")

// engineOnOff — хуки Enable/Disable, собранные и проверенные до первого действия.
func (o *Operator) engineOnOff(overrides []EngineSwitchHooks) (EngineSwitchHooks, error) {
	hooks := o.DefaultEngineHooks()
	for _, ov := range overrides {
		hooks = mergeEngineSwitchHooks(hooks, ov)
	}
	if hooks.GetCurrentEngine == nil || hooks.CommitSettings == nil || hooks.StopEngine == nil ||
		hooks.SingboxBusy == nil || hooks.ReleaseSingbox == nil {
		return hooks, errors.New("firc: engine hooks are not configured")
	}
	return hooks, nil
}

// acquireTransition исключает пробы и переключения uplink на время смены
// жизненного цикла. Берётся до mutationMu: тот же порядок у контроллера.
func acquireTransition(ctx context.Context, hooks EngineSwitchHooks) (EngineTransitionGuard, error) {
	if hooks.AcquireTransition == nil {
		return nil, nil
	}
	guard, err := hooks.AcquireTransition(ctx)
	if err == nil && guard == nil {
		err = errors.New("engine transition guard unavailable")
	}
	return guard, err
}

func currentEngine(ctx context.Context, hooks EngineSwitchHooks) (string, error) {
	raw, err := hooks.GetCurrentEngine(ctx)
	if err != nil {
		return "", fmt.Errorf("determine current routing engine: %w", err)
	}
	// Пустое значение — settings.json старше выбора движка.
	if strings.TrimSpace(raw) == "" {
		return "sing-box", nil
	}
	return normalizeCurrentEngineName(raw)
}

// Enable включает AWGM Route: снимает ручной запрет, запускает демон и включает
// автостарт. При работающем sing-box отказывает, ничего не меняя. Сбой после
// остановки sing-box откатывается в выключенное состояние.
func (o *Operator) Enable(ctx context.Context, overrides ...EngineSwitchHooks) error {
	hooks, err := o.engineOnOff(overrides)
	if err != nil {
		return err
	}
	guard, err := acquireTransition(ctx, hooks)
	if err != nil {
		return err
	}
	if guard != nil {
		defer guard.Release()
	}
	o.mutationMu.Lock()
	defer o.mutationMu.Unlock()

	if err := o.checkMutationAllowed(); err != nil {
		return err
	}
	if guard != nil {
		if err := guard.CheckTarget("firc"); err != nil {
			return err
		}
	}
	engine, err := currentEngine(ctx, hooks)
	if err != nil {
		return err
	}
	if engine != "firc" && hooks.SingboxBusy(ctx) {
		return ErrSingboxActive
	}

	// Уже включён (перезапуск упавшего демона): сбой его не выключает.
	wasEnabled := engine == "firc"
	err = func() error {
		// sing-box не работает, но от него могли остаться правила, ProxyN и
		// право на автозапуск — всё это снимается до старта.
		if err := hooks.StopEngine(ctx, "sing-box"); err != nil {
			return fmt.Errorf("park sing-box: %w", err)
		}
		if err := o.startAndSyncLocked(ctx); err != nil {
			return err
		}
		if err := hooks.CommitSettings(ctx, "firc"); err != nil {
			return fmt.Errorf("commit routing engine: %w", err)
		}
		return nil
	}()
	if err != nil && wasEnabled {
		return err
	}
	if err != nil {
		// Откат не должен зависеть от отменённого запроса.
		rbCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), rollbackTimeout)
		defer cancel()
		rbErr := o.disableLocked(rbCtx, hooks, true)
		if rbErr != nil {
			// Откат не доделан: оставляем AWGM Route включённым — тогда в панели
			// есть «Стоп», а sing-box не заблокирован без способа это снять.
			if cerr := hooks.CommitSettings(rbCtx, "firc"); cerr != nil {
				rbErr = errors.Join(rbErr, fmt.Errorf("commit routing engine: %w", cerr))
			}
			// Откат мог успеть отпустить sing-box — при включённом AWGM Route
			// он обязан оставаться заблокированным.
			if perr := hooks.StopEngine(rbCtx, "sing-box"); perr != nil {
				rbErr = errors.Join(rbErr, fmt.Errorf("park sing-box: %w", perr))
			}
		}
		return errors.Join(err, rbErr)
	}
	return nil
}

// Disable выключает AWGM Route: останавливает демон, снимает автостарт и
// отпускает sing-box, не запуская его. Политики uplink и состояние sing-box
// остановке не мешают.
func (o *Operator) Disable(ctx context.Context, overrides ...EngineSwitchHooks) error {
	hooks, err := o.engineOnOff(overrides)
	if err != nil {
		return err
	}
	guard, err := acquireTransition(ctx, hooks)
	if err != nil {
		return err
	}
	if guard != nil {
		defer guard.Release()
	}
	o.mutationMu.Lock()
	defer o.mutationMu.Unlock()

	engine, err := currentEngine(ctx, hooks)
	if err != nil {
		return err
	}
	return o.disableLocked(ctx, hooks, engine == "firc")
}

// Restart перезапускает демон включённого AWGM Route — работающий или упавший.
// Выбор проверяется под тем же локом, что и у Disable: опоздавший перезапуск не
// включает остановленное. Сбой AWGM Route не выключает.
func (o *Operator) Restart(ctx context.Context, overrides ...EngineSwitchHooks) error {
	hooks, err := o.engineOnOff(overrides)
	if err != nil {
		return err
	}
	guard, err := acquireTransition(ctx, hooks)
	if err != nil {
		return err
	}
	if guard != nil {
		defer guard.Release()
	}
	o.mutationMu.Lock()
	defer o.mutationMu.Unlock()

	if err := o.checkMutationAllowed(); err != nil {
		return err
	}
	engine, err := currentEngine(ctx, hooks)
	if err != nil {
		return err
	}
	if engine != "firc" {
		return ErrNotSelected
	}
	if err := hooks.StopEngine(ctx, "sing-box"); err != nil {
		return fmt.Errorf("park sing-box: %w", err)
	}
	if o.IsRunning(ctx) {
		if err := o.Stop(ctx); err != nil {
			return fmt.Errorf("stop fircd: %w", err)
		}
	}
	return o.startAndSyncLocked(ctx)
}

// disableLocked: release=false — выбран sing-box, и останавливается только
// лишний демон. Вызывать под mutationMu.
func (o *Operator) disableLocked(ctx context.Context, hooks EngineSwitchHooks, release bool) error {
	// При стороннем firc Stop снимает только свои правила: файлы и демон не наши.
	stop := o.stopByUserLocked
	if o.foreignPresent() {
		stop = o.Stop
	}
	if err := stop(ctx); err != nil {
		return err
	}
	o.CleanupPoolRejectBarrier(ctx)
	if !release {
		return nil
	}
	if err := hooks.ReleaseSingbox(ctx); err != nil {
		return fmt.Errorf("release sing-box: %w", err)
	}
	if err := hooks.CommitSettings(ctx, "sing-box"); err != nil {
		return fmt.Errorf("commit routing engine: %w", err)
	}
	return nil
}

// startAndSyncLocked запускает демон по явному намерению пользователя и приводит
// его туннели, группы и netfilter к файлам. Вызывать под mutationMu.
func (o *Operator) startAndSyncLocked(ctx context.Context) error {
	if _, err := o.startRuntimeAuthorized(ctx, true); err != nil {
		return err
	}
	tunnels, err := o.LoadTunnelsFile()
	if err != nil {
		return fmt.Errorf("load firc tunnels.yaml: %w", err)
	}
	if len(tunnels) > 0 {
		if _, err := o.SyncTunnels(ctx, tunnels, true); err != nil {
			return fmt.Errorf("firc tunnel sync failed: %w", err)
		}
	}
	groups, err := o.LoadGroupsFile()
	if err != nil {
		return fmt.Errorf("load firc groups.yaml: %w", err)
	}
	if len(groups) > 0 {
		if _, err := o.SyncGroups(ctx, groups); err != nil {
			return fmt.Errorf("firc group sync failed: %w", err)
		}
	}
	if err := o.ReconcileExtNetfilterStrict(ctx, o.LoadExtConfig(), groups); err != nil {
		return fmt.Errorf("firc ext netfilter reconciliation failed: %w", err)
	}
	return nil
}
