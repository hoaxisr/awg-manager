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

func (r *WarpMasqueRuntime) Supported() bool {
	if r == nil {
		return false
	}
	os5 := r.isOS5Fn == nil || r.isOS5Fn()
	return os5 && r.pool != nil && r.commands != nil && r.commands.Interfaces != nil && r.queries != nil && r.queries.Interfaces != nil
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

// EnsureNDMS гарантирует существование записи OpkgTunN ДО запуска usque nativetun (F569).
func (r *WarpMasqueRuntime) EnsureNDMS(ctx context.Context, ndmsName, ifaceName, desc, prevDesc string) error {
	if !r.Supported() {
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

// ConfigureNDMS настраивает OpkgTunN после появления opkgtunN (включая ip global и ip route default
// для создания таблицы маршрутизации интерфейса — необходимо для каскадов connect via OpkgTunN и политик).
func (r *WarpMasqueRuntime) ConfigureNDMS(ctx context.Context, ndmsName, ifaceName, addrV4 string, mtu int) error {
	if !r.Supported() {
		return errors.New("MASQUE OpkgTun недоступен")
	}
	conf, _, ok, err := r.queries.Interfaces.Confirm(ctx, ndmsName)
	if err != nil {
		return fmt.Errorf("чтение %s из NDMS: %w", ndmsName, err)
	}
	if !ok {
		return fmt.Errorf("запись %s не найдена в NDMS", ndmsName)
	}
	if err := r.commands.Interfaces.SetIPGlobal(ctx, conf); err != nil {
		return err
	}
	if strings.TrimSpace(addrV4) != "" {
		if err := r.commands.Interfaces.SetAddress(ctx, conf, addrV4, "255.255.255.255"); err != nil {
			return err
		}
	}
	if mtu <= 0 {
		mtu = warpscout.DefaultMTU
	}
	if err := r.commands.Interfaces.SetMTU(ctx, conf, mtu); err != nil {
		return err
	}
	if err := r.commands.Interfaces.InterfaceUp(ctx, conf); err != nil {
		return err
	}
	if r.ipRunner != nil && strings.TrimSpace(ifaceName) != "" {
		if strings.TrimSpace(addrV4) != "" {
			_ = r.ipRunner(ctx, "/opt/sbin/ip", "address", "replace", "dev", ifaceName, addrV4+"/32")
		}
		_ = r.ipRunner(ctx, "/opt/sbin/ip", "link", "set", "dev", ifaceName, "mtu", fmt.Sprintf("%d", mtu), "up")
	}
	if r.commands.Routes != nil {
		if err := r.commands.Routes.SetDefaultRoute(ctx, conf); err != nil {
			return fmt.Errorf("установка маршрута по умолчанию %s: %w", ndmsName, err)
		}
	}
	return nil
}

func (r *WarpMasqueRuntime) DownNDMS(ctx context.Context, ndmsName, desc, prevDesc string) error {
	if !r.Supported() {
		return nil
	}
	conf, rec, ok, err := r.queries.Interfaces.Confirm(ctx, ndmsName)
	if err != nil || !ok || !masqueRecordOwned(rec, desc, prevDesc) {
		return err
	}
	return r.commands.Interfaces.InterfaceDown(ctx, conf)
}

func (r *WarpMasqueRuntime) DeleteNDMS(ctx context.Context, ndmsName, desc, prevDesc string) error {
	if !r.Supported() {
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
	if !r.Supported() {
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
