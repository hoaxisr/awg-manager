package api

import (
	"context"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/traffic"
	"github.com/hoaxisr/awg-manager/internal/warpscout"
)

// MasqueTunnelsProvider возвращает текущие состояния управляемых туннелей WARP MASQUE.
type MasqueTunnelsProvider func() []warpscout.MasqueTunnelStatus

// TunnelsSnapshotBuilder composes the {tunnels, external, system, masque}
// payload used by GET /api/tunnels/all and by the hook-driven
// resource:invalidated refresher. It is the single assembly point
// for the composite tunnels list the polling store reads.
//
// The struct is a thin holder for the handler/provider references;
// callers wire whichever handlers are available and call Build.
// Missing handlers produce empty slices in the relevant keys.
type TunnelsSnapshotBuilder struct {
	tunnels       *TunnelsHandler
	external      *ExternalTunnelsHandler
	systemTun     *SystemTunnelsHandler
	warpAutopilot WarpAutopilotProvider
	masque        MasqueTunnelsProvider
	readCounters  func(iface string) (rx, tx int64, err error)
}

// NewTunnelsSnapshotBuilder creates a new builder with no handlers
// wired. Use the setters to wire the three handler references.
func NewTunnelsSnapshotBuilder() *TunnelsSnapshotBuilder {
	return &TunnelsSnapshotBuilder{
		readCounters: traffic.ReadSysfsCounters,
	}
}

// SetTunnelsHandler sets the tunnels handler reference.
func (b *TunnelsSnapshotBuilder) SetTunnelsHandler(h *TunnelsHandler) { b.tunnels = h }

// SetExternalHandler sets the external tunnels handler reference.
func (b *TunnelsSnapshotBuilder) SetExternalHandler(h *ExternalTunnelsHandler) { b.external = h }

// SetSystemTunnelsHandler sets the system tunnels handler reference.
func (b *TunnelsSnapshotBuilder) SetSystemTunnelsHandler(h *SystemTunnelsHandler) { b.systemTun = h }

// SetWarpAutopilotProvider подключает источник статусов автопилота WARP.
func (b *TunnelsSnapshotBuilder) SetWarpAutopilotProvider(p WarpAutopilotProvider) {
	b.warpAutopilot = p
}

// SetMasqueTunnelsProvider подключает источник управляемых туннелей WARP MASQUE.
func (b *TunnelsSnapshotBuilder) SetMasqueTunnelsProvider(p MasqueTunnelsProvider) {
	b.masque = p
}

// Build composes the snapshot payload for the polling store. Returns
// nil when no TunnelsHandler is wired, or when its listItems call
// errors — in both cases there's nothing safe to return.
func (b *TunnelsSnapshotBuilder) Build(ctx context.Context) map[string]interface{} {
	if b.tunnels == nil {
		return nil
	}
	items, err := b.tunnels.listItems(ctx)
	if err != nil {
		return nil
	}
	payload := map[string]interface{}{"tunnels": items}
	if b.external != nil {
		external, _ := b.external.listExternal(ctx)
		payload["external"] = external
	}
	if b.systemTun != nil {
		system, _ := b.systemTun.listSystemTunnels(ctx)
		overlaySystemWarpAutopilot(system, b.warpAutopilot)
		payload["system"] = system
	}
	if b.masque != nil {
		raw := b.masque()
		var watched map[string]ndms.WarpAutopilotInfo
		if b.warpAutopilot != nil {
			watched = b.warpAutopilot()
		}
		masqueItems := make([]MasqueTunnelDTO, 0, len(raw))
		for _, st := range raw {
			dto := MasqueTunnelDTO{
				ID:           st.ID,
				Name:         st.Name,
				Enabled:      st.Enabled,
				Running:      st.Running,
				DefaultRoute: st.DefaultRoute,
				Unreadable:   st.Unreadable,
				OpkgIndex:    st.OpkgIndex,
				Iface:        st.Iface,
				NDMSName:     st.NDMSName,
				AddressV4:    st.AddressV4,
				Endpoint:     st.Endpoint,
				Masque: MasqueParamsDTO{
					Transport: st.Masque.Transport,
					SNI:       st.Masque.SNI,
					Port:      st.Masque.Port,
				},
				WarpPlus:  st.WarpPlus,
				LastError: st.LastError,
				CreatedAt: st.CreatedAt,
			}
			if st.Running && !st.StartedAt.IsZero() {
				dto.StartedAt = st.StartedAt.UTC().Format(time.RFC3339)
			}
			if st.Running && st.Iface != "" && b.readCounters != nil {
				if rx, tx, err := b.readCounters(st.Iface); err == nil {
					dto.RxBytes = rx
					dto.TxBytes = tx
				}
			}
			if info, ok := watched[string(warpscout.TargetMasque)+":"+st.ID]; ok {
				dto.WarpAutopilot = &WarpAutopilotDTO{
					ProfileID:   info.ProfileID,
					ProfileName: info.ProfileName,
					State:       info.State,
					Message:     info.Message,
				}
			}
			masqueItems = append(masqueItems, dto)
		}
		payload["masque"] = masqueItems
	}
	return payload
}
