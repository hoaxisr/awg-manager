package firc

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func iconStrPtr(s string) *string { return &s }

func TestGroupIconsPersistenceAndDisallowUnknownFields(t *testing.T) {
	dir := t.TempDir()
	op := NewOperator(Options{ConfigDir: dir})

	ext := ExtConfig{
		GroupIcons: map[string]string{
			"yt":     "qure:youtube#awg-tile=1a2b3c",
			"  tg  ": "  https://example.com/tg.png  ",
			"blank":  "   ",
			"   ":    "ignored",
			"ctl":    "https://bad\nline",
		},
	}
	if err := op.SaveExtConfig(ext); err != nil {
		t.Fatalf("SaveExtConfig: %v", err)
	}

	loaded := op.LoadExtConfig()
	if len(loaded.GroupIcons) != 2 {
		t.Fatalf("expected 2 cleaned group icons, got %+v", loaded.GroupIcons)
	}
	if loaded.GroupIcons["yt"] != "qure:youtube#awg-tile=1a2b3c" {
		t.Fatalf("unexpected yt icon: %q", loaded.GroupIcons["yt"])
	}
	if loaded.GroupIcons["tg"] != "https://example.com/tg.png" {
		t.Fatalf("expected trimmed tg icon, got %q", loaded.GroupIcons["tg"])
	}

	raw, err := os.ReadFile(op.extConfigPath())
	if err != nil {
		t.Fatalf("ReadFile awgm-ext.json: %v", err)
	}
	var decoded ExtConfig
	dec := json.NewDecoder(bytes.NewReader(raw))
	dec.DisallowUnknownFields()
	if err := dec.Decode(&decoded); err != nil {
		t.Fatalf("snapshot DisallowUnknownFields decode failed: %v\nJSON:\n%s", err, string(raw))
	}
	if decoded.GroupIcons["yt"] != "qure:youtube#awg-tile=1a2b3c" {
		t.Fatalf("unexpected decoded icon after snapshot parse: %+v", decoded.GroupIcons)
	}
}

func TestApplyExtConfigPreservesOmittedGroupIconsAndAllowsExplicitOverride(t *testing.T) {
	dir := t.TempDir()
	op := NewOperator(Options{
		ConfigDir:   dir,
		FircdBinary: filepath.Join(dir, "missing-fircd"),
		TunvlessBin: filepath.Join(dir, "missing-tunvless"),
		InitScript:  filepath.Join(dir, "missing-init"),
	})
	op.SetNetfilterStrictHook(func(context.Context, ExtConfig, []Group) error { return nil })
	ctx := context.Background()

	if err := op.SetGroupIcon(ctx, "grp-1", "qure:youtube"); err != nil {
		t.Fatalf("SetGroupIcon: %v", err)
	}

	// Omitting GroupIcons (nil) preserves existing GroupIcons atomically under extConfigMu.
	updated, err := op.ApplyExtConfig(ctx, ExtConfig{
		ProxyGroups: []ProxyGroup{{ID: "pg1", Name: "PG1", Interfaces: []string{"nwg0"}}},
	})
	if err != nil {
		t.Fatalf("ApplyExtConfig nil GroupIcons: %v", err)
	}
	if updated.GroupIcons["grp-1"] != "qure:youtube" {
		t.Fatalf("expected grp-1 icon preserved when omitted, got %+v", updated.GroupIcons)
	}
	if got := op.LoadExtConfig().GroupIcons["grp-1"]; got != "qure:youtube" {
		t.Fatalf("expected grp-1 icon persisted on disk, got %q", got)
	}

	// Explicit empty map clears stored GroupIcons.
	cleared, err := op.ApplyExtConfig(ctx, ExtConfig{
		ProxyGroups: []ProxyGroup{{ID: "pg1", Name: "PG1", Interfaces: []string{"nwg0"}}},
		GroupIcons:  map[string]string{},
	})
	if err != nil {
		t.Fatalf("ApplyExtConfig explicit empty GroupIcons: %v", err)
	}
	if len(cleared.GroupIcons) != 0 || len(op.LoadExtConfig().GroupIcons) != 0 {
		t.Fatalf("expected explicit empty GroupIcons to clear icons, got %+v", op.LoadExtConfig().GroupIcons)
	}
}

func TestSetGroupIconAndApplyGroupsWithLinksAndIcons(t *testing.T) {
	mockSrv, baseHandler := newMockFircHandler()
	var capturedPutBodies []string
	wrapped := http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path == "/api/v1/groups" && r.Method == http.MethodPut {
			var buf bytes.Buffer
			_, _ = buf.ReadFrom(r.Body)
			bodyBytes := buf.Bytes()
			capturedPutBodies = append(capturedPutBodies, string(bodyBytes))
			reqClone := r.Clone(r.Context())
			reqClone.Body = iconNopReadCloser{bytes.NewReader(bodyBytes)}
			baseHandler.ServeHTTP(w, reqClone)
			return
		}
		baseHandler.ServeHTTP(w, r)
	})
	srv := httptest.NewServer(wrapped)
	defer srv.Close()

	dir := t.TempDir()
	op := NewOperator(Options{
		ConfigDir:   dir,
		FircdBinary: filepath.Join(dir, "missing-fircd"),
		TunvlessBin: filepath.Join(dir, "missing-tunvless"),
		InitScript:  filepath.Join(dir, "missing-init"),
	})
	op.SetClient(NewHTTPClient(srv.URL, srv.Client()))
	op.SetNetfilterStrictHook(func(context.Context, ExtConfig, []Group) error { return nil })
	ctx := context.Background()

	if _, err := op.ApplyTunnels(ctx, []Tunnel{{ID: "t0", Device: "firc0", Enable: true}}, true); err != nil {
		t.Fatalf("ApplyTunnels: %v", err)
	}
	if err := op.SetGroupIcon(ctx, "g-preserve", "qure:telegram"); err != nil {
		t.Fatalf("SetGroupIcon g-preserve: %v", err)
	}
	if err := op.SetGroupIcon(ctx, "g-deleted", "qure:netflix"); err != nil {
		t.Fatalf("SetGroupIcon g-deleted: %v", err)
	}
	if err := op.SetGroupIcon(ctx, "g-clear", "qure:spotify"); err != nil {
		t.Fatalf("SetGroupIcon g-clear: %v", err)
	}

	submitted := []Group{
		{
			ID:        "g-set",
			Name:      "YouTube",
			Interface: GroupInterface{"firc0"},
			Enable:    true,
			IconURL:   iconStrPtr("qure:youtube"),
		},
		{
			ID:        "g-clear",
			Name:      "Spotify",
			Interface: GroupInterface{"firc0"},
			Enable:    true,
			IconURL:   iconStrPtr(""),
		},
		{
			ID:        "g-preserve",
			Name:      "Telegram",
			Interface: GroupInterface{"firc0"},
			Enable:    true,
			IconURL:   nil,
		},
	}

	updated, err := op.ApplyGroupsWithLinksAndIcons(ctx, submitted, nil)
	if err != nil {
		t.Fatalf("ApplyGroupsWithLinksAndIcons: %v", err)
	}
	if len(updated) != 3 {
		t.Fatalf("expected 3 groups, got %d", len(updated))
	}

	byID := map[string]Group{}
	for _, g := range updated {
		byID[g.ID] = g
	}
	if byID["g-set"].IconURL == nil || *byID["g-set"].IconURL != "qure:youtube" {
		t.Fatalf("expected g-set iconUrl qure:youtube, got %+v", byID["g-set"].IconURL)
	}
	if byID["g-clear"].IconURL != nil {
		t.Fatalf("expected g-clear iconUrl cleared (nil), got %q", *byID["g-clear"].IconURL)
	}
	if byID["g-preserve"].IconURL == nil || *byID["g-preserve"].IconURL != "qure:telegram" {
		t.Fatalf("expected g-preserve iconUrl preserved, got %+v", byID["g-preserve"].IconURL)
	}

	icons := op.GroupIconsMap()
	if _, exists := icons["g-deleted"]; exists {
		t.Fatalf("expected g-deleted icon pruned, got %+v", icons)
	}
	if _, exists := icons["g-clear"]; exists {
		t.Fatalf("expected g-clear icon deleted, got %+v", icons)
	}

	if len(capturedPutBodies) == 0 {
		t.Fatal("expected PutGroups request to fircd mock")
	}
	lastBody := capturedPutBodies[len(capturedPutBodies)-1]
	if strings.Contains(lastBody, "iconUrl") {
		t.Fatalf("fircd payload must strip iconUrl, got: %s", lastBody)
	}
	yamlBytes, err := os.ReadFile(filepath.Join(dir, "groups.yaml"))
	if err != nil {
		t.Fatalf("ReadFile groups.yaml: %v", err)
	}
	if strings.Contains(string(yamlBytes), "iconUrl") || strings.Contains(string(yamlBytes), "qure:youtube") {
		t.Fatalf("groups.yaml must not contain iconUrl, got:\n%s", string(yamlBytes))
	}

	// Internal ApplyGroups calls must leave existing icons intact.
	mockSrv.mu.Lock()
	plainRuntimeGroups := cloneGroups(mockSrv.groups)
	mockSrv.mu.Unlock()
	if _, err := op.ApplyGroups(ctx, plainRuntimeGroups); err != nil {
		t.Fatalf("internal ApplyGroups: %v", err)
	}
	afterInternal := op.GroupIconsMap()
	if afterInternal["g-set"] != "qure:youtube" || afterInternal["g-preserve"] != "qure:telegram" {
		t.Fatalf("internal ApplyGroups modified icons unexpectedly: %+v", afterInternal)
	}

	// Failed ApplyGroupsWithLinksAndIcons must not mutate saved GroupIcons.
	mockSrv.mu.Lock()
	mockSrv.failGroupsOnce = true
	mockSrv.mu.Unlock()
	_, err = op.ApplyGroupsWithLinksAndIcons(ctx, []Group{
		{ID: "g-set", Name: "YouTube", Interface: GroupInterface{"firc0"}, Enable: true, IconURL: iconStrPtr("https://bad.example/new.png")},
	}, nil)
	if err == nil {
		t.Fatal("expected ApplyGroupsWithLinksAndIcons error on fircd failure")
	}
	if got := op.GroupIconsMap()["g-set"]; got != "qure:youtube" {
		t.Fatalf("failed group apply mutated saved icon to %q", got)
	}
}

func TestSetGroupIconValidationAndRecoveryGuard(t *testing.T) {
	dir := t.TempDir()
	op := NewOperator(Options{ConfigDir: dir})
	ctx := context.Background()

	oversized := "https://example.com/" + strings.Repeat("a", MaxGroupIconURLLength)
	if err := op.SetGroupIcon(ctx, "", "qure:youtube"); !errors.Is(err, ErrInvalidGroupIcon) {
		t.Fatalf("expected ErrInvalidGroupIcon for empty groupId, got %v", err)
	}
	if err := op.SetGroupIcon(ctx, "g1", oversized); !errors.Is(err, ErrInvalidGroupIcon) {
		t.Fatalf("expected ErrInvalidGroupIcon for oversized iconUrl, got %v", err)
	}
	if err := op.SetGroupIcon(ctx, "g1", "https://example.com/bad\nline"); !errors.Is(err, ErrInvalidGroupIcon) {
		t.Fatalf("expected ErrInvalidGroupIcon for control char, got %v", err)
	}

	if _, err := op.ApplyGroupsWithLinksAndIcons(ctx, []Group{
		{ID: "g1", Name: "YT", Interface: GroupInterface{"direct"}, Enable: true, IconURL: iconStrPtr(oversized)},
	}, nil); !errors.Is(err, ErrInvalidGroupIcon) {
		t.Fatalf("expected ApplyGroupsWithLinksAndIcons ErrInvalidGroupIcon upfront, got %v", err)
	}

	recDir := t.TempDir()
	if err := os.WriteFile(filepath.Join(recDir, "recovery-state.json"), []byte(`{"required":true,"reason":"locked"}`), 0644); err != nil {
		t.Fatalf("write recovery-state.json: %v", err)
	}
	recOp := NewOperator(Options{ConfigDir: recDir})
	if err := recOp.SetGroupIcon(ctx, "g1", "qure:youtube"); !errors.Is(err, ErrRecoveryRequired) {
		t.Fatalf("expected ErrRecoveryRequired from SetGroupIcon, got %v", err)
	}
}

func TestStageGroupsOfflineWithLinksAndIconsAndSyncRollbackSafety(t *testing.T) {
	dir := t.TempDir()
	op := NewOperator(Options{
		ConfigDir:   dir,
		SocketPath:  filepath.Join(dir, "missing.sock"),
		FircdBinary: filepath.Join(dir, "missing-fircd"),
		TunvlessBin: filepath.Join(dir, "missing-tunvless"),
		InitScript:  filepath.Join(dir, "missing-init"),
	})
	op.SetNetfilterStrictHook(func(context.Context, ExtConfig, []Group) error { return nil })
	ctx := context.Background()

	if err := op.SaveTunnelsFile([]Tunnel{{ID: "t0", Device: "firc0", Enable: true}}); err != nil {
		t.Fatalf("SaveTunnelsFile: %v", err)
	}
	if err := op.SetGroupIcon(ctx, "g1", "qure:telegram"); err != nil {
		t.Fatalf("seed SetGroupIcon: %v", err)
	}

	updated, err := op.StageGroupsOfflineWithLinksAndIcons([]Group{
		{ID: "g1", Name: "YouTube", Interface: GroupInterface{"firc0"}, Enable: true, IconURL: iconStrPtr("qure:youtube")},
		{ID: "g2", Name: "Plain", Interface: GroupInterface{"firc0"}, Enable: true, IconURL: iconStrPtr("")},
	}, nil)
	if err != nil {
		t.Fatalf("StageGroupsOfflineWithLinksAndIcons: %v", err)
	}
	if len(updated) != 2 || updated[0].IconURL == nil || *updated[0].IconURL != "qure:youtube" {
		t.Fatalf("expected offline updated g1 icon qure:youtube, got %+v", updated)
	}
	if updated[1].IconURL != nil {
		t.Fatalf("expected offline updated g2 icon nil, got %+v", updated[1].IconURL)
	}

	yamlBytes, err := os.ReadFile(filepath.Join(dir, "groups.yaml"))
	if err != nil {
		t.Fatalf("ReadFile groups.yaml: %v", err)
	}
	if strings.Contains(string(yamlBytes), "qure:youtube") || strings.Contains(string(yamlBytes), "iconUrl") {
		t.Fatalf("offline groups.yaml must not contain iconUrl, got:\n%s", string(yamlBytes))
	}

	if err := os.Remove(op.extConfigPath()); err != nil {
		t.Fatalf("remove awgm-ext.json: %v", err)
	}
	if err := os.Mkdir(op.extConfigPath(), 0755); err != nil {
		t.Fatalf("mkdir awgm-ext.json dir: %v", err)
	}
	if err := os.WriteFile(filepath.Join(op.extConfigPath(), "keep"), []byte("1"), 0644); err != nil {
		t.Fatalf("seed non-empty dir: %v", err)
	}
	op.mutationMu.Lock()
	returnedIcons, syncErr := op.syncGroupIconsLocked([]Group{
		{ID: "g1", Name: "YouTube", Interface: GroupInterface{"firc0"}, Enable: true, IconURL: iconStrPtr("https://unpersisted.example/icon.png")},
	}, updated)
	op.mutationMu.Unlock()
	if syncErr == nil {
		t.Fatal("expected syncGroupIconsLocked write error when awgm-ext.json is a non-empty directory")
	}
	if returnedIcons["g1"] == "https://unpersisted.example/icon.png" {
		t.Fatalf("syncGroupIconsLocked must not return unpersisted icons on write failure: %+v", returnedIcons)
	}
}

func TestStageExtConfigOfflineAndUniqueNameFallback(t *testing.T) {
	dir := t.TempDir()
	op := NewOperator(Options{
		ConfigDir:   dir,
		SocketPath:  filepath.Join(dir, "missing.sock"),
		FircdBinary: filepath.Join(dir, "missing-fircd"),
		TunvlessBin: filepath.Join(dir, "missing-tunvless"),
		InitScript:  filepath.Join(dir, "missing-init"),
	})
	op.SetNetfilterStrictHook(func(context.Context, ExtConfig, []Group) error { return nil })
	ctx := context.Background()

	if err := op.SetGroupIcon(ctx, "grp-1", "qure:youtube"); err != nil {
		t.Fatalf("SetGroupIcon: %v", err)
	}

	// StageExtConfigOffline omitting GroupIcons (nil) must preserve existing icons.
	staged, err := op.StageExtConfigOffline(ctx, ExtConfig{
		ProxyGroups: []ProxyGroup{{ID: "pg1", Name: "PG1", Interfaces: []string{"nwg0"}}},
	})
	if err != nil {
		t.Fatalf("StageExtConfigOffline nil GroupIcons: %v", err)
	}
	if staged.GroupIcons["grp-1"] != "qure:youtube" || op.GroupIconsMap()["grp-1"] != "qure:youtube" {
		t.Fatalf("expected grp-1 icon preserved across StageExtConfigOffline, got %+v", op.GroupIconsMap())
	}

	// Unique-name fallback when submitted[i].ID == "".
	updated := []Group{
		{ID: "id-yt", Name: "YouTube", Interface: GroupInterface{"direct"}, Enable: true},
		{ID: "id-dup1", Name: "DupName", Interface: GroupInterface{"direct"}, Enable: true},
		{ID: "id-dup2", Name: "DupName", Interface: GroupInterface{"direct"}, Enable: true},
	}
	submitted := []Group{
		{ID: "", Name: "YouTube", IconURL: iconStrPtr("qure:youtube")},
		{ID: "", Name: "DupName", IconURL: iconStrPtr("qure:discord")},
	}
	op.mutationMu.Lock()
	icons, err := op.syncGroupIconsLocked(submitted, updated)
	op.mutationMu.Unlock()
	if err != nil {
		t.Fatalf("syncGroupIconsLocked unique-name fallback: %v", err)
	}
	if icons["id-yt"] != "qure:youtube" {
		t.Fatalf("expected id-yt matched by unique name, got %+v", icons)
	}
	if _, hasDup := icons["id-dup1"]; hasDup {
		t.Fatalf("ambiguous empty-ID name must not match multiple groups: %+v", icons)
	}

	// Explicit empty map clears icons in StageExtConfigOffline too.
	cleared, err := op.StageExtConfigOffline(ctx, ExtConfig{
		ProxyGroups: []ProxyGroup{{ID: "pg1", Name: "PG1", Interfaces: []string{"nwg0"}}},
		GroupIcons:  map[string]string{},
	})
	if err != nil {
		t.Fatalf("StageExtConfigOffline empty GroupIcons: %v", err)
	}
	if len(cleared.GroupIcons) != 0 || len(op.GroupIconsMap()) != 0 {
		t.Fatalf("expected explicit empty GroupIcons in StageExtConfigOffline to clear icons, got %+v", op.GroupIconsMap())
	}
}

type iconNopReadCloser struct{ *bytes.Reader }

func (iconNopReadCloser) Close() error { return nil }
