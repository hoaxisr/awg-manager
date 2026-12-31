package api

import (
	"errors"
	"net/http"

	"github.com/hoaxisr/awg-manager/internal/response"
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

// refusedByMissingDetour отвечает 422 с data {name, target}, если слот подписок
// не записан из-за каскада, чьего выхода больше нет: name — кто через него
// подключается, это не обязательно подписка запроса.
func refusedByMissingDetour(w http.ResponseWriter, err error) bool {
	var missing *subscription.DetourMissingError
	if !errors.As(err, &missing) {
		return false
	}
	response.ErrorWithData(w, http.StatusUnprocessableEntity, err.Error(), "DETOUR_TARGET_MISSING",
		map[string]string{"name": missing.Name, "target": missing.Target})
	return true
}
