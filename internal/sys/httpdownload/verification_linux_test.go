package httpdownload

import (
	"context"
	"os"
	"path/filepath"
	"testing"
)

func TestScopedDigest(t *testing.T) {
	path := filepath.Join(t.TempDir(), "candidate")
	ctx := VerificationScope(context.Background())
	v := ctx.Value(verificationKey{}).(*verification)
	for _, s := range []string{"abc", "def"} {
		if e := os.WriteFile(path+".new", []byte(s), 0600); e != nil {
			t.Fatal(e)
		}
		if e := os.Rename(path+".new", path); e != nil {
			t.Fatal(e)
		}
		want, _ := Digest(context.Background(), path)
		for range 2 {
			if got, e := Digest(ctx, path); e != nil || got != want {
				t.Fatal(got, e)
			}
		}
	}
	t.Log(v.passes, v.bytes)
	if v.passes != 2 || v.bytes != 6 {
		t.Fatal(v.passes, v.bytes)
	}
}
