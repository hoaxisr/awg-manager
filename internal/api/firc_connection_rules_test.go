package api

import (
	"context"
	"encoding/json"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"net/http/httptest"
	"strings"
	"testing"
)

type flowStore struct {
	group  fircpkg.GroupDetail
	writes int
	drift  bool
}

func (s *flowStore) GroupsWithRules(context.Context) ([]fircpkg.GroupDetail, error) {
	return []fircpkg.GroupDetail{s.group}, nil
}
func (s *flowStore) AddGroupRule(_ context.Context, id string, r fircpkg.NewRule) error {
	s.writes++
	if id != s.group.ID {
		panic("wrong group")
	}
	s.group.Rules = append(s.group.Rules, fircpkg.GroupRule{Type: r.Type, Rule: r.Rule})
	if s.drift {
		s.group.Name = "changed"
	}
	return nil
}
func TestGuardGroupWrite(t *testing.T) {
	for _, test := range []struct {
		name           string
		change         func(*flowStore)
		status, writes int
	}{
		{"save", func(*flowStore) {}, 200, 1},
		{"drift", func(s *flowStore) { s.drift = true }, 409, 1},
		{"disabled", func(s *flowStore) { v := false; s.group.Enable = &v }, 409, 0},
		{"changed", func(s *flowStore) { s.group.Interface = []string{"other"} }, 409, 0},
		{"sync", func(s *flowStore) { s.group.Lists[0].LastUpdate++ }, 200, 1},
	} {
		t.Run(test.name, func(t *testing.T) {
			s := &flowStore{group: fircpkg.GroupDetail{ID: "test", Interface: []string{"wan"}, Lists: []fircpkg.GroupList{{ID: "list"}}}}
			h := FircFlowHandler{Store: s, Guard: func(id, engine, kind, value string) bool { return id == "one" && engine == "firc" }, Active: func(context.Context) bool { return true }}
			body, _ := json.Marshal(FircFlowEdit{FlowID: "one", Group: "test", Revision: flowGroup(s.group).Revision, Kind: "domain", Value: "example.org"})
			test.change(s)
			save := func() int {
				w := httptest.NewRecorder()
				h.Save(w, httptest.NewRequest("POST", "/", strings.NewReader(string(body))))
				return w.Code
			}
			if status := save(); status != test.status || s.writes != test.writes {
				t.Fatal(status, s.writes)
			}
			if save() != 409 || s.writes != test.writes {
				t.Fatal("stale edit replayed")
			}
		})
	}
}
func TestGroupCoverage(t *testing.T) {
	off := false
	g := fircpkg.GroupDetail{Rules: []fircpkg.GroupRule{{Rule: "site.example.org", Type: "domain", Enable: &off}, {Rule: "EXAMPLE.org.", Type: "namespace", Proto: "tcp", Ports: "443"}}}
	target := fircpkg.NewRule{Type: "domain", Rule: "site.example.org"}
	if groupConflict(g, target) != "FLOW_PARTIAL" {
		t.Fatal("restricted")
	}
	g.Rules = append(g.Rules, fircpkg.GroupRule{Rule: "example.org", Type: "namespace"})
	if groupConflict(g, target) != "FLOW_DUPLICATE" {
		t.Fatal("full")
	}
	g.Rules = []fircpkg.GroupRule{{Rule: "10.1.0.0/16", Type: "subnet"}}
	if groupConflict(g, fircpkg.NewRule{Type: "subnet", Rule: "10.1.1.1/32"}) != "FLOW_DUPLICATE" {
		t.Fatal("network")
	}
}
