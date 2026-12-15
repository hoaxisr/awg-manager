package routesmigrate

import (
	"encoding/json"
	"fmt"
	"reflect"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
)

func manyRules(n int) []fircpkg.NewRule {
	rs := make([]fircpkg.NewRule, n)
	for i := range rs {
		rs[i] = fircpkg.NewRule{Type: "namespace", Rule: fmt.Sprintf("host%03d.example.com", i), Enable: true}
	}
	return rs
}

func bodyLen(t *testing.T, g fircpkg.NewGroup) int {
	t.Helper()
	b, err := json.Marshal(g)
	if err != nil {
		t.Fatal(err)
	}
	return len(b)
}

func TestSplitRules_FitsWhole(t *testing.T) {
	base := fircpkg.NewGroup{Name: "g", Enable: true, Rules: manyRules(5)}
	first, rest := SplitRules(base, 2048)
	if len(first.Rules) != 5 || len(rest) != 0 {
		t.Fatalf("first=%d rest=%d", len(first.Rules), len(rest))
	}
}

func TestSplitRules_OverLimit(t *testing.T) {
	all := manyRules(200)
	base := fircpkg.NewGroup{Name: "g", Enable: true, Interface: []string{"nwg0"}, Rules: all,
		Lists: []fircpkg.NewList{{URL: "https://x/l", Interval: 86400}}}
	first, rest := SplitRules(base, 2048)
	if n := bodyLen(t, first); n > 2048 {
		t.Fatalf("first body %d > 2048", n)
	}
	if len(first.Rules) == 0 || len(rest) == 0 || len(first.Rules)+len(rest) != 200 {
		t.Fatalf("first=%d rest=%d", len(first.Rules), len(rest))
	}
	joined := append(append([]fircpkg.NewRule{}, first.Rules...), rest...)
	if !reflect.DeepEqual(joined, all) {
		t.Fatal("order changed")
	}
	if first.Name != "g" || !reflect.DeepEqual(first.Interface, base.Interface) || !reflect.DeepEqual(first.Lists, base.Lists) {
		t.Fatalf("non-rule fields lost: %+v", first)
	}
}
