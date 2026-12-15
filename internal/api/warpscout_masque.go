package api

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/deviceproxy"
	"github.com/hoaxisr/awg-manager/internal/downloader"
	"github.com/hoaxisr/awg-manager/internal/ndms"
	ndmscommand "github.com/hoaxisr/awg-manager/internal/ndms/command"
	ndmsquery "github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/netdev"
	"github.com/hoaxisr/awg-manager/internal/opkgtun"
	"github.com/hoaxisr/awg-manager/internal/sys/exec"
	"github.com/hoaxisr/awg-manager/internal/sys/osdetect"
	"github.com/hoaxisr/awg-manager/internal/warpscout"
)

// WarpMasqueRuntime связывает управляемые MASQUE OpkgTun-туннели с пулом OpkgTun и NDMS RCI.
type WarpMasqueRuntime struct {
	pool     *opkgtun.Pool
	commands *ndmscommand.Commands
	queries  *ndmsquery.Queries
	isOS5Fn  func() bool
	ipRunner func(ctx context.Context, bin string, args ...string) error
}

// NewWarpMasqueRuntime создаёт адаптер OpkgTun + NDMS для WARP MASQUE.
func NewWarpMasqueRuntime(pool *opkgtun.Pool, cmds *ndmscommand.Commands, queries *ndmsquery.Queries) *WarpMasqueRuntime {
	return &WarpMasqueRuntime{
		pool:     pool,
		commands: cmds,
		queries:  queries,
		isOS5Fn:  osdetect.Is5,
		ipRunner: func(ctx context.Context, bin string, args ...string) error {
			res, err := exec.Run(ctx, bin, args...)
			if err != nil {
				return exec.FormatError(res, err)
			}
			return nil
		},
	}
}

func (r *WarpMasqueRuntime) ndmsSupported() bool {
	if r == nil {
		return false
	}
	os5 := r.isOS5Fn == nil || r.isOS5Fn()
	return os5 && r.commands != nil && r.commands.Interfaces != nil && r.queries != nil && r.queries.Interfaces != nil
}

func (r *WarpMasqueRuntime) Supported() bool {
	return r.ndmsSupported() && r.pool != nil
}

func (r *WarpMasqueRuntime) ReserveIndex(ctx context.Context, id, name string) (int, func(), error) {
	if r.pool == nil {
		return 0, func() {}, errors.New("пул OpkgTun не настроен")
	}
	res, err := r.pool.Reserve(ctx, opkgtun.Want(opkgtun.MasqueHolder(id, name)))
	if err != nil {
		return 0, func() {}, err
	}
	nums := res.Numbers()
	if len(nums) == 0 {
		res.Close()
		return 0, func() {}, errors.New("пул OpkgTun не выдал номер")
	}
	return nums[0], res.Close, nil
}

func masqueRecordOwned(rec *ndms.Interface, desc, prevDesc string) bool {
	if rec == nil {
		return false
	}
	if desc != "" && rec.Description == desc {
		return true
	}
	if prevDesc != "" && rec.Description == prevDesc {
		return true
	}
	return false
}

// masqueRCBlockHas проверяет наличие директивы в блоке `interface <ndmsName>` running-config.
// Если exact == true, совпадение строгое; иначе допускаются аргументы после пробела (например `ip global 32767`).
func masqueRCBlockHas(lines []string, ndmsName, directive string, exact bool) bool {
	inBlock := false
	for _, line := range lines {
		trimmed := strings.TrimSpace(line)
		if trimmed == "" {
			continue
		}
		if line == trimmed {
			f := strings.Fields(trimmed)
			inBlock = len(f) == 2 && f[0] == "interface" && f[1] == ndmsName
			continue
		}
		if !inBlock {
			continue
		}
		if trimmed == directive || (!exact && strings.HasPrefix(trimmed, directive+" ")) {
			return true
		}
	}
	return false
}

func masqueRCDefaultRoutePresent(lines []string, ndmsName string) bool {
	for _, line := range lines {
		f := strings.Fields(line)
		if len(f) >= 4 && f[0] == "ip" && f[1] == "route" && f[2] == "default" && f[3] == ndmsName {
			return true
		}
	}
	return false
}

type masqueNDMSState struct {
	knownGlobal bool
	hasGlobal   bool
	hasAddress  bool
	hasMTU      bool
	isUp        bool
	knownDefRt  bool
	hasDefRoute bool
}

func parseMasqueNDMSRunningConfig(lines []string, ndmsName string, rec *ndms.Interface, addrV4 string, mtu int) masqueNDMSState {
	isUp := masqueRCBlockHas(lines, ndmsName, "up", true)
	if rec != nil && rec.ConfLayer != "" {
		// InterfaceDown обновляет кэш Interfaces синхронно (ConfLayer="disabled"),
		// а RunningConfig инвалидируется асинхронным хуком NDMS.
		isUp = isUp && rec.ConfLayer == "running"
	}
	return masqueNDMSState{
		knownGlobal: true,
		hasGlobal:   masqueRCBlockHas(lines, ndmsName, "ip global", false),
		hasAddress:  addrV4 == "" || masqueRCBlockHas(lines, ndmsName, "ip address "+addrV4+" 255.255.255.255", true),
		hasMTU:      masqueRCBlockHas(lines, ndmsName, fmt.Sprintf("ip mtu %d", mtu), true) && masqueRCBlockHas(lines, ndmsName, "ip tcp adjust-mss pmtu", true),
		isUp:        isUp,
		knownDefRt:  true,
		hasDefRoute: masqueRCDefaultRoutePresent(lines, ndmsName),
	}
}

func masqueRCDivergesFromLive(st masqueNDMSState, rec *ndms.Interface, addrV4 string, mtu int) bool {
	if rec == nil {
		return false
	}
	if st.hasGlobal != rec.Global {
		return true
	}
	if addrV4 != "" {
		liveAddr := rec.Address == addrV4 && (rec.Mask == "" || rec.Mask == "255.255.255.255")
		if st.hasAddress != liveAddr {
			return true
		}
	}
	if rec.MTU > 0 && st.hasMTU != (rec.MTU == mtu) {
		return true
	}
	if rec.ConfLayer != "" && st.isUp != (rec.ConfLayer == "running") {
		return true
	}
	return false
}

func (r *WarpMasqueRuntime) inspectNDMSState(ctx context.Context, ndmsName string, rec *ndms.Interface, addrV4 string, mtu int, forceFreshRC bool) masqueNDMSState {
	if r.queries != nil && r.queries.RunningConfig != nil {
		var (
			lines []string
			err   error
		)
		if forceFreshRC {
			lines, err = r.queries.RunningConfig.Fetch(ctx)
		} else {
			lines, err = r.queries.RunningConfig.Lines(ctx)
		}
		if err == nil && len(lines) > 0 {
			st := parseMasqueNDMSRunningConfig(lines, ndmsName, rec, addrV4, mtu)
			if !forceFreshRC && masqueRCDivergesFromLive(st, rec, addrV4, mtu) {
				// Живой Confirm разошёлся с кэшем RunningConfig (например, внешняя правка в веб-UI Keenetic) —
				// перечитываем свежий running-config перед решением о мутациях.
				if fresh, ferr := r.queries.RunningConfig.Fetch(ctx); ferr == nil && len(fresh) > 0 {
					st = parseMasqueNDMSRunningConfig(fresh, ndmsName, rec, addrV4, mtu)
				}
			}
			return st
		}
	}
	st := masqueNDMSState{}
	if rec != nil {
		st.knownGlobal = true
		st.hasGlobal = rec.Global
		st.hasAddress = addrV4 == "" || (rec.Address == addrV4 && (rec.Mask == "" || rec.Mask == "255.255.255.255"))
		st.hasMTU = rec.MTU == mtu
		st.isUp = rec.ConfLayer == "running"
	}
	return st
}

// EnsureNDMS гарантирует существование записи OpkgTunN ДО запуска usque nativetun (F569).
func (r *WarpMasqueRuntime) EnsureNDMS(ctx context.Context, ndmsName, ifaceName, desc, prevDesc string) error {
	if !r.ndmsSupported() {
		return errors.New("MASQUE OpkgTun поддерживается только на Keenetic OS 5+")
	}
	conf, rec, ok, err := r.queries.Interfaces.Confirm(ctx, ndmsName)
	if err != nil {
		return fmt.Errorf("чтение %s из NDMS: %w", ndmsName, err)
	}
	if !ok {
		free, err := netdev.Absent(ifaceName)
		if err != nil {
			return fmt.Errorf("устройство %s уже существует без записи %s: %w", ifaceName, ndmsName, err)
		}
		if _, err := r.commands.Interfaces.CreateOpkgTun(ctx, ndmsName, desc, free); err != nil {
			return fmt.Errorf("создание %s в NDMS: %w", ndmsName, err)
		}
		return nil
	}
	if !masqueRecordOwned(rec, desc, prevDesc) {
		return fmt.Errorf("запись %s в NDMS занята сторонним интерфейсом («%s»)", ndmsName, rec.Description)
	}
	if desc != "" && rec.Description != desc {
		if err := r.commands.Interfaces.SetDescription(ctx, conf, desc); err != nil {
			return fmt.Errorf("обновление описания %s: %w", ndmsName, err)
		}
	}
	return nil
}

// ApplyKernelIface применяет IPv4-адрес, MTU и флаг UP непосредственно на интерфейс ядра
// без обращений к NDMS RCI и без сохранения startup-config (используется при рестартах usque).
func (r *WarpMasqueRuntime) ApplyKernelIface(ctx context.Context, ifaceName, addrV4 string, mtu int) error {
	if r == nil || r.ipRunner == nil || strings.TrimSpace(ifaceName) == "" {
		return nil
	}
	if mtu <= 0 {
		mtu = warpscout.DefaultMTU
	}
	addrV4 = strings.TrimSpace(addrV4)
	if addrV4 != "" {
		if err := r.ipRunner(ctx, "/opt/sbin/ip", "address", "replace", "dev", ifaceName, addrV4+"/32"); err != nil {
			return fmt.Errorf("ip address replace %s: %w", ifaceName, err)
		}
	}
	if err := r.ipRunner(ctx, "/opt/sbin/ip", "link", "set", "dev", ifaceName, "mtu", fmt.Sprintf("%d", mtu), "up"); err != nil {
		return fmt.Errorf("ip link set up %s: %w", ifaceName, err)
	}
	return nil
}

// ConfigureNDMS сверяет настройки OpkgTunN в running-config NDMS и применяет только
// расходящиеся параметры (чтобы не вызывать лишних сохранений конфигурации),
// а также поднимает адрес/MTU на интерфейсе ядра. При defaultRoute=true выставляет
// ip global и ip route default OpkgTunN (для политик доступа и каскадов connect via).
func (r *WarpMasqueRuntime) ConfigureNDMS(ctx context.Context, ndmsName, ifaceName, addrV4 string, mtu int, defaultRoute bool) error {
	if !r.ndmsSupported() {
		return errors.New("MASQUE OpkgTun недоступен")
	}
	conf, rec, ok, err := r.queries.Interfaces.Confirm(ctx, ndmsName)
	if err != nil {
		return fmt.Errorf("чтение %s из NDMS: %w", ndmsName, err)
	}
	if !ok {
		return fmt.Errorf("запись %s не найдена в NDMS", ndmsName)
	}
	if mtu <= 0 {
		mtu = warpscout.DefaultMTU
	}
	addrV4 = strings.TrimSpace(addrV4)
	cur := r.inspectNDMSState(ctx, ndmsName, rec, addrV4, mtu, false)

	if defaultRoute {
		if !cur.hasGlobal {
			if err := r.commands.Interfaces.SetIPGlobal(ctx, conf); err != nil {
				return err
			}
		}
	} else {
		// Сначала снимаем ip route default, затем ip global (симметрично SetDefaultRouteNDMS / DeleteNDMS),
		// чтобы при ошибке промежуточного шага не оставлять висячий маршрут по умолчанию.
		if r.commands.Routes != nil && (cur.hasDefRoute || (!cur.knownDefRt && cur.hasGlobal)) {
			if err := r.commands.Routes.RemoveDefaultRoute(ctx, conf); err != nil {
				return fmt.Errorf("снятие маршрута по умолчанию %s: %w", ndmsName, err)
			}
		}
		if cur.knownGlobal && cur.hasGlobal {
			if err := r.commands.Interfaces.ClearIPGlobal(ctx, conf); err != nil {
				return err
			}
		}
	}
	if addrV4 != "" && !cur.hasAddress {
		if err := r.commands.Interfaces.SetAddress(ctx, conf, addrV4, "255.255.255.255"); err != nil {
			return err
		}
	}
	if !cur.hasMTU {
		if err := r.commands.Interfaces.SetMTU(ctx, conf, mtu); err != nil {
			return err
		}
	}
	if !cur.isUp {
		if err := r.commands.Interfaces.InterfaceUp(ctx, conf); err != nil {
			return err
		}
	}
	if err := r.ApplyKernelIface(ctx, ifaceName, addrV4, mtu); err != nil {
		return err
	}
	if defaultRoute && r.commands.Routes != nil && (!cur.knownDefRt || !cur.hasDefRoute) {
		if err := r.commands.Routes.SetDefaultRoute(ctx, conf); err != nil {
			return fmt.Errorf("установка маршрута по умолчанию %s: %w", ndmsName, err)
		}
	}
	return nil
}

// SetDefaultRouteNDMS включает или выключает ip global и ip route default на OpkgTunN.
func (r *WarpMasqueRuntime) SetDefaultRouteNDMS(ctx context.Context, ndmsName, desc, prevDesc string, enabled bool) error {
	if !r.ndmsSupported() {
		return nil
	}
	conf, rec, ok, err := r.queries.Interfaces.Confirm(ctx, ndmsName)
	if err != nil {
		return fmt.Errorf("чтение %s из NDMS: %w", ndmsName, err)
	}
	if !ok {
		return nil
	}
	if !masqueRecordOwned(rec, desc, prevDesc) {
		return fmt.Errorf("запись %s принадлежит другому интерфейсу («%s»)", ndmsName, rec.Description)
	}
	cur := r.inspectNDMSState(ctx, ndmsName, rec, "", warpscout.DefaultMTU, true)
	if enabled {
		setGlobal := false
		if !cur.hasGlobal {
			if err := r.commands.Interfaces.SetIPGlobal(ctx, conf); err != nil {
				return err
			}
			setGlobal = true
		}
		if r.commands.Routes != nil && (!cur.knownDefRt || !cur.hasDefRoute) {
			if err := r.commands.Routes.SetDefaultRoute(ctx, conf); err != nil {
				if setGlobal {
					undoCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 15*time.Second)
					_ = r.commands.Interfaces.ClearIPGlobal(undoCtx, conf)
					cancel()
				}
				return fmt.Errorf("установка маршрута по умолчанию %s: %w", ndmsName, err)
			}
		}
		return nil
	}
	removedRoute := false
	if r.commands.Routes != nil && (!cur.knownDefRt || cur.hasDefRoute) {
		if err := r.commands.Routes.RemoveDefaultRoute(ctx, conf); err != nil {
			return fmt.Errorf("снятие маршрута по умолчанию %s: %w", ndmsName, err)
		}
		removedRoute = true
	}
	if !cur.knownGlobal || cur.hasGlobal {
		if err := r.commands.Interfaces.ClearIPGlobal(ctx, conf); err != nil {
			if removedRoute {
				undoCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), 15*time.Second)
				_ = r.commands.Routes.SetDefaultRoute(undoCtx, conf)
				cancel()
			}
			return err
		}
	}
	return nil
}

func (r *WarpMasqueRuntime) DownNDMS(ctx context.Context, ndmsName, desc, prevDesc string) error {
	if !r.ndmsSupported() {
		return nil
	}
	conf, rec, ok, err := r.queries.Interfaces.Confirm(ctx, ndmsName)
	if err != nil || !ok || !masqueRecordOwned(rec, desc, prevDesc) {
		return err
	}
	return r.commands.Interfaces.InterfaceDown(ctx, conf)
}

func (r *WarpMasqueRuntime) DeleteNDMS(ctx context.Context, ndmsName, desc, prevDesc string) error {
	if !r.ndmsSupported() {
		return nil
	}
	conf, rec, ok, err := r.queries.Interfaces.Confirm(ctx, ndmsName)
	if err != nil {
		return err
	}
	if !ok {
		return nil
	}
	if !masqueRecordOwned(rec, desc, prevDesc) {
		return fmt.Errorf("запись %s принадлежит другому интерфейсу («%s»)", ndmsName, rec.Description)
	}
	if r.commands.Routes != nil {
		_ = r.commands.Routes.RemoveDefaultRoute(ctx, conf)
	}
	_ = r.commands.Interfaces.ClearIPGlobal(ctx, conf)
	return r.commands.Interfaces.DeleteOpkgTun(ctx, conf)
}

func (r *WarpMasqueRuntime) RenameNDMS(ctx context.Context, ndmsName, newDesc, prevDesc string) error {
	if !r.ndmsSupported() {
		return nil
	}
	conf, rec, ok, err := r.queries.Interfaces.Confirm(ctx, ndmsName)
	if err != nil {
		return err
	}
	if !ok {
		return fmt.Errorf("запись %s не найдена в NDMS", ndmsName)
	}
	if !masqueRecordOwned(rec, prevDesc, newDesc) {
		return fmt.Errorf("запись %s не принадлежит туннелю", ndmsName)
	}
	return r.commands.Interfaces.SetDescription(ctx, conf, newDesc)
}

// NewUsqueDownloadClients собирает цепочку HTTP-клиентов для скачивания релиза usque (~5 МБ).
func NewUsqueDownloadClients(dp *deviceproxy.Service, dl *downloader.Service) func(ctx context.Context) []warpscout.UsqueClientAttempt {
	return func(ctx context.Context) []warpscout.UsqueClientAttempt {
		var out []warpscout.UsqueClientAttempt
		if dl != nil {
			if lease, err := dl.ResolveClient(ctx, nil); err == nil && lease != nil && lease.Client != nil {
				cCopy := *lease.Client
				cCopy.Timeout = 3 * time.Minute
				leaseRef := lease
				out = append(out, warpscout.UsqueClientAttempt{
					Client: &cCopy,
					Close: func() {
						cCopy.CloseIdleConnections()
						leaseRef.Close()
					},
				})
			} else if lease != nil {
				lease.Close()
			}
		}
		for _, fb := range WarpFallbackClients(ctx, dp, nil) {
			if fb.Client != nil {
				cCopy := *fb.Client
				cCopy.Timeout = 3 * time.Minute
				fbClose := fb.Close
				out = append(out, warpscout.UsqueClientAttempt{
					Client: &cCopy,
					Close: func() {
						cCopy.CloseIdleConnections()
						if fbClose != nil {
							fbClose()
						}
					},
				})
			}
		}
		direct := &http.Client{Timeout: 3 * time.Minute}
		out = append(out, warpscout.UsqueClientAttempt{
			Client: direct,
			Close:  direct.CloseIdleConnections,
		})
		return out
	}
}
