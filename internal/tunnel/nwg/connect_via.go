package nwg

import (
	"context"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// ClearConnectVia снимает у пира `connect via`: туннель подключается через
// системный маршрут по умолчанию. Остальные поля пира не меняются.
func (o *OperatorNativeWG) ClearConnectVia(ctx context.Context, t *storage.AWGTunnel) error {
	iface, err := o.RequireIface(ctx, t)
	if err != nil {
		return err
	}
	return o.commands.Wireguard.SetPeerConnectVia(ctx, iface, t.Peer.PublicKey, "")
}
