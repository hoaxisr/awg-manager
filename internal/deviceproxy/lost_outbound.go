package deviceproxy

import (
	"context"
	"fmt"
)

// disableLostOutboundLocked выключает инстанс, чей выход пропал: без него
// селектор ушёл бы на первого члена — direct, мимо VPN. Имя выхода остаётся
// в MissingOutbound — его показывает карточка. Caller держит s.mu.
func (s *Service) disableLostOutboundLocked(in *Instance) {
	in.MissingOutbound = s.outboundName(in.SelectedOutbound)
	in.Enabled = false
	in.SelectedOutbound = ""
	s.appLog.Warn("missing-outbound", in.Name,
		fmt.Sprintf("Выход %q пропал — прокси выключен, чтобы трафик не пошёл напрямую", in.MissingOutbound))
}

// outboundName — имя для человека: у групп и подписок тег ничего не говорит.
func (s *Service) outboundName(tag string) string {
	if s.d.SubscriptionOutbounds != nil {
		if label := s.d.SubscriptionOutbounds.OutboundLabel(tag); label != "" {
			return label
		}
	}
	return tag
}

// refuseLostOutboundLocked отказывает включить прокси, у которого выхода нет:
// пропал, пока прокси был выключен, или уже снят Reconcile и новый не выбран.
// Caller держит s.mu.
func (s *Service) refuseLostOutboundLocked(ctx context.Context, instanceID string, cfg Config) error {
	if !cfg.Enabled || isGeneralRulesOutbound(cfg.SelectedOutbound) {
		return nil
	}
	name := s.outboundName(cfg.SelectedOutbound)
	if cfg.SelectedOutbound == "" {
		in, _ := s.d.Store.GetInstance(instanceID)
		if in.MissingOutbound == "" {
			return nil
		}
		name = in.MissingOutbound
	} else {
		for _, ob := range s.listOutboundsLocked(ctx) {
			if ob.Tag == cfg.SelectedOutbound {
				return nil
			}
		}
	}
	return fmt.Errorf("выход «%s» пропал, выберите другой — иначе прокси пошёл бы напрямую", name)
}
