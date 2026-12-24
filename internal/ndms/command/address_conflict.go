package command

import (
	"context"
	"regexp"

	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
)

// Отказ `up` при пересечении адресов (стенд 5.02, F1046):
// "Wireguard0": network 10.2.0.2/32 conflicts with interface "Wireguard2".
var addressConflictRe = regexp.MustCompile(`network (\S+) conflicts with interface "([^"]+)"`)

// AddressConflict переводит отказ `up` msg в tunnel.AddressInUseError; nil —
// отказ о другом. Смотрим именно текст отказа, а не поле conflict записи
// интерфейса: оно остаётся и после того, как держатель выключен.
func AddressConflict(ctx context.Context, q *query.Queries, msg string) error {
	m := addressConflictRe.FindStringSubmatch(msg)
	if m == nil {
		return nil
	}
	inUse := &tunnel.AddressInUseError{Address: m[1], Iface: m[2]}
	if snap, err := q.Interfaces.Snapshot(ctx, query.SnapshotRecent); err == nil {
		holder, _ := snap.Record(m[2])
		inUse.Name = holder.Description
	}
	return inUse
}
