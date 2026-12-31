package tgwebproxy

import (
	"errors"
	"io/fs"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

// Новый ID проверяется по белому списку, повтор отклоняется; отказ — до записи.
func TestUpdateConfig_EndpointID(t *testing.T) {
	svc, _ := newExternalPrimaryService(t)
	cfg := externalPrimaryConfig(t, false)
	with := func(first, second string) Config {
		next := cfg
		next.Endpoints = slices.Clone(cfg.Endpoints)
		next.Endpoints[0].ID, next.Endpoints[1].ID = first, second
		return next
	}
	root := filepath.Dir(svc.tproxyDir())
	for _, c := range [][2]string{
		{"ep-1", "x/../../escaped"},
		{"ep-1", ".hidden"},
		{"ep-1", "a b"},
		{"ep-1", strings.Repeat("a", 65)},
		{"same", "same"},
		{"ep-2", ""}, // пустой второй получил бы тот же ep-2
	} {
		if err := svc.UpdateConfig(with(c[0], c[1])); !errors.As(err, new(ConfigError)) {
			t.Errorf("%q: ожидался отказ, получено %v", c, err)
		}
	}
	if err := filepath.WalkDir(root, func(path string, d fs.DirEntry, err error) error {
		if err == nil && (strings.HasPrefix(d.Name(), "config_") || strings.HasPrefix(d.Name(), "profiles_") || d.Name() == "escaped.json") {
			t.Errorf("после отказа создан %s", path)
		}
		return nil
	}); err != nil {
		t.Fatal(err)
	}
	for _, c := range [][2]string{{"ep-1", "ep-primary"}, {"", ""}, {"ep-1", strings.Repeat("a", 64)}} {
		if err := svc.UpdateConfig(with(c[0], c[1])); err != nil {
			t.Errorf("%q: %v", c, err)
		}
	}
}
