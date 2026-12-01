package firc

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
)

// legacyWANInboundsFile — порты служебных входов на lo, которые заводил удалённый
// Multi-WAN для проверки туннеля через выбранный WAN.
const legacyWANInboundsFile = ".awgm-uplink-inbounds.json"

// ReleaseLegacyWAN возвращает туннели refs на «Авто» и убирает служебные входы,
// оставленные удалённым Multi-WAN. Сторонний firc не наш: трогать нечего.
func (o *Operator) ReleaseLegacyWAN(ctx context.Context, refs []string) error {
	if o == nil || o.CheckNotForeign() != nil {
		return nil
	}
	o.mutationMu.Lock()
	defer o.mutationMu.Unlock()

	path := ""
	records := map[string]uint16{}
	if o.configDir != "" {
		path = filepath.Join(o.configDir, legacyWANInboundsFile)
		if raw, err := os.ReadFile(path); err == nil {
			_ = json.Unmarshal(raw, &records)
		}
	}
	want := make(map[string]bool, len(refs))
	for _, r := range refs {
		want[r] = true
	}
	if len(want) > 0 {
		var tunnels []Tunnel
		var err error
		if o.IsRunning(ctx) {
			tunnels, err = o.Client().GetTunnels(ctx)
		} else {
			tunnels, err = o.LoadTunnelsFile()
		}
		if err != nil {
			return err
		}
		if releaseLegacyWANTunnels(tunnels, want, records, o.inboundPort) {
			if _, err := o.applyTunnelsLocked(ctx, tunnels, false); err != nil {
				return err
			}
		}
	}
	if path != "" {
		if err := os.Remove(path); err != nil && !os.IsNotExist(err) {
			return err
		}
	}
	return nil
}

func releaseLegacyWANTunnels(tunnels []Tunnel, want map[string]bool, records map[string]uint16, inboundPort uint16) bool {
	changed := false
	for i := range tunnels {
		t := &tunnels[i]
		if !want[t.ID] {
			continue
		}
		if t.Uplink.Kind != "auto" || t.Uplink.Ref != "" {
			t.Uplink = TunnelUplink{Kind: "auto"}
			changed = true
		}
		if len(t.EndpointDNS) > 0 || t.EndpointDNS == nil {
			// Пустой список, а не nil: nil при сохранении сохраняет прежний endpointDns.
			t.EndpointDNS = []string{}
			changed = true
		}
		kept := t.Inbounds[:0:0]
		for _, in := range t.Inbounds {
			if legacyWANInbound(in, records[t.ID], inboundPort) {
				changed = true
				continue
			}
			kept = append(kept, in)
		}
		t.Inbounds = kept
	}
	return changed
}

// legacyWANInbound опознаёт служебный вход Multi-WAN: по записанному порту, а без
// записи — только вход пула на lo, не совпадающий с входами панели.
func legacyWANInbound(in TunnelInbound, recorded, inboundPort uint16) bool {
	if in.Port == 0 || in.Node != TunnelNodePool || in.User != "" || in.Password != "" {
		return false
	}
	if recorded != 0 {
		return in.Port == recorded && (in.Listen == "lo" || in.Listen == "127.0.0.1" || in.Listen == "br0")
	}
	return in.Listen == "lo" && in.Port != DefaultMixedInboundPort && in.Port != inboundPort
}
