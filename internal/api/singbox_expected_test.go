package api

import (
	"encoding/json"
	"fmt"
	"maps"
	"net/http"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox/dnsrewrite"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

type nopRewriteSlot struct{}

func (nopRewriteSlot) Save(string, []byte) error     { return nil }
func (nopRewriteSlot) SetEnabled(string, bool) error { return nil }

// indexedList — список, строки которого правят по номеру: чтение, добавление,
// удаление строки «другой вкладкой» и проверяемые правки.
type indexedList struct {
	list, add http.HandlerFunc
	entries   []string // тела добавления, все разные
	drop      func(t *testing.T, index int, entry map[string]any)
	ops       map[string]indexedOp
}

type indexedOp struct {
	handle http.HandlerFunc
	body   func(index, other int) string
	// bulk — expected шлётся массивом.
	bulk bool
}

func mustPost(t *testing.T, h http.HandlerFunc, body string, want int) map[string]any {
	t.Helper()
	rr := perform(h, http.MethodPost, "/x", body)
	if rr.Code != want {
		t.Fatalf("тело %s: код %d, ждали %d: %s", body, rr.Code, want, rr.Body.String())
	}
	return decodeJSONBody(t, rr)
}

func listEntries(t *testing.T, h http.HandlerFunc) []map[string]any {
	t.Helper()
	rr := perform(h, http.MethodGet, "/x", "")
	var env struct {
		Data []map[string]any `json:"data"`
	}
	if err := json.Unmarshal(rr.Body.Bytes(), &env); err != nil || rr.Code != http.StatusOK {
		t.Fatalf("список: %v %s", err, rr.Body.String())
	}
	return env.Data
}

func expectedLists() map[string]func(t *testing.T) indexedList {
	move := func(i, other int) string { return fmt.Sprintf(`"from":%d,"to":%d`, i, other) }
	index := func(i, _ int) string { return fmt.Sprintf(`"index":%d`, i) }
	with := func(extra string) func(i, _ int) string {
		return func(i, _ int) string { return fmt.Sprintf(`"index":%d,%s`, i, extra) }
	}
	byIndex := func(h http.HandlerFunc) func(*testing.T, int, map[string]any) {
		return func(t *testing.T, i int, _ map[string]any) { mustPost(t, h, fmt.Sprintf(`{"index":%d}`, i), 200) }
	}
	byTag := func(h http.HandlerFunc) func(*testing.T, int, map[string]any) {
		return func(t *testing.T, _ int, e map[string]any) {
			mustPost(t, h, fmt.Sprintf(`{"tag":%q}`, e["tag"]), 200)
		}
	}
	routeRules := []string{
		`{"action":"route","outbound":"old","domain_suffix":["a.example"]}`,
		`{"action":"route","outbound":"old","domain_suffix":["b.example"],"port":[443]}`,
		`{"action":"route","outbound":"old","domain_suffix":["c.example"]}`,
	}
	// rule_set: у такого правила запись на диске несёт служебный
	// rule_set_ip_cidr_match_source.
	dnsRules := []string{
		`{"action":"reject","domain_suffix":["a.example"]}`,
		`{"action":"reject","rule_set":["set-b"]}`,
		`{"action":"reject","domain_suffix":["c.example"]}`,
	}
	dnsServers := []string{
		`{"tag":"srv-a","type":"udp","server":"192.0.2.1"}`,
		`{"tag":"srv-b","type":"udp","server":"192.0.2.2"}`,
		`{"tag":"srv-c","type":"udp","server":"192.0.2.3"}`,
	}
	newRule := with(`"rule":{"action":"route","outbound":"direct","domain_suffix":["new.example"]}`)
	newDNSRule := with(`"rule":{"action":"reject","domain_suffix":["new.example"]}`)
	bulk := func(i, _ int) string { return fmt.Sprintf(`"indices":[%d],"outbound":"direct"`, i) }

	fakeip := func(t *testing.T) *SingboxFakeIPConfigHandler {
		h := newTestFakeIPConfigHandler(t)
		seedFakeIPConfigOverlay(t, h)
		return h
	}
	tproxy := func(t *testing.T) *SingboxRouterHandler {
		return NewSingboxRouterHandler(newTestFakeIPConfigHandler(t).svc.(router.Service), nil)
	}
	return map[string]func(t *testing.T) indexedList{
		"router/rules": func(t *testing.T) indexedList {
			h := tproxy(t)
			return indexedList{h.ListRules, h.AddRule, routeRules, byIndex(h.DeleteRule), map[string]indexedOp{
				"update": {h.UpdateRule, newRule, false}, "delete": {h.DeleteRule, index, false},
				"move": {h.MoveRule, move, false}, "bulk-outbound": {h.BulkSetRuleOutbound, bulk, true},
			}}
		},
		"router/dns-rules": func(t *testing.T) indexedList {
			h := tproxy(t)
			return indexedList{h.ListDNSRules, h.AddDNSRule, dnsRules, byIndex(h.DeleteDNSRule), map[string]indexedOp{
				"update": {h.UpdateDNSRule, newDNSRule, false}, "delete": {h.DeleteDNSRule, index, false}, "move": {h.MoveDNSRule, move, false},
			}}
		},
		"router/dns-servers": func(t *testing.T) indexedList {
			h := tproxy(t)
			return indexedList{h.ListDNSServers, h.AddDNSServer, dnsServers, byTag(h.DeleteDNSServer), map[string]indexedOp{
				"move": {h.MoveDNSServer, move, false},
			}}
		},
		"fakeip/rules": func(t *testing.T) indexedList {
			h := fakeip(t)
			return indexedList{h.ListRules, h.AddRule, routeRules, byIndex(h.DeleteRule), map[string]indexedOp{
				"update": {h.UpdateRule, newRule, false}, "delete": {h.DeleteRule, index, false},
				"move": {h.MoveRule, move, false}, "bulk-outbound": {h.BulkSetRuleOutbound, bulk, true},
			}}
		},
		"fakeip/dns-rules": func(t *testing.T) indexedList {
			h := fakeip(t)
			return indexedList{h.ListDNSRules, h.AddDNSRule, dnsRules, byIndex(h.DeleteDNSRule), map[string]indexedOp{
				"update": {h.UpdateDNSRule, newDNSRule, false}, "delete": {h.DeleteDNSRule, index, false}, "move": {h.MoveDNSRule, move, false},
			}}
		},
		"fakeip/dns-servers": func(t *testing.T) indexedList {
			h := fakeip(t)
			return indexedList{h.ListDNSServers, h.AddDNSServer, dnsServers, byTag(h.DeleteDNSServer), map[string]indexedOp{
				"move": {h.MoveDNSServer, move, false},
			}}
		},
		"dns-rewrites": func(t *testing.T) indexedList {
			h := NewDNSRewritesHandler(dnsrewrite.NewService(storage.NewDNSRewriteStore(filepath.Join(t.TempDir(), "rewrites.json")), nopRewriteSlot{}), nil)
			return indexedList{h.List, h.Add, []string{
				`{"pattern":"a.example","ips":["192.0.2.1"]}`,
				`{"pattern":"b.example","ips":["192.0.2.2"]}`,
				`{"pattern":"c.example","ips":["192.0.2.3"]}`,
			}, byIndex(h.Delete), map[string]indexedOp{
				"update": {h.Update, with(`"rewrite":{"pattern":"new.example","ips":["192.0.2.9"]}`), false},
				"delete": {h.Delete, index, false}, "move": {h.Move, move, false},
			}}
		},
	}
}

// Правка по номеру строки из устаревшего списка не должна трогать соседнюю
// запись: удалили строку в одной вкладке, во второй она ещё на экране.
func TestIndexedEdit_StaleListRefused(t *testing.T) {
	for name, build := range expectedLists() {
		for opName := range build(t).ops {
			t.Run(name+"/"+opName, func(t *testing.T) {
				l := build(t)
				op := l.ops[opName]
				base := len(listEntries(t, l.list))
				for _, e := range l.entries {
					mustPost(t, l.add, e, 200)
				}
				seen := listEntries(t, l.list)
				// Записи добавились подряд: первая — a, за ней b и c.
				a := slices.IndexFunc(seen, func(e map[string]any) bool {
					id := fmt.Sprint(e["domain_suffix"], e["pattern"], e["tag"])
					return strings.Contains(id, "a.example") || strings.Contains(id, "srv-a")
				})
				if len(seen) != base+3 || a < 0 {
					t.Fatalf("ждали %d записей, есть %v", base+3, seen)
				}
				l.drop(t, a, seen[a])
				before := listEntries(t, l.list)

				send := func(index int, expected map[string]any, want int) map[string]any {
					raw, _ := json.Marshal(expected)
					if op.bulk {
						raw = []byte("[" + string(raw) + "]")
					}
					return mustPost(t, op.handle, fmt.Sprintf(`{%s,"expected":%s}`, op.body(index, a+1), raw), want)
				}

				got := send(a, seen[a], http.StatusConflict)
				if got["code"] != "ENTRY_CHANGED" {
					t.Fatalf("код ошибки %v", got["code"])
				}
				// Номер за концом укоротившегося списка — то же устаревание.
				send(len(before), seen[len(before)], http.StatusConflict)
				if opName == "move" {
					// Место назначения за концом укоротившегося списка — тоже
					// устаревание; без сверки это по-прежнему ошибка ввода.
					body := op.body(a, len(before))
					raw, _ := json.Marshal(before[a])
					if got := mustPost(t, op.handle, fmt.Sprintf(`{%s,"expected":%s}`, body, raw), http.StatusConflict); got["code"] != "ENTRY_CHANGED" {
						t.Fatalf("код ошибки %v", got["code"])
					}
					if rr := perform(op.handle, http.MethodPost, "/x", "{"+body+"}"); rr.Code < 400 || rr.Code >= 500 || rr.Code == http.StatusConflict {
						t.Fatalf("без сверки: код %d %s", rr.Code, rr.Body.String())
					}
				}
				if after := listEntries(t, l.list); !reflect.DeepEqual(after, before) {
					t.Fatalf("отказ изменил список:\nбыло  %v\nстало %v", before, after)
				}

				// Та же строка, но запись прочитана заново — правка проходит.
				// Служебный флаг материализации клиент может и не видеть.
				fresh := maps.Clone(before[a])
				delete(fresh, "rule_set_ip_cidr_match_source")
				send(a, fresh, http.StatusOK)
				if after := listEntries(t, l.list); reflect.DeepEqual(after, before) {
					t.Fatalf("правка со свежей записью ничего не изменила: %v", after)
				}

				// Без поля — прежнее поведение.
				mustPost(t, op.handle, fmt.Sprintf(`{%s}`, op.body(a, a+1)), http.StatusOK)
			})
		}
	}
}

// Пачка меняется целиком или никак: одной устаревшей строки достаточно для
// отказа, верные соседние остаются с прежним выходом.
func TestBulkOutbound_OneStaleRowRefusesAll(t *testing.T) {
	for _, name := range []string{"router/rules", "fakeip/rules"} {
		t.Run(name, func(t *testing.T) {
			l := expectedLists()[name](t)
			base := len(listEntries(t, l.list))
			for _, e := range l.entries {
				mustPost(t, l.add, e, 200)
			}
			seen := listEntries(t, l.list)[base:]
			stale := maps.Clone(seen[1])
			stale["domain_suffix"] = []string{"other.example"}
			send := func(expected []map[string]any, want int) {
				raw, _ := json.Marshal(expected)
				mustPost(t, l.ops["bulk-outbound"].handle, fmt.Sprintf(`{"indices":[%d,%d,%d],"outbound":"direct","expected":%s}`, base, base+1, base+2, raw), want)
			}
			send([]map[string]any{seen[0], stale, seen[2]}, http.StatusConflict)
			if after := listEntries(t, l.list)[base:]; !reflect.DeepEqual(after, seen) {
				t.Fatalf("отказ изменил часть пачки: %v", after)
			}
			send(seen, http.StatusOK)
			for _, e := range listEntries(t, l.list)[base:] {
				if e["outbound"] != "direct" {
					t.Fatalf("выход не сменён: %v", e)
				}
			}
		})
	}
}

// Составные правила сверяются целиком: и вложенные условия, и ip_is_private.
func TestIndexedEdit_ComparesNestedMatchers(t *testing.T) {
	const logical = `{"type":"logical","mode":"or","action":"route","outbound":"old","rules":[%s,{"domain_suffix":["a.example"]}]}`
	for name, c := range map[string]struct{ stored, other string }{
		"логическое":               {fmt.Sprintf(logical, `{"ip_cidr":["192.0.2.0/24"]}`), fmt.Sprintf(logical, `{"ip_cidr":["198.51.100.0/24"]}`)},
		"ip_is_private":            {`{"action":"route","outbound":"old","ip_is_private":true}`, `{"action":"route","outbound":"old","ip_is_private":true,"port":[443]}`},
		"ip_is_private вложенное":  {fmt.Sprintf(logical, `{"ip_is_private":true}`), fmt.Sprintf(logical, `{"ip_is_private":false}`)},
		"домен рядом с приватными": {`{"action":"route","outbound":"old","domain_suffix":["a.example"],"ip_is_private":true}`, `{"action":"route","outbound":"old","domain_suffix":["a.example"]}`},
	} {
		t.Run(name, func(t *testing.T) {
			l := expectedLists()["router/rules"](t)
			index := len(listEntries(t, l.list))
			mustPost(t, l.add, c.stored, 200)
			seen, _ := json.Marshal(listEntries(t, l.list)[index])
			body := `{"index":%d,"rule":{"action":"route","outbound":"direct","domain_suffix":["new.example"]},"expected":%s}`
			update := l.ops["update"].handle
			mustPost(t, update, fmt.Sprintf(body, index, c.other), http.StatusConflict)
			mustPost(t, update, fmt.Sprintf(body, index, seen), http.StatusOK)
		})
	}
}
