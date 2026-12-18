package downloader

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"errors"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/sys/routerinfo"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"syscall"
	"time"

	"github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
)

// ResumePolicy is opt-in for immutable artifacts. A trusted expected digest
// is mandatory. Zero timeouts and attempt counts select the defaults.
type ResumePolicy struct {
	CheckSpace     func(int64) error // bytes already present in the file being written
	BeforeFull     func() error      // recheck capacity before modifying a prefix
	StagePackage   bool              // publish in the private slot for later reuse
	StorageKey     string            // defaults to Purpose
	ExpectedSHA256 string
	ExpectedSize   int64
	IdleTimeout    time.Duration
	MaxAttempts    int
	OnRetry        func(downloaded, total int64)
	OnWait         func(downloaded, total, delayMs int64)
	wait           func(context.Context, time.Duration) error
}

// ErrPartial indicates a reusable prefix after an interrupted transfer.
var ErrPartial = errors.New("partial download saved")

const ArtifactTimeout = httpdownload.ArtifactTimeout

// ChecksumError allows adapters to retain their existing mismatch diagnostics.
type ChecksumError struct{ Got, Want string }

func (e *ChecksumError) Error() string {
	return fmt.Sprintf("download sha256 mismatch: got %s, want %s", e.Got, e.Want)
}

func (s *Service) resume(ctx context.Context, r FileRequest) (res FileResult, retErr error) {
	policy := *r.Resume
	sum, err := hex.DecodeString(policy.ExpectedSHA256)
	if err != nil || len(sum) != sha256.Size || r.Purpose == "" || policy.ExpectedSize < 0 || policy.ExpectedSize > r.MaxFileBytes ||
		(r.Method != "" && r.Method != http.MethodGet) || r.Body != nil || len(r.AllowedStatus) > 0 {
		return res, errors.New("invalid resumable download parameters")
	}
	if policy.IdleTimeout <= 0 {
		policy.IdleTimeout = 90 * time.Second
	}
	if policy.MaxAttempts <= 0 {
		policy.MaxAttempts = 8
	}
	timeout := r.Timeout
	if timeout <= 0 {
		timeout = ArtifactTimeout
	}
	ctx, cancel := context.WithTimeout(ctx, timeout)
	defer cancel()
	if err := ctx.Err(); err != nil {
		return res, err
	}
	key := policy.StorageKey
	if key == "" {
		key = r.Purpose
	}
	p := partial{dir: slot(r.DestPath, key)}
	unlock, err := p.lock()
	if err != nil {
		return res, err
	}
	defer unlock()
	defer func() {
		if retErr != nil {
			retErr = p.failure(retErr, policy)
			if f, ok := retErr.(*httpdownload.Failure); ok {
				res.Size = f.Downloaded
			} else {
				res.Size = 0
			}
		}
	}()
	compatible, err := p.load(policy.ExpectedSHA256, policy.ExpectedSize, true)
	replaceLong := errors.Is(err, errLongHTTPPrefix)
	if err != nil && !replaceLong {
		return res, err
	}
	if !replaceLong && (!compatible || p.size > r.MaxFileBytes || p.meta.Total > r.MaxFileBytes) {
		if err = p.reset(); err != nil {
			return res, err
		}
	}
	var selected Route
	var localDigest string
	if p.size > 0 && p.meta.Total == 0 {
		// Older indexes may have no Size. Check the existing prefix once.
		sum, e := httpdownload.Digest(ctx, p.path())
		if e != nil {
			return res, e
		}
		if strings.EqualFold(sum, policy.ExpectedSHA256) {
			localDigest = sum
			p.meta.Total = p.size
		}
	}
	cleanRetry := false
	var original *partial
	// A malformed range or divergent 200 does not invalidate local bytes.
	// Keep the original slot locked until the independent replacement is published.
	replacement := filepath.Join(p.dir, "replacement")
	if err := p.clearReplacement(); err != nil {
		return res, err
	}
	defer func() {
		if original != nil {
			if retErr != nil {
				p = *original
				res.Size = p.size
			} else {
				_ = original.reset()
			}
			if err := os.RemoveAll(replacement); err != nil && retErr != nil {
				retErr = errors.Join(retErr, &writeError{err})
			}
		}
	}()
	startClean := func() error {
		if policy.BeforeFull != nil {
			if e := policy.BeforeFull(); e != nil {
				return e
			}
		}
		if policy.CheckSpace != nil && policy.ExpectedSize > 0 {
			if e := policy.CheckSpace(0); e != nil {
				return e
			}
		} else if free, ok := routerinfo.FreeBytes(p.dir); ok {
			need := policy.ExpectedSize
			if need <= 0 {
				need = r.MaxFileBytes
			}
			if free < need {
				return syscall.ENOSPC
			}
		}
		if e := os.Mkdir(replacement, 0700); e != nil {
			return e
		}
		saved := p
		original = &saved
		p = partial{dir: replacement, fullResponses: saved.fullResponses, ignoredRanges: saved.ignoredRanges}
		return nil
	}
	if replaceLong {
		if err = startClean(); err != nil {
			return res, err
		}
		cleanRetry = true
	}
	failures, segments := 0, 0
	// The credit watermark survives a server restarting the body at zero.
	credited := p.size
	if policy.wait == nil {
		policy.wait = sleepRetry
	}
	for {
		if err := ctx.Err(); err != nil {
			return res, err
		}
		err = nil
		start := p.size
		prior := p.meta
		var wait time.Duration
		var retry bool
		// A crash can leave a complete file just before verification and rename.
		if p.size == 0 || p.size != p.meta.Total {
			if selected.Tag == "" { // Freeze the selected route. Resolve its current interface/port anew
				// for every attempt, without falling back to another outbound.
				route := r.RouteOverride
				if (route == nil || strings.TrimSpace(route.Tag) == "") && s.routeProv != nil {
					route, err = s.routeProv.GetDownloadRoute(ctx)
					if err != nil {
						return res, fmt.Errorf("load download route settings: %w", err)
					}
				}
				selected = Route{Tag: "direct", Kind: "direct"}
				if route != nil && strings.TrimSpace(route.Tag) != "" {
					selected = *route
				}
			}
			res.Route = describeRouteWithProvider(ctx, nil, &selected)
			var lease *Lease
			lease, err = s.resolveClient(ctx, &selected, &selected)
			if err != nil {
				var permanent routeConfigurationError
				retry = !errors.As(err, &permanent)
			} else {
				res.Route = lease.Route
				retry, wait, err = p.fetch(ctx, lease.Client, r, policy)
				lease.Close()
			}
		}
		res.Size = p.size
		var write *writeError
		if errors.As(err, &write) {
			return res, errors.Join(err, ctx.Err())
		}
		if ctx.Err() != nil {
			return res, p.interrupted(ctx.Err())
		}
		if errors.Is(err, errNextRange) {
			// Allow 128 MiB at 32 KiB per response, but bound tiny-range loops.
			segments++
			if segments >= 4096 || p.size <= start {
				return res, p.interrupted(errors.New("range request limit reached"))
			}
			continue
		}
		if errors.Is(err, errRestart) {
			if cleanRetry || p.size == 0 {
				return res, err
			}
			cleanRetry = true
			if e := startClean(); e != nil {
				return res, e
			}
			continue
		}
		if err == nil {
			got := localDigest
			localDigest = ""
			var e error
			if got == "" {
				got, e = httpdownload.Digest(ctx, p.path())
			}
			if e != nil {
				return res, e
			}
			if strings.EqualFold(got, policy.ExpectedSHA256) {
				p.verified = true
				if err = ctx.Err(); err != nil {
					return res, err
				}
				mode := r.Mode
				if mode == 0 {
					mode = 0644
				}
				if err = os.Chmod(p.path(), mode); err != nil {
					return res, err
				}
				if policy.StagePackage {
					r.DestPath = PackagePath(r.DestPath, key)
				}
				if err = os.Rename(p.path(), r.DestPath); err != nil {
					return res, err
				}
				if dir, e := os.Open(filepath.Dir(r.DestPath)); e == nil {
					_ = dir.Sync()
					_ = dir.Close()
				}
				_ = os.Remove(p.info())
				res.Path = r.DestPath
				if r.Progress != nil {
					r.Progress(p.size, p.size)
				}
				return res, nil
			}
			if start > 0 && !cleanRetry && (start < p.size || (start == p.size && policy.ExpectedSize == 0 && (prior.Total == 0 || prior.HTTPSize))) {
				if e := p.rollback(start, prior); e != nil {
					return res, e
				}
				cleanRetry = true
				if e := startClean(); e != nil {
					return res, e
				}
				continue
			}
			if err = p.reset(); err != nil {
				return res, err
			}
			if start == 0 || cleanRetry {
				return res, &ChecksumError{Got: got, Want: policy.ExpectedSHA256}
			}
			cleanRetry = true
			continue
		}
		if !retry {
			return res, fmt.Errorf("download via %s: %w", res.Route.DisplayName(), err)
		}
		// Tiny responses must not keep an otherwise failing transfer alive.
		if p.size-credited >= 256<<10 {
			credited = p.size
			failures = 0
		}
		failures++
		if failures >= policy.MaxAttempts {
			if wait > 0 {
				err = &retryBudgetError{cause: err, after: wait}
			}
			return res, p.interrupted(fmt.Errorf("download via %s interrupted: %w", res.Route.DisplayName(), err))
		}
		delay := retryDelay(failures, wait)
		if deadline, ok := ctx.Deadline(); ok && time.Until(deadline) <= delay {
			return res, p.interrupted(&retryBudgetError{cause: err, after: wait, delay: delay})
		}
		if policy.OnWait != nil {
			policy.OnWait(p.size, p.meta.Total, delay.Milliseconds())
		}
		if policy.OnRetry != nil {
			policy.OnRetry(p.size, p.meta.Total)
		}
		if err = policy.wait(ctx, delay); err != nil {
			return res, p.interrupted(err)
		}
	}
}

func (p *partial) interrupted(err error) error {
	return &interruption{err}
}

type interruption struct{ error }

func (e *interruption) Unwrap() error { return e.error }
