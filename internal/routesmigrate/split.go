package routesmigrate

import (
	"encoding/json"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
)

// SplitRules отрезает от base столько правил, сколько помещается в тело
// создания группы размером maxBody; остальные возвращаются в rest в прежнем
// порядке (их добавляют по одному). Первое правило остаётся в first, даже если
// не влезло само по себе: группе без правил здесь делать нечего.
func SplitRules(base fircpkg.NewGroup, maxBody int) (first fircpkg.NewGroup, rest []fircpkg.NewRule) {
	all := base.Rules
	fits := func(n int) bool {
		g := base
		g.Rules = all[:n]
		b, err := json.Marshal(g)
		return err == nil && len(b) <= maxBody
	}
	if fits(len(all)) {
		return base, nil
	}
	// Размер монотонно растёт с n: ищем наибольшее n двоичным поиском.
	lo, hi := 0, len(all)
	for lo < hi {
		mid := (lo + hi + 1) / 2
		if fits(mid) {
			lo = mid
		} else {
			hi = mid - 1
		}
	}
	first = base
	first.Rules = append([]fircpkg.NewRule(nil), all[:lo]...)
	return first, append([]fircpkg.NewRule(nil), all[lo:]...)
}
