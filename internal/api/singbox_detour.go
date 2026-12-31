package api

import (
	"errors"

	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
)

// detourErrorCode — код отказа (400) на цель каскада туннеля или подписки;
// "" — ошибка не про каскад.
func detourErrorCode(err error) string {
	switch {
	case errors.Is(err, singbox.ErrDetourTarget):
		return "DETOUR_TARGET_INVALID"
	case errors.Is(err, singbox.ErrDetourCycle):
		return "DETOUR_CYCLE"
	case errors.Is(err, subscription.ErrDetourWithBind):
		return "DETOUR_WITH_BIND"
	default:
		return ""
	}
}
