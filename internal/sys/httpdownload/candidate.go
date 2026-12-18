package httpdownload

import (
	"context"
	"crypto/sha256"
	"fmt"
	"io"
	"os"
	"strings"
	"sync"
)

type contextReader struct {
	ctx context.Context
	r   io.Reader
}

func (c contextReader) Read(b []byte) (int, error) {
	if err := c.ctx.Err(); err != nil {
		return 0, err
	}
	return c.r.Read(b)
}

type verificationKey struct{}
type verification struct {
	mu            sync.Mutex
	path, hash    string
	stat          os.FileInfo
	passes, bytes int64
}

// VerificationScope is limited to one operation under the component lock.
// Only Linux can prove unchanged identity including inode change time.
func VerificationScope(ctx context.Context) context.Context {
	return context.WithValue(ctx, verificationKey{}, &verification{})
}
func Digest(ctx context.Context, path string) (string, error) {
	if e := ctx.Err(); e != nil {
		return "", e
	}
	v, _ := ctx.Value(verificationKey{}).(*verification)
	f, e := os.Open(path)
	if e != nil {
		return "", e
	}
	defer f.Close()
	var before os.FileInfo
	if v != nil {
		v.mu.Lock()
		defer v.mu.Unlock()
		before, e = f.Stat()
		if e != nil {
			return "", e
		}
		if v.path == path && v.stat != nil && sameCandidate(v.stat, before) {
			return v.hash, nil
		}
		v.passes++
		v.bytes += before.Size()
	}
	h := sha256.New()
	if _, e = io.Copy(h, contextReader{ctx, f}); e != nil {
		return "", e
	}
	sum := fmt.Sprintf("%x", h.Sum(nil))
	if v != nil {
		after, e := f.Stat()
		if e != nil {
			return "", e
		}
		if sameCandidate(before, after) {
			v.path, v.stat, v.hash = path, after, sum
		}
	}
	return sum, nil
}

// Candidate checks an existing staged file. Size alone never authorizes reuse.
func Candidate(ctx context.Context, path, sum string, size, limit int64) (bool, error) {
	if len(sum) != 64 {
		return false, nil
	}
	st, e := os.Lstat(path)
	if os.IsNotExist(e) {
		return false, nil
	}
	if e != nil {
		return false, e
	}
	if !st.Mode().IsRegular() || !ownedCandidate(st) || st.Mode().Perm()&0022 != 0 || st.Size() <= 0 || st.Size() > limit || size > 0 && st.Size() != size {
		return false, nil
	}
	got, e := Digest(ctx, path)
	return e == nil && strings.EqualFold(got, sum), e
}
