package downloader

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"

	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
)

// Each component owns one slot, on the destination filesystem. A version
// change replaces the slot. Neither signed URLs nor credentials are stored.
type partialMeta struct {
	HTTPSize bool `json:",omitempty"`
	Version  int
	SHA256   string
	Total    int64
	ETag     string
}

type partial struct {
	writeFailed, verified bool
	ignoredRanges         int
	fullResponses         int // per operation, never reset with the file
	dir                   string
	meta                  partialMeta
	size                  int64
}

// The .tmp suffix also excludes the entire directory from settings backups.
func slot(dest, purpose string) string {
	return filepath.Join(filepath.Dir(dest), fmt.Sprintf(".awgm-part-%x.tmp", sha256.Sum256([]byte(purpose))))
}

var activeSlots sync.Map
var errLongHTTPPrefix = errors.New("HTTP prefix exceeds confirmed size")
var errSizeConflict = errors.New("package Size conflicts with retained SHA256 metadata")
var errBusy = errors.New("download already in progress")

func (p *partial) lock() (func(), error) {
	if _, loaded := activeSlots.LoadOrStore(p.dir, true); loaded {
		return nil, errBusy
	}
	unlock := func() { activeSlots.Delete(p.dir) }
	if err := os.MkdirAll(filepath.Dir(p.dir), 0755); err != nil {
		unlock()
		return nil, err
	}
	if err := os.Mkdir(p.dir, 0700); err != nil && !errors.Is(err, os.ErrExist) {
		unlock()
		return nil, err
	}
	if !privateDir(p.dir) {
		unlock()
		return nil, errors.New("unsafe download directory")
	}
	closeLock, err := lockDirectory(p.dir)
	if err != nil {
		unlock()
		return nil, err
	}
	return func() { closeLock(); unlock() }, nil
}

func privateDir(dir string) bool {
	st, err := os.Lstat(dir)
	return err == nil && st.IsDir() && (runtime.GOOS == "windows" || st.Mode().Perm()&0077 == 0) && owned(st)
}

func (p *partial) path() string { return filepath.Join(p.dir, "file.part") }

func (p *partial) info() string { return filepath.Join(p.dir, "meta.json") }

// PartialBytes reports only a compatible, regular partial. It never mutates
// the cache and may be called by the installer's free-space check.
func PartialBytes(dest, purpose, sum string, total int64) int64 {
	p := partial{dir: slot(dest, purpose)}
	if !privateDir(p.dir) {
		return 0
	}
	if ok, err := p.load(sum, total, false); err != nil || !ok {
		return 0
	}
	return p.size
}

// HasStale allows the UI to offer a cleanup-and-retry action without
// pretending logical bytes are physical free space on compressed flash.
func HasStale(dest, purpose, sum string, total int64) bool {
	p := partial{dir: slot(dest, purpose)}
	if !privateDir(p.dir) {
		return false
	}
	if p.hasReplacement() {
		return true
	}
	st, e := os.Lstat(p.path())
	if e != nil || !st.Mode().IsRegular() || !owned(st) || st.Size() == 0 {
		return false
	}
	ok, e := p.load(sum, total, false)
	return e == nil && !ok
}

func DiscardStale(dest, purpose, sum string, total int64) error {
	p := partial{dir: slot(dest, purpose)}
	if _, err := os.Lstat(p.dir); errors.Is(err, os.ErrNotExist) {
		return nil
	} else if err != nil {
		return err
	}
	unlock, err := p.lock()
	if err != nil {
		return err
	}
	defer unlock()
	if e := p.clearReplacement(); e != nil {
		return e
	}
	if ok, e := p.load(sum, total, true); errors.Is(e, errLongHTTPPrefix) {
		return nil
	} else if ok || e != nil {
		return e
	}
	return p.reset()
}

// With the slot locked, anchor a pre-NTP or future timestamp once the
// clock is plausible. A status query never changes the timestamp.
func expired(path string, st os.FileInfo, locked bool) (bool, error) {
	now := time.Now()
	if now.Year() < 2024 {
		return false, nil
	}
	if st.ModTime().Year() < 2024 || st.ModTime().After(now) {
		if locked {
			return false, os.Chtimes(path, now, now)
		}
		return false, nil
	}
	return now.Sub(st.ModTime()) >= 7*24*time.Hour, nil
}

func (p *partial) load(sum string, total int64, locked bool) (bool, error) {
	return p.inspect(sum, total, locked, true)
}
func (p *partial) inspect(sum string, total int64, locked, checkAge bool) (bool, error) {
	st, err := os.Lstat(p.path())
	if errors.Is(err, os.ErrNotExist) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	if !st.Mode().IsRegular() || !owned(st) || st.Size() == 0 {
		return false, nil
	}
	if checkAge {
		if old, e := expired(p.path(), st, locked); old || e != nil {
			return false, e
		}
	}
	ms, err := os.Lstat(p.info())
	if errors.Is(err, os.ErrNotExist) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	if !ms.Mode().IsRegular() || ms.Size() > 4096 || !owned(ms) {
		return false, nil
	}
	b, err := os.ReadFile(p.info())
	if err != nil {
		return false, err
	}
	var m partialMeta
	if json.Unmarshal(b, &m) != nil || m.Version != 1 || sum == "" || !strings.EqualFold(m.SHA256, sum) || m.Total < 0 {
		return false, nil
	}
	// Only an HTTP estimate may be superseded by the package index.
	if total > 0 && m.HTTPSize {
		if st.Size() > total {
			return false, errLongHTTPPrefix
		}
		if total != m.Total {
			m.ETag = ""
		}
		m.Total = total
		m.HTTPSize = false
		if locked {
			if e := p.save(m); e != nil {
				return false, e
			}
		}
	}
	if total > 0 && (m.Total > 0 && m.Total != total || m.Total == 0 && st.Size() > total) {
		return false, errSizeConflict
	}
	if m.Total == 0 {
		m.Total = total
	}
	if m.Total > 0 && st.Size() > m.Total {
		return false, nil
	}
	p.size = st.Size()
	p.meta = m
	return true, nil
}

// AdoptLegacy migrates a matching pre-split IPK only. All callers lock
// the shared legacy slot before the per-package destination.
func AdoptLegacy(dest, oldKey, newKey, sum string, total int64) error {
	// A prefix longer than the index cannot be migrated. Leave it untouched.
	err := adoptLegacy(dest, oldKey, newKey, sum, total)
	if errors.Is(err, errLongHTTPPrefix) {
		return nil
	}
	return err
}
func adoptLegacy(dest, oldKey, newKey, sum string, total int64) error {
	old, next := partial{dir: slot(dest, oldKey)}, partial{dir: slot(dest, newKey)}
	if sum == "" || !privateDir(old.dir) || old.dir == next.dir {
		return nil
	}
	// An empty old slot must not serialize unrelated package downloads.
	if _, e := os.Lstat(old.path()); os.IsNotExist(e) {
		return nil
	}
	if ok, e := old.load(sum, total, false); !ok || e != nil {
		if e != nil {
			return e
		}
		st, e := os.Lstat(old.path())
		if os.IsNotExist(e) {
			return nil
		}
		if e != nil {
			return e
		}
		stale, e := expired(old.path(), st, false)
		if e != nil || !stale {
			return e
		}
	}
	release, e := old.lock()
	if e != nil {
		return e
	}
	defer release()
	st, e := os.Lstat(old.path())
	if os.IsNotExist(e) {
		return nil
	}
	if e != nil {
		return e
	}
	if stale, e := expired(old.path(), st, false); e != nil {
		return e
	} else if stale {
		// Only remove a regular manager-owned partial with recognizable metadata.
		ms, e := os.Lstat(old.info())
		if os.IsNotExist(e) {
			return nil
		}
		if e != nil {
			return e
		}
		if !ms.Mode().IsRegular() || !owned(ms) || ms.Size() > 4096 {
			return nil
		}
		raw, e := os.ReadFile(old.info())
		if e != nil {
			return e
		}
		var meta partialMeta
		if json.Unmarshal(raw, &meta) != nil || len(meta.SHA256) != 64 {
			return nil
		}
		if ok, e := old.inspect(meta.SHA256, 0, false, false); !ok || e != nil {
			return e
		}
		return old.reset()
	}
	if ok, e := old.load(sum, total, true); !ok || e != nil {
		return e
	}
	unlock, e := next.lock()
	if e != nil {
		return e
	}
	defer unlock()
	if ok, e := next.load(sum, total, true); ok || e != nil {
		return e
	}
	if e = next.reset(); e != nil {
		return e
	}
	if e = next.save(old.meta); e != nil {
		return e
	}
	if e = os.Rename(old.path(), next.path()); e != nil {
		return e
	}
	return old.reset()
}

func (p *partial) reset() error {
	p.meta = partialMeta{}
	p.size = 0
	for _, path := range []string{p.path(), p.info(), p.info() + ".new"} {
		if err := os.Remove(path); err != nil && !errors.Is(err, os.ErrNotExist) {
			return err
		}
	}
	return nil
}

func (p *partial) save(m partialMeta) error {
	data, err := json.Marshal(m)
	if err != nil {
		return err
	}
	tmp := p.info() + ".new"
	// A crash between Sync and Rename may leave a previous staging file.
	// Only the owner of the slot lock writes metadata.
	if err = os.Remove(tmp); err != nil && !os.IsNotExist(err) {
		return err
	}
	f, err := os.OpenFile(tmp, os.O_CREATE|os.O_EXCL|os.O_WRONLY, 0600)
	if err != nil {
		return err
	}
	if _, err = f.Write(data); err == nil {
		err = f.Sync()
	}
	if e := f.Close(); err == nil {
		err = e
	}
	if err != nil {
		return err
	}
	if err = os.Rename(tmp, p.info()); err != nil {
		return err
	}
	p.meta = m
	return nil
}

// PackagePath keeps completed packages in the private per-package slot.
// The caller validates the basename against the package name first.
func PackagePath(dest, key string) string { return filepath.Join(slot(dest, key), filepath.Base(dest)) }

// StagedPackage checks and prunes the manager-owned directory under the
// same lock as publication. Do not scan unrelated files in /opt/tmp.
func StagedPackage(ctx context.Context, dest, key, sum string, size, limit int64) (string, error) {
	p := partial{dir: slot(dest, key)}
	if _, e := os.Lstat(p.dir); os.IsNotExist(e) {
		return "", nil
	} else if e != nil {
		return "", e
	}
	unlock, e := p.lock()
	if e != nil {
		return "", e
	}
	defer unlock()
	if e := p.clearReplacement(); e != nil {
		return "", e
	}
	entries, e := os.ReadDir(p.dir)
	if e != nil {
		return "", e
	}
	var ready string
	for _, entry := range entries {
		if !strings.EqualFold(filepath.Ext(entry.Name()), ".ipk") {
			continue
		}
		st, e := entry.Info()
		if e != nil {
			return "", e
		}
		if !st.Mode().IsRegular() || !owned(st) {
			continue
		}
		path := filepath.Join(p.dir, entry.Name())
		if entry.Name() == filepath.Base(dest) {
			stale, e := expired(path, st, true)
			if e != nil {
				return "", e
			}
			if !stale {
				valid, e := httpdownload.Candidate(ctx, path, sum, 0, limit)
				if valid && size > 0 && size != st.Size() {
					return "", errors.New("package Size conflicts with verified digest")
				}
				if e != nil {
					return "", e
				}
				if valid {
					ready = path
					continue
				}
			}
		}
		if e = ctx.Err(); e != nil {
			return "", e
		}
		if e = os.Remove(path); e != nil {
			return "", e
		}
	}
	return ready, ctx.Err()
}

// LegacyPackage checks only the exact old path. A file outside our private
// directory may belong to another tool: never prune it on age alone.
func LegacyPackage(ctx context.Context, path, sum string, size, limit int64) (bool, error) {
	valid, e := httpdownload.Candidate(ctx, path, sum, 0, limit)
	if !valid || e != nil {
		return false, e
	}
	st, e := os.Lstat(path)
	if e != nil {
		return false, e
	}
	if size > 0 && size != st.Size() {
		return false, errors.New("legacy IPK size conflicts with verified digest")
	}
	stale, e := expired(path, st, false)
	return !stale && e == nil, errors.Join(e, ctx.Err())
}

// HasRemainder is read-only. Expose only files the component owns.
func HasRemainder(dest, key string) bool {
	p := partial{dir: slot(dest, key)}
	files := []string{dest}
	if privateDir(p.dir) {
		if p.hasReplacement() {
			return true
		}
		files = append(files, p.path(), p.info(), p.info()+".new")
	}
	for _, path := range files {
		if st, e := os.Lstat(path); e == nil && st.Mode().IsRegular() && owned(st) {
			return true
		}
	}
	return false
}

func (p *partial) hasReplacement() bool {
	_, e := os.Lstat(filepath.Join(p.dir, "replacement"))
	return !os.IsNotExist(e)
}

// Caller owns the private slot lock. Remove only the downloader's staging subtree.
func (p *partial) clearReplacement() error { return os.RemoveAll(filepath.Join(p.dir, "replacement")) }

func (p *partial) rollback(size int64, meta partialMeta) error {
	f, e := os.OpenFile(p.path(), os.O_WRONLY, 0)
	if e == nil {
		if e = f.Truncate(size); e == nil {
			e = f.Sync()
		}
		e = errors.Join(e, f.Close())
	}
	if e == nil {
		e = p.save(meta)
	}
	if e != nil {
		p.writeFailed = true
		return &writeError{errors.Join(e, os.Remove(p.info()))}
	}
	p.size = size
	return nil
}
