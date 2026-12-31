package subscription

import (
	"context"
	"slices"
	"strings"
)

// HealMemberDial возвращает серверам подписок привязку, которой нет в слоте, а
// в store она есть: до 2.22.3 она молча выпадала, пока интерфейса нет в ядре
// (F1088), и у inline-подписки её не вернуло бы ни одно обновление. Зовётся на
// старте; без расхождения ничего не пишет.
func (s *Service) HealMemberDial(ctx context.Context) error {
	return s.withTx(func() error {
		drift := false
		for _, sub := range s.store.List() {
			if !s.memberDialLost(&sub) {
				continue
			}
			if err := s.stageMemberRematerialize(&sub, false, false, false); err != nil {
				s.mutator.Rollback()
				return err
			}
			drift = true
		}
		if !drift {
			return nil
		}
		return s.reloadWithGroups(ctx)
	})
}

// memberDialLost — есть ли в слоте сервер подписки, который пошёл бы мимо
// заданного у неё подключения.
func (s *Service) memberDialLost(sub *Subscription) bool {
	return slices.ContainsFunc(s.mutator.SubscriptionOutbounds(), func(ob map[string]any) bool {
		return strings.HasPrefix(outboundTag(ob), sub.SelectorTag+"-") &&
			sub.BindInterface != "" && stringOf(ob["bind_interface"]) != sub.BindInterface
	})
}
