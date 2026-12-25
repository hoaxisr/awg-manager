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

// renewPeer одним запросом снимает пиров drop, ставит пира cfg и (при connect)
// подключает его по привязке туннеля, затем — при wait — ждёт, пока NDMS отдаст
// адрес сервера ядру. Сетей и keepalive у пира ещё нет, их ставит finishPeer: и
// то и другое начинает рукопожатие, а до адреса оно уходит на 0.0.0.0, следующее
// — через 5 с (KN-1810, NDMS 5.2.2). Ошибка — пира на роутере может не быть.
func (o *OperatorNativeWG) renewPeer(ctx context.Context, iface query.Confirmed, stored *storage.AWGTunnel, cfg payloads.PeerConfig, drop []string, connect, wait bool) error {
	var cmds []any
	for _, key := range drop {
		cmds = append(cmds, payloads.CmdWireguardPeerNo(iface, key))
	}
	from := len(cmds)
	cmds = append(cmds, payloads.CmdWireguardPeer(iface, payloads.PeerConfig{
		PublicKey: cfg.PublicKey, Endpoint: cfg.Endpoint, PresharedKey: cfg.PresharedKey}))
	if connect {
		cmds = append(cmds, payloads.CmdWireguardPeerConnect(iface, cfg.PublicKey, stored.ISPInterface))
	}
	o.peersTouched.Store(true)
	res, err := o.postIfaceBatchSaved(ctx, iface, cmds)
	// Отказ «снять» терпим: снятие отсутствующего пира NDMS отвергает, а
	// оставшийся прежний пир — не потеря нового.
	if err := peerRefusal(res, err, from, len(cmds)); err != nil {
		return err
	}
	if wait && cfg.Endpoint != "" {
		if err := o.queries.Peers.WaitEndpoint(ctx, iface, cfg.PublicKey, cfg.Endpoint); err != nil {
			// Адрес всё равно поставит NDMS: рукопожатие будет, но позже.
			o.appLog.Warn("sync-peer", iface.Name(), "адрес нового пира не дождались: "+err.Error())
		}
	}
	return nil
}

// finishPeer даёт поставленному renewPeer пиру сети и keepalive — с ними он
// начинает рукопожатие. Отказ снимает пира: без сетей он выглядел бы целым, а
// снятого вернёт следующая правка или Start (ensurePeer).
func (o *OperatorNativeWG) finishPeer(ctx context.Context, iface query.Confirmed, cfg payloads.PeerConfig) error {
	v6 := cfg.AllowedIPv6
	cfg.Endpoint, cfg.PresharedKey, cfg.AllowedIPv6 = "", "", nil
	cmds := []any{payloads.CmdWireguardPeer(iface, cfg)}
	// IPv6-сети — своей командой: роутер без компонента IPv6 отвергает их, и
	// отказ не должен стоить туннелю остальных.
	if len(v6) > 0 {
		cmds = append(cmds, payloads.CmdWireguardPeer(iface, payloads.PeerConfig{PublicKey: cfg.PublicKey, AllowedIPv6: v6}))
	}
	res, err := o.postIfaceBatchSaved(ctx, iface, cmds)
	if err := peerRefusal(res, err, 0, 1); err != nil {
		o.peersTouched.Store(true)
		if _, noErr := o.postIfaceBatchSaved(ctx, iface, []any{payloads.CmdWireguardPeerNo(iface, cfg.PublicKey)}); noErr != nil {
			o.appLog.Warn("sync-peer", iface.Name(), "снять недоставленного пира: "+noErr.Error())
		}
		return fmt.Errorf("allowed-ips, keepalive: %w", err)
	}
	if len(res) > 1 {
		if msgs := command.StatusErrors(res[1]); len(msgs) > 0 {
			o.appLog.Warn("sync-peer", iface.Name(), "allowed-ips IPv6: "+strings.Join(msgs, "; "))
		}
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
	if err := o.renewPeer(ctx, iface, stored, cfg, onRouter.keys, true, false); err != nil {
		return fmt.Errorf("peer: %w", err)
	}
	if err := o.finishPeer(ctx, iface, cfg); err != nil {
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
