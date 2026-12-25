package nwg

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"slices"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/payloads"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/ndms/transport"
	"github.com/hoaxisr/awg-manager/internal/ndms/types"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// Замена пира целиком (F1079). У прежнего пира жив сеанс со старым сервером:
// WireGuard шлёт новому данные этим сеансом и начинает рукопожатие лишь через
// 15 с тишины, а NDMS всё это время показывает туннель работающим.

// PeerRenewed сообщает, что правка prev → cur ставит пира заново: сменился
// ключ или сервер. DDNS (адрес за тем же именем) и смена WAN сюда не входят —
// сервер тот же, сеанс переезжает сам.
func PeerRenewed(prev, cur storage.AWGPeer) bool {
	return prev.PublicKey != "" && (prev.PublicKey != cur.PublicKey || prev.Endpoint != cur.Endpoint)
}

// routerPeers — ключи пиров интерфейса по списку NDMS.
type routerPeers struct {
	known bool // список пиров прочитан и у каждого есть ключ
	keys  []string
}

func (p routerPeers) lacks(keys ...string) bool {
	return p.known && !slices.ContainsFunc(keys, func(k string) bool { return slices.Contains(p.keys, k) })
}

// readPeers обходится списком, по которому подтверждён iface: наши записи после
// него пиров не меняют, кроме замены пира (peersTouched) — за ней список свежий.
func (o *OperatorNativeWG) readPeers(ctx context.Context, iface query.Confirmed) routerPeers {
	raw := []byte(o.queries.Interfaces.LastRaw(iface.Name()))
	if o.peersTouched.Swap(false) {
		var err error
		if raw, err = o.fetchInterfaceRCI(ctx, iface.Name(), query.SnapshotRecent); err != nil {
			o.peersTouched.Store(true)
			return routerPeers{}
		}
	}
	var wg types.WGInterface
	if json.Unmarshal(raw, &wg) != nil || wg.WireGuard == nil {
		return routerPeers{}
	}
	p := routerPeers{known: true}
	for _, peer := range wg.WireGuard.Peer {
		if peer.PublicKey == "" {
			return routerPeers{}
		}
		p.keys = append(p.keys, peer.PublicKey)
	}
	return p
}

// renewPeer одним запросом снимает пиров drop, ставит пира cfg целиком и (при
// connect) подключает его по привязке туннеля. keepalive сюда не входит — его
// ставит startPeer. Ошибка — пира на роутере может не быть.
func (o *OperatorNativeWG) renewPeer(ctx context.Context, iface query.Confirmed, stored *storage.AWGTunnel, cfg payloads.PeerConfig, drop []string, connect bool) error {
	var cmds []any
	for _, key := range drop {
		cmds = append(cmds, payloads.CmdWireguardPeerNo(iface, key))
	}
	v6 := cfg.AllowedIPv6
	cfg.KeepaliveInterval, cfg.AllowedIPv6 = 0, nil
	from := len(cmds)
	cmds = append(cmds, payloads.CmdWireguardPeer(iface, cfg))
	if connect {
		cmds = append(cmds, payloads.CmdWireguardPeerConnect(iface, cfg.PublicKey, stored.ISPInterface))
	}
	to := len(cmds)
	// IPv6-сети — своей командой: роутер без компонента IPv6 отвергает их, и
	// отказ не должен стоить туннелю всего пира.
	if len(v6) > 0 {
		cmds = append(cmds, payloads.CmdWireguardPeer(iface, payloads.PeerConfig{PublicKey: cfg.PublicKey, AllowedIPv6: v6}))
	}
	o.peersTouched.Store(true)
	res, err := o.postIfaceBatchSaved(ctx, iface, cmds)
	// Отказ «снять» терпим: снятие отсутствующего пира NDMS отвергает, а
	// оставшийся прежний пир — не потеря нового.
	if err := peerRefusal(res, err, from, to); err != nil {
		return err
	}
	if to < len(res) {
		if msgs := command.StatusErrors(res[to]); len(msgs) > 0 {
			o.appLog.Warn("sync-peer", iface.Name(), "allowed-ips IPv6: "+strings.Join(msgs, "; "))
		}
	}
	return nil
}

// startPeer доводит только что поставленного пира до рукопожатия: адрес сервера
// — в ядро (kernelAddr), затем keepalive своим запросом. NDMS отвечает на
// renewPeer раньше, чем отдаёт адрес ядру, а keepalive начинает рукопожатие
// сразу: без адреса оно уходит в никуда, следующее — через 5 с (KN-1810, NDMS
// 5.2.2: 5 с в 6 из 6 против 0,2 с в 6 из 6).
func (o *OperatorNativeWG) startPeer(ctx context.Context, iface query.Confirmed, stored *storage.AWGTunnel, cfg payloads.PeerConfig, kernelAddr bool) error {
	if kernelAddr && cfg.Endpoint != "" {
		if err := SetKernelPeerEndpoint(ctx, NewNWGNames(stored.NWGIndex).IfaceName, cfg.PublicKey, cfg.Endpoint); err != nil {
			// Адрес IPv4 поставит и NDMS: рукопожатие будет, но позже.
			o.appLog.Warn("sync-peer", iface.Name(), "адрес нового пира в ядро: "+err.Error())
		}
	}
	if cfg.KeepaliveInterval == 0 {
		return nil
	}
	res, err := o.postIfaceBatchSaved(ctx, iface, []any{payloads.CmdWireguardPeer(iface,
		payloads.PeerConfig{PublicKey: cfg.PublicKey, KeepaliveInterval: cfg.KeepaliveInterval})})
	if err := peerRefusal(res, err, 0, 1); err != nil {
		return fmt.Errorf("keepalive: %w", err)
	}
	return nil
}

// ensurePeer возвращает пира, которого на интерфейсе нет: прошлая правка сняла
// прежнего и сорвалась. Звать до любой команды по ключу пира — такая команда
// создала бы пустого пира, без allowed-ips и PSK. Endpoint ставит вызывающий.
func (o *OperatorNativeWG) ensurePeer(ctx context.Context, iface query.Confirmed, stored *storage.AWGTunnel) error {
	onRouter := o.readPeers(ctx, iface)
	if !onRouter.lacks(stored.Peer.PublicKey) {
		return nil
	}
	ctx = context.WithoutCancel(ctx)
	cfg := peerConfig(stored)
	if err := o.renewPeer(ctx, iface, stored, cfg, onRouter.keys, true); err != nil {
		return fmt.Errorf("peer: %w", err)
	}
	if err := o.startPeer(ctx, iface, stored, cfg, false); err != nil {
		return fmt.Errorf("peer: %w", err)
	}
	o.appLog.Info("sync-peer", iface.Name(), "пира на интерфейсе не было — поставлен заново")
	return nil
}

// peerRefusal — отказ элементов [from, to) батча. PostBatch смотрит только верх
// элемента, а отказ по пиру NDMS кладёт вглубь.
func peerRefusal(res []json.RawMessage, err error, from, to int) error {
	var be *transport.BatchError
	if err != nil && !errors.As(err, &be) {
		return err
	}
	var msgs []string
	for i := from; i < to && i < len(res); i++ {
		msgs = append(msgs, command.StatusErrors(res[i])...)
	}
	if len(msgs) > 0 {
		return errors.New(strings.Join(msgs, "; "))
	}
	return nil
}
