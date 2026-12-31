package deviceproxy

import "strings"

// routingRulesProvider — необязательное расширение SingboxOperator (как
// availableOutboundTagsProvider): действуют ли сейчас общие правила.
type routingRulesProvider interface {
	RoutingRulesActive() bool
}

// generalRulesDegradation — пометка для режима «по общим правилам»: без слотов
// маршрутизации нет ни правил, ни route.final, и весь трафик идёт напрямую.
func generalRulesDegradation(sb SingboxOperator) *OutboundDegradation {
	p, ok := sb.(routingRulesProvider)
	if !ok || p.RoutingRulesActive() {
		return nil
	}
	return &OutboundDegradation{SelectedTag: GeneralRulesOutbound, FallbackTag: "direct"}
}

// noteGeneralRulesLocked ведёт журнал деградации режима «по общим правилам».
// Caller держит s.mu.
func (s *Service) noteGeneralRulesLocked(instanceID string) {
	if deg := generalRulesDegradation(s.d.Singbox); deg != nil {
		s.warnDegradationLocked(instanceID, deg)
		return
	}
	if strings.HasPrefix(s.lastDegradedWarn[instanceID], GeneralRulesOutbound+degradedWarnSep) {
		s.clearDegradationLocked(instanceID)
		return
	}
	// Осталось от прежнего выхода: он не «снова доступен», его сменили.
	delete(s.lastDegradedWarn, instanceID)
}
