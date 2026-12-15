package routesmigrate

import (
	"context"
	"fmt"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/nwg"
)

// NameSource — то, что о цели знает панель, а демон firc не знает.
type NameSource interface {
	// ResolveInterface — имя интерфейса NDMS туннеля.
	ResolveInterface(ctx context.Context, tunnelID string) (string, error)
	// IsNativeWG — туннель NativeWG и его индекс WireguardN.
	IsNativeWG(tunnelID string) (index int, ok bool)
	// ResolveSystemName — имя ядра системного туннеля по имени NDMS; само
	// ndmsName (или пусто) значит «не знаю».
	ResolveSystemName(ctx context.Context, ndmsName string) string
	// Exists — цель есть сейчас: запись туннеля, системный интерфейс или WAN
	// в списке NDMS. Остановленный туннель существует.
	Exists(ctx context.Context, tunnelID string) bool
}

// KernelNames переводит цели правил NDMS в id выходов firc. Порядок целей
// сохраняется, дубли схлопываются; неразрешённая цель попадает в losses, а не
// молча выпадает. Остановленный туннель получает имя по TunnelID: в живом
// списке демона его нет, но группа должна ссылаться на него заранее. Имя по
// TunnelID выводится только для существующей цели: удалённый туннель или
// ушедший WAN дали бы группе выход-призрак.
func KernelNames(ctx context.Context, targets []Target, live []fircpkg.Iface, src NameSource) (names, losses []string) {
	byNDMS := make(map[string]string, len(live))
	liveID := make(map[string]bool, len(live))
	for _, f := range live {
		liveID[f.ID] = true
		if f.NDMSName != "" {
			byNDMS[f.NDMSName] = f.ID
		}
	}
	seen := map[string]bool{}
	for _, t := range targets {
		name := resolveTarget(ctx, t, byNDMS, liveID, src)
		if name == "" {
			label := t.NDMSName
			if label == "" {
				label = t.TunnelID
			}
			losses = append(losses, fmt.Sprintf("цель %s не найдена", label))
			continue
		}
		if !seen[name] {
			seen[name] = true
			names = append(names, name)
		}
	}
	return names, losses
}

func resolveTarget(ctx context.Context, t Target, byNDMS map[string]string, liveID map[string]bool, src NameSource) string {
	ndms := t.NDMSName
	if ndms == "" {
		if n, err := src.ResolveInterface(ctx, t.TunnelID); err == nil {
			ndms = n
		}
	}
	if id, ok := byNDMS[ndms]; ok && ndms != "" {
		return id
	}
	if t.TunnelID != "" && src.Exists(ctx, t.TunnelID) {
		if x, ok := strings.CutPrefix(t.TunnelID, "wan:"); ok && x != "" {
			return x
		}
		if idx, ok := src.IsNativeWG(t.TunnelID); ok {
			return nwg.NewNWGNames(idx).IfaceName
		}
		if tunnel.IsSystemTunnel(t.TunnelID) {
			sys := tunnel.SystemTunnelName(t.TunnelID)
			if k := src.ResolveSystemName(ctx, sys); k != "" && k != sys {
				return k
			}
		} else {
			return tunnel.NewNames(t.TunnelID).IfaceName
		}
	}
	if ndms != "" && liveID[ndms] {
		return ndms
	}
	return ""
}
