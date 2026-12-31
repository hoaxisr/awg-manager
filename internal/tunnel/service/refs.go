// internal/tunnel/service/refs.go
package service

import (
	"errors"
	"fmt"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// checkBoundOutbounds отказывает в удалении, пока есть outbound с
// bind_interface на интерфейс туннеля (15-awg.json или слоты роутера):
// outbound'ы AWG создаёт пользователь под любым тегом, а привязка к
// исчезнувшему интерфейсу ломала бы их молча. Файл не прочитан — отказ
// (fail-closed).
func (s *ServiceImpl) checkBoundOutbounds(tunnelID string) error {
	if s.boundOutbounds == nil || s.store == nil {
		return nil
	}
	stored, err := s.store.Get(tunnelID)
	if errors.Is(err, storage.ErrNotFound) {
		return nil // записи нет — интерфейса тоже; ответ даст оркестратор
	}
	if err != nil {
		return fmt.Errorf("check bound outbounds: %w", err)
	}
	iface, _ := storedIfaceNames(stored)
	locs, err := s.boundOutbounds.OutboundsBoundTo(iface)
	if err != nil {
		return fmt.Errorf("check bound outbounds: %w", err)
	}
	if len(locs) == 0 {
		return nil
	}
	return ErrTunnelReferenced{TunnelID: tunnelID, RouterOther: locs}
}

// ErrTunnelReferenced is returned by Delete when the tunnel is
// referenced by deviceproxy or any sing-box-router rule. Callers
// (API handlers) typecheck this and translate to HTTP 409 with
// structured details so the UI can deeplink the user to the
// referencing config.
type ErrTunnelReferenced struct {
	TunnelID    string
	DeviceProxy bool
	RouterRules []int
	RouterOther []string
	// Subscriptions и SingboxTunnels — кто ходит до своих серверов через этот
	// тег (каскад): имена подписок и теги туннелей.
	Subscriptions  []string
	SingboxTunnels []string
}

func (e ErrTunnelReferenced) Error() string {
	parts := []string{}
	if e.DeviceProxy {
		parts = append(parts, "device-proxy selector")
	}
	if len(e.RouterRules) > 0 {
		parts = append(parts, fmt.Sprintf("%d router rule(s)", len(e.RouterRules)))
	}
	if len(e.RouterOther) > 0 {
		parts = append(parts, fmt.Sprintf("%d router outbound reference(s)", len(e.RouterOther)))
	}
	if len(e.Subscriptions) > 0 {
		parts = append(parts, fmt.Sprintf("%d subscription(s)", len(e.Subscriptions)))
	}
	if len(e.SingboxTunnels) > 0 {
		parts = append(parts, fmt.Sprintf("%d sing-box tunnel(s)", len(e.SingboxTunnels)))
	}
	return "tunnel " + e.TunnelID + " is referenced by: " + strings.Join(parts, ", ")
}

// DeviceProxyRefChecker reports whether tag is currently in the
// deviceproxy selector members or set as the persisted SelectedOutbound.
type DeviceProxyRefChecker interface {
	HasSelectorReference(tag string) bool
}

// RouterRefChecker returns the indices of router rules whose outbound
// equals tag, and other locations referencing the tag. Empty slice = no references.
type RouterRefChecker interface {
	RulesReferencing(tag string) []int
	OutboundReferenceLocations(tag string) []string
}

// CascadeRefChecker — кто ходит до своих серверов через tags (каскад): имена
// подписок и теги туннелей. Ошибка — неизвестно: вызывающий отказывает.
type CascadeRefChecker interface {
	CascadeUsers(tags []string) (subscriptions, tunnels []string, err error)
}

// BoundOutboundChecker — места («файл: outbounds["тег"]») outbound'ов sing-box,
// привязанных к iface: 15-awg.json и слоты роутера. Ошибка — файл не прочитан.
type BoundOutboundChecker interface {
	OutboundsBoundTo(iface string) ([]string, error)
}

// CheckOutboundTagReferences returns ErrTunnelReferenced when tag is still
// referenced by deviceproxy, sing-box router config or a cascade. displayID is
// echoed back in the error for UI (may differ from tag, e.g. AWG tunnel id vs
// awg-{id}). Любая другая ошибка — ссылки не прочитаны: удалять нельзя.
func CheckOutboundTagReferences(tag, displayID string, dp DeviceProxyRefChecker, r RouterRefChecker, c CascadeRefChecker) error {
	return CheckOutboundTagsReferenced(displayID, []string{tag}, dp, r, c)
}

// CheckOutboundTagsReferenced aggregates references across multiple outbound
// tags (e.g. subscription selector + members) into a single refusal error.
func CheckOutboundTagsReferenced(displayID string, tags []string, dp DeviceProxyRefChecker, r RouterRefChecker, c CascadeRefChecker) error {
	refs := ErrTunnelReferenced{TunnelID: displayID}
	refused := false
	for _, tag := range tags {
		if tag == "" {
			continue
		}
		if mergeTagReferences(tag, &refs, dp, r) {
			refused = true
		}
	}
	if c != nil {
		var err error
		if refs.Subscriptions, refs.SingboxTunnels, err = c.CascadeUsers(tags); err != nil {
			return fmt.Errorf("check cascade references: %w", err)
		}
		refused = refused || len(refs.Subscriptions)+len(refs.SingboxTunnels) > 0
	}
	if refused {
		return refs
	}
	return nil
}

func mergeTagReferences(tag string, refs *ErrTunnelReferenced, dp DeviceProxyRefChecker, r RouterRefChecker) bool {
	refused := false
	if dp != nil && dp.HasSelectorReference(tag) {
		refs.DeviceProxy = true
		refused = true
	}
	if r != nil {
		if rules := r.RulesReferencing(tag); len(rules) > 0 {
			refs.RouterRules = mergeIntSlices(refs.RouterRules, rules)
			refused = true
		}
		if locs := r.OutboundReferenceLocations(tag); len(locs) > 0 {
			refs.RouterOther = mergeStringSlices(refs.RouterOther, locs)
			refused = true
		}
	}
	return refused
}

func mergeIntSlices(a, b []int) []int {
	seen := make(map[int]struct{}, len(a)+len(b))
	out := make([]int, 0, len(a)+len(b))
	for _, v := range append(a, b...) {
		if _, ok := seen[v]; ok {
			continue
		}
		seen[v] = struct{}{}
		out = append(out, v)
	}
	return out
}

func mergeStringSlices(a, b []string) []string {
	seen := make(map[string]struct{}, len(a)+len(b))
	out := make([]string, 0, len(a)+len(b))
	for _, v := range append(a, b...) {
		if _, ok := seen[v]; ok {
			continue
		}
		seen[v] = struct{}{}
		out = append(out, v)
	}
	return out
}
