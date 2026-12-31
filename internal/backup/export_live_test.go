package backup

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"io"
	"math/rand"
	"os"
	"path/filepath"
	"testing"
)

// midwayWriter зовёт hook, когда в архив ушла уже часть большого файла.
type midwayWriter struct {
	bytes.Buffer
	hook func()
}

func (w *midwayWriter) Write(p []byte) (int, error) {
	if w.hook != nil && w.Len() > 200<<10 {
		w.hook()
		w.hook = nil
	}
	return w.Buffer.Write(p)
}

// Службы при выгрузке работают: файл, который дописывают или укорачивают, и
// файл, пропавший после чтения каталога, архив не обрывают.
func TestExportLiveFiles(t *testing.T) {
	const size = 1 << 20
	for _, tc := range []struct {
		name   string
		change func(t *testing.T, path string)
	}{
		{"grows", func(t *testing.T, path string) {
			f, err := os.OpenFile(path, os.O_APPEND|os.O_WRONLY, 0)
			if err != nil {
				t.Fatal(err)
			}
			defer f.Close()
			if _, err := f.Write(make([]byte, 4096)); err != nil {
				t.Fatal(err)
			}
		}},
		{"shrinks", func(t *testing.T, path string) {
			if err := os.Truncate(path, 0); err != nil {
				t.Fatal(err)
			}
		}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			dir := t.TempDir()
			data := make([]byte, size)
			rand.New(rand.NewSource(1)).Read(data)
			write := func(name string, b []byte) {
				if err := os.WriteFile(filepath.Join(dir, name), b, 0o600); err != nil {
					t.Fatal(err)
				}
			}
			write("a.log", data)
			write("b.dat", []byte("gone"))
			write("c.json", []byte("{}"))
			hit := false
			w := &midwayWriter{hook: func() {
				hit = true
				tc.change(t, filepath.Join(dir, "a.log"))
				if err := os.Remove(filepath.Join(dir, "b.dat")); err != nil {
					t.Fatal(err)
				}
			}}
			if err := Export(dir, "1", w); err != nil {
				t.Fatal(err)
			}
			if !hit {
				t.Fatal("файл не менялся посреди выгрузки")
			}
			gz, err := gzip.NewReader(&w.Buffer)
			if err != nil {
				t.Fatal(err)
			}
			tr := tar.NewReader(gz)
			sizes := map[string]int{}
			for {
				hdr, err := tr.Next()
				if err == io.EOF {
					break
				}
				if err != nil {
					t.Fatal(err)
				}
				b, err := io.ReadAll(tr)
				if err != nil {
					t.Fatal(err)
				}
				sizes[hdr.Name] = len(b)
			}
			if sizes["a.log"] != size || sizes["c.json"] != 2 {
				t.Fatalf("записи архива: %v", sizes)
			}
			if _, ok := sizes["b.dat"]; ok {
				t.Fatalf("исчезнувший файл в архиве: %v", sizes)
			}
		})
	}
}
