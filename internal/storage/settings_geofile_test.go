package storage

import (
	"testing"
)

func TestGeoFileSettings_RoundTrip(t *testing.T) {
	dir := t.TempDir()
	s := NewSettingsStore(dir)
	if _, err := s.Load(); err != nil {
		t.Fatalf("load: %v", err)
	}
	cur, _ := s.Get()
	cur.GeoFile = GeoFileSettings{AutoRefreshEnabled: true, RefreshIntervalHours: 6, RefreshMode: "interval"}
	if err := s.save(cur); err != nil {
		t.Fatalf("save: %v", err)
	}
	s2 := NewSettingsStore(dir)
	got, err := s2.Load()
	if err != nil {
		t.Fatalf("reload: %v", err)
	}
	if !got.GeoFile.AutoRefreshEnabled || got.GeoFile.RefreshIntervalHours != 6 {
		t.Fatalf("geoFile not persisted: %+v", got.GeoFile)
	}
}
