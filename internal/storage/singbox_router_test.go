package storage

import (
	"testing"
)

func TestSettingsDefaultsContainSingboxRouter(t *testing.T) {
	dir := t.TempDir()
	store := NewSettingsStore(dir)
	s, err := store.Load()
	if err != nil {
		t.Fatal(err)
	}
	if s.SingboxRouter.Enabled {
		t.Error("default Enabled should be false")
	}
	if s.SingboxRouter.PolicyName != "" {
		t.Errorf("default PolicyName should be empty, got %q", s.SingboxRouter.PolicyName)
	}
}
