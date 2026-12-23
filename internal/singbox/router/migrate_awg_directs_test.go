package router

import (
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func writeSlotCopy(t *testing.T, dir, rel, body string) {
	t.Helper()
	p := filepath.Join(dir, rel)
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
}

// R1: direct-выход прежних версий в 20/21 (все копии) с тегом из 15-awg.json
// снимается (ссылки слота на тот же тег уйдут в 15); direct на интерфейс
// каталога AWG с другим тегом остаётся с предупреждением; прочее не трогается.
func TestStripLegacyAWGDirects(t *testing.T) {
	dir := t.TempDir()
	body := `{"outbounds":[
	  {"type":"direct","tag":"awg-nl","bind_interface":"nwg0"},
	  {"type":"direct","tag":"my-de","bind_interface":"nwg5"},
	  {"type":"direct","tag":"wan","bind_interface":"eth3"},
	  {"type":"selector","tag":"awg-nl-group","outbounds":["awg-nl"],"x_unknown":1}
	],"route":{"rules":[{"outbound":"awg-nl"}]}}`
	for _, rel := range []string{"20-router.json", "disabled/21-fakeip.json", "pending/20-router.json"} {
		writeSlotCopy(t, dir, rel, body)
	}
	writeSlotCopy(t, dir, "90-user.json", body)
	isAWG := func(n string) bool { return n == "nwg0" || n == "nwg5" }

	removed, kept, err := StripLegacyAWGDirects(dir, []string{"awg-nl"}, isAWG)
	if err != nil {
		t.Fatal(err)
	}
	wantRemoved := []string{"20-router.json: awg-nl", "pending/20-router.json: awg-nl", "disabled/21-fakeip.json: awg-nl"}
	if !slices.Equal(removed, wantRemoved) {
		t.Fatalf("removed = %v", removed)
	}
	wantKept := []string{"20-router.json: my-de (nwg5)", "pending/20-router.json: my-de (nwg5)", "disabled/21-fakeip.json: my-de (nwg5)"}
	if !slices.Equal(kept, wantKept) {
		t.Fatalf("kept = %v", kept)
	}
	for _, rel := range []string{"20-router.json", "disabled/21-fakeip.json", "pending/20-router.json"} {
		raw, _ := os.ReadFile(filepath.Join(dir, rel))
		got := string(raw)
		if strings.Contains(got, `"bind_interface": "nwg0"`) {
			t.Errorf("%s: awg-nl остался:\n%s", rel, got)
		}
		for _, keep := range []string{`"my-de"`, `"wan"`, `"awg-nl-group"`, `"x_unknown"`, `"outbound": "awg-nl"`} {
			if !strings.Contains(got, keep) {
				t.Errorf("%s: %s пропал:\n%s", rel, keep, got)
			}
		}
	}
	if raw, _ := os.ReadFile(filepath.Join(dir, "90-user.json")); string(raw) != body {
		t.Errorf("90-user.json тронут")
	}

	// Повтор — нечего снимать, файлы не пишутся.
	st, _ := os.Stat(filepath.Join(dir, "20-router.json"))
	removed, _, err = StripLegacyAWGDirects(dir, []string{"awg-nl"}, isAWG)
	if err != nil || len(removed) != 0 {
		t.Fatalf("повтор: removed=%v err=%v", removed, err)
	}
	if st2, _ := os.Stat(filepath.Join(dir, "20-router.json")); !st2.ModTime().Equal(st.ModTime()) {
		t.Error("повтор переписал файл")
	}
}

// Битая копия — ошибка и никакой записи ни в одну копию (повтор на следующем
// старте); каталог AWG не задан — только снятие дублей тега.
func TestStripLegacyAWGDirects_BrokenCopyWritesNothing(t *testing.T) {
	dir := t.TempDir()
	body := `{"outbounds":[{"type":"direct","tag":"awg-nl","bind_interface":"nwg0"}]}`
	writeSlotCopy(t, dir, "20-router.json", body)
	writeSlotCopy(t, dir, "pending/21-fakeip.json", `{"outbounds":[`)
	if _, _, err := StripLegacyAWGDirects(dir, []string{"awg-nl"}, nil); err == nil {
		t.Fatal("ждали ошибку")
	}
	if raw, _ := os.ReadFile(filepath.Join(dir, "20-router.json")); string(raw) != body {
		t.Fatalf("20-router.json переписан:\n%s", raw)
	}
	writeSlotCopy(t, dir, "pending/21-fakeip.json", `{"outbounds":[{"type":"direct","tag":"x","bind_interface":"nwg0"}]}`)
	removed, kept, err := StripLegacyAWGDirects(dir, []string{"awg-nl"}, nil)
	if err != nil || len(removed) != 1 || len(kept) != 0 {
		t.Fatalf("removed=%v kept=%v err=%v", removed, kept, err)
	}
}
