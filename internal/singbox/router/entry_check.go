package router

import (
	"bytes"
	"encoding/json"
)

// checkExpected сверяет запись, которую правка нашла по номеру строки, с той,
// что видел вызывающий: список на его экране мог устареть, и под номером
// стоит уже соседняя запись. nil — без сверки (внешние клиенты без поля
// expected). Вызывать внутри withConfig, до правки.
//
// Обе стороны — разобранные структуры; их каноническая запись, а не
// reflect.DeepEqual, потому что nil и пустой список — одно и то же правило.
func checkExpected[T any](expected *T, current T) error {
	if expected == nil {
		return nil
	}
	want, err := json.Marshal(expected)
	if err != nil {
		return err
	}
	got, err := json.Marshal(current)
	if err != nil {
		return err
	}
	if !bytes.Equal(want, got) {
		return ErrEntryChanged
	}
	return nil
}

// checkExpectedAt — checkExpected по номеру строки. Номер за концом списка при
// заданном expected — тот же устаревший список, а не ошибка ввода; без
// expected границы проверяет сама правка.
func checkExpectedAt[T any](expected *T, list []T, index int) error {
	if expected == nil {
		return nil
	}
	if index < 0 || index >= len(list) {
		return ErrEntryChanged
	}
	return checkExpected(expected, list[index])
}

// checkExpectedMove — checkExpectedAt для перемещения. Место назначения за
// концом списка — тоже устаревший список; что там стоит, не сверяется.
func checkExpectedMove[T any](expected *T, list []T, from, to int) error {
	if expected != nil && to >= len(list) {
		return ErrEntryChanged
	}
	return checkExpectedAt(expected, list, from)
}

// checkExpectedDNSRule — то же для DNS-правила. rule_set_ip_cidr_match_source
// не сверяется: его ставит материализация, и в опубликованном событии его ещё
// нет, а в записанном файле уже есть.
func checkExpectedDNSRule(expected *DNSRule, list []DNSRule, index int) error {
	if expected == nil {
		return nil
	}
	if index < 0 || index >= len(list) {
		return ErrEntryChanged
	}
	want, got := *expected, list[index]
	want.RuleSetIPCIDRMatchSource, got.RuleSetIPCIDRMatchSource = false, false
	return checkExpected(&want, got)
}

// checkExpectedDNSRuleMove — checkExpectedMove для DNS-правила.
func checkExpectedDNSRuleMove(expected *DNSRule, list []DNSRule, from, to int) error {
	if expected != nil && to >= len(list) {
		return ErrEntryChanged
	}
	return checkExpectedDNSRule(expected, list, from)
}

// checkExpectedRules — сверка пачки: expected[k] соответствует indices[k].
func checkExpectedRules(expected []Rule, list []Rule, indices []int) error {
	if expected == nil {
		return nil
	}
	if len(expected) != len(indices) {
		return ErrBulkInvalidSelection
	}
	for k, i := range indices {
		if err := checkExpectedAt(&expected[k], list, i); err != nil {
			return err
		}
	}
	return nil
}
