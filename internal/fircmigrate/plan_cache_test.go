package fircmigrate

import (
	"os"
	"path/filepath"
	"testing"
	"time"
)

// План для вкладки считается заново, только когда меняется один из файлов
// прежнего рантайма (время или размер); серверы NDMS — внутри того же снимка.
func TestRunner_PlanCachedByLiveFiles(t *testing.T) {
	dir := t.TempDir()
	reads := 0
	r := NewRunner(Deps{JournalPath: filepath.Join(t.TempDir(), "j.json"), LiveDir: dir, Read: func(d string) (Legacy, error) {
		reads++
		return ReadLegacy(d)
	}})
	write := func(name, body string, mtime time.Time) {
		t.Helper()
		p := filepath.Join(dir, name)
		if err := os.WriteFile(p, []byte(body), 0o600); err != nil {
			t.Fatal(err)
		}
		if err := os.Chtimes(p, mtime, mtime); err != nil {
			t.Fatal(err)
		}
	}
	plan := func(want int) {
		t.Helper()
		if _, err := r.PlanCached(); err != nil {
			t.Fatal(err)
		}
		if reads != want {
			t.Fatalf("чтений %d, want %d", reads, want)
		}
	}
	t0 := time.Unix(1_700_000_000, 0)
	write("groups.yaml", "groups: []\n", t0)
	plan(1)
	plan(1)
	write("groups.yaml", "groups: [ ]\n", t0) // размер
	plan(2)
	write("groups.yaml", "groups: [ ]\n", t0.Add(time.Second)) // время
	plan(3)
	write("awgm-ext.json", "{}", t0) // появился файл
	plan(4)
	for _, n := range []string{"tunnels.yaml", "firc.conf"} {
		write(n, "x: 1\n", t0)
	}
	plan(5)
	plan(5)
}
