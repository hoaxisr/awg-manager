package subscription

import "context"

// ReleaseLegacyWAN возвращает подписку на системный маршрут: снимает привязку
// к WAN, которую ставил удалённый Multi-WAN, у неё и у всех её членов.
func (s *Service) ReleaseLegacyWAN(ctx context.Context, id string) error {
	mu := s.lockSub(id)
	mu.Lock()
	defer mu.Unlock()
	empty := ""
	sub, err := s.store.Update(id, UpdatePatch{BindInterface: &empty})
	if err != nil {
		return err
	}
	return s.rematerializeMembersBind(ctx, sub, true, false, true)
}
