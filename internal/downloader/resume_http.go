package downloader

import (
	"bufio"
	"bytes"
	"context"
	"errors"
	"fmt"
	"io"
	"mime"
	"net/http"
	"os"
	"strconv"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/sys/httpclient"
)

var errNextRange = errors.New("complete range, more bytes available")

var errRestart = errors.New("incompatible response to range request")

func rangeNumber(s string) (int64, bool) {
	n, e := strconv.ParseUint(s, 10, 63)
	return int64(n), e == nil
}

// Only single byte ranges with a known complete length can be appended.
func contentRange(raw string, offset int64) (end, total int64, ok bool) {
	unit, span, _ := strings.Cut(raw, " ")
	pair, size, _ := strings.Cut(span, "/")
	left, right, _ := strings.Cut(pair, "-")
	start, a := rangeNumber(left)
	end, b := rangeNumber(right)
	total, c := rangeNumber(size)
	return end, total, strings.EqualFold(unit, "bytes") && a && b && c && start == offset && end >= start && end < total
}

func strongETag(v string) string {
	if len(v) < 2 || len(v) > 512 || v[0] != '"' || v[len(v)-1] != '"' {
		return ""
	}
	for _, c := range []byte(v[1 : len(v)-1]) {
		if c < 0x21 || c == '"' || c >= 0x7f {
			return ""
		}
	}
	return v
}

// fetch owns one response. Only network failures are retryable. Filesystem
// errors propagate directly, including delayed write errors from Sync/Close.
func (p *partial) fetch(ctx context.Context, client *http.Client, r FileRequest, policy ResumePolicy) (bool, time.Duration, error) {
	ctx, cancel := context.WithCancelCause(ctx)
	defer cancel(nil)
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, r.URL, nil)
	if err != nil {
		return false, 0, err
	}
	if r.RedirectGuard != nil {
		client.CheckRedirect = httpclient.RedirectPolicy(httpclient.MaxRedirectHops, r.RedirectGuard)
	}
	if r.Headers != nil {
		req.Header = r.Headers.Clone()
	}
	if r.UserAgent != "" {
		req.Header.Set("User-Agent", r.UserAgent)
	}
	req.Header.Set("Accept-Encoding", "identity")
	req.Header.Del("If-Range")
	req.Header.Del("Range")
	if p.size > 0 {
		// Without a strong validator the final pinned digest is still mandatory.
		// A Last-Modified date alone does not establish a strong validator.
		req.Header.Set("Range", fmt.Sprintf("bytes=%d-", p.size))
		if etag := strongETag(p.meta.ETag); etag != "" {
			req.Header.Set("If-Range", etag)
		}
	}
	// The lease owns this transport exclusively.
	if tr, ok := client.Transport.(*http.Transport); ok {
		tr.ResponseHeaderTimeout = 30 * time.Second
	}
	resp, err := client.Do(req)
	if err != nil {
		return retryNetwork(err), 0, networkError(err)
	}
	defer resp.Body.Close()
	if resp.StatusCode == 416 && p.size > 0 {
		if resp.Header.Get("Content-Range") == fmt.Sprintf("bytes */%d", p.size) && (p.meta.Total == 0 || p.meta.Total == p.size) {
			return false, 0, nil
		}
		return false, 0, errRestart
	}
	if resp.StatusCode != 200 && resp.StatusCode != 206 {
		return retryStatus(resp.StatusCode), retryAfter(resp.Header.Get("Retry-After")), statusError(resp.StatusCode)
	}
	typ, _, _ := mime.ParseMediaType(resp.Header.Get("Content-Type"))
	if enc := resp.Header.Get("Content-Encoding"); (enc != "" && !strings.EqualFold(enc, "identity")) || typ == "multipart/byteranges" {
		return false, 0, errors.New("unexpected download encoding")
	}
	var body io.Reader = &idleReader{Reader: resp.Body, ctx: ctx, cancel: cancel, idle: policy.IdleTimeout}
	size := resp.ContentLength
	etag := strongETag(resp.Header.Get("ETag"))
	if resp.StatusCode == 206 {
		end, total, ok := contentRange(resp.Header.Get("Content-Range"), p.size)
		if p.size == 0 {
			return false, 0, errors.New("unsolicited partial response")
		}
		if !ok || len(resp.Header.Values("Content-Range")) != 1 || p.meta.Total > 0 && total != p.meta.Total ||
			(p.meta.ETag != "" && resp.Header.Get("ETag") != "" && etag != p.meta.ETag) {
			return false, 0, errRestart
		}
		n := end - p.size + 1
		if size >= 0 && size != n {
			return false, 0, errRestart
		}
		if total > r.MaxFileBytes {
			return false, 0, errors.New("file exceeds limit")
		}
		size = n
		if p.meta.Total == 0 {
			// Persist a newly learned size before appending. An ETag first
			// seen here cannot authenticate the prefix from the previous GET.
			meta := p.meta
			meta.Total = total
			meta.HTTPSize = true
			if err = p.save(meta); err != nil {
				return false, 0, err
			}
		}
	} else {
		if size > r.MaxFileBytes {
			return false, 0, errors.New("file exceeds limit")
		}
		if size == 0 {
			return true, 0, io.ErrUnexpectedEOF
		}
		if policy.ExpectedSize > 0 && size >= 0 && size != policy.ExpectedSize {
			return false, 0, errors.New("unexpected file size")
		}
		// Every full response is limited to one artifact. Bound ignored
		// ranges independently of the consecutive network failure budget.
		if p.fullResponses >= 3 || (p.size > 0 && p.ignoredRanges >= 2) {
			return false, 0, p.interrupted(errors.New("server repeatedly returned a full body instead of a range"))
		}
		// Do not consume a body credit on a header-only connection failure.
		reader := bufio.NewReader(body)

		_, peekErr := reader.Peek(1)

		if peekErr != nil {
			if peekErr == io.EOF {
				peekErr = io.ErrUnexpectedEOF
			}
			return true, 0, peekErr
		}
		body = reader
		p.fullResponses++
		if p.size > 0 {
			p.ignoredRanges++
		}
		if policy.BeforeFull != nil {
			if err = policy.BeforeFull(); err != nil {
				return false, 0, err
			}
		}
		if policy.CheckSpace != nil {
			if err = policy.CheckSpace(p.size); err != nil {
				return false, 0, err
			}
		}
		total := max(size, policy.ExpectedSize)
		if p.size > 0 {
			// A 200 fallback may be the only available source. Compare, do not
			// overwrite a usable prefix before the server has retransmitted it.
			if size >= 0 && size < p.size {
				return false, 0, errRestart
			}
			if retry, e := p.comparePrefix(body); e != nil {
				return retry, 0, e
			}
			if size >= 0 {
				size -= p.size
			}
			// A fresh full response supersedes old HTTP estimates, even
			// without Content-Length. Keep a trusted manifest size.
			if total == 0 && !p.meta.HTTPSize {
				total = p.meta.Total
			}
		}
		if err = p.save(partialMeta{Version: 1, SHA256: policy.ExpectedSHA256, Total: total, HTTPSize: policy.ExpectedSize == 0, ETag: etag}); err != nil {
			return false, 0, err
		}
	}
	flags := os.O_WRONLY | os.O_APPEND
	if p.size == 0 {
		flags |= os.O_CREATE | os.O_EXCL
	}
	f, err := os.OpenFile(p.path(), flags, 0600)
	if err != nil {
		return false, 0, err
	}
	start := p.size
	retry, err := p.transfer(body, f, size, r)
	return p.finishTransfer(f, retry, err, start)
}

type syncedWriter interface {
	Sync() error
	Close() error
}

func (p *partial) finishTransfer(f syncedWriter, retry bool, err error, start int64) (bool, time.Duration, error) {
	syncErr := f.Sync()
	closeErr := f.Close()
	if syncErr != nil || closeErr != nil || p.writeFailed {
		p.writeFailed = true
		cause := errors.Join(syncErr, closeErr, err)
		// A previous response was synced separately. Only credit its prefix
		// after truncation, sync and close have all succeeded.
		if start > 0 {
			file, e := os.OpenFile(p.path(), os.O_WRONLY, 0)
			if e == nil {
				if e = file.Truncate(start); e == nil {
					e = file.Sync()
				}
				e = errors.Join(e, file.Close())
			}
			if e == nil {
				p.size = start
				p.writeFailed = false
				return false, 0, &writeError{cause}
			}
			cause = errors.Join(cause, e)
		}
		// Invalidate metadata even if unlinking the payload fails.
		if e := os.Remove(p.info()); e != nil && !os.IsNotExist(e) {
			cause = errors.Join(cause, e)
		}
		return false, 0, &writeError{errors.Join(cause, p.reset())}
	}
	return retry, 0, err
}

func (p *partial) transfer(body io.Reader, f io.Writer, size int64, r FileRequest) (bool, error) {
	limit := r.MaxFileBytes
	if p.meta.Total > 0 {
		limit = p.meta.Total
	}
	if size >= 0 {
		limit = min(limit, p.size+size)
	}

	buf := make([]byte, 32<<10)
	var last time.Time
	nextCheck := p.size
	for {
		n, readErr := body.Read(buf)
		if n > 0 {

			if int64(n) > limit-p.size {
				p.writeFailed = true
				return false, errors.New("response exceeds download limit")
			}
			if r.Resume != nil && r.Resume.CheckSpace != nil && p.size >= nextCheck {
				if e := r.Resume.CheckSpace(p.size); e != nil {
					return false, e
				}
				nextCheck = p.size + (1 << 20)
			}
			written, err := f.Write(buf[:n])
			p.size += int64(written)
			if err != nil || written != n {
				p.writeFailed = true
			}
			if err != nil {
				return false, err
			}
			if written != n {
				return false, io.ErrShortWrite
			}
			if r.Progress != nil && time.Since(last) >= 200*time.Millisecond {
				r.Progress(p.size, p.meta.Total)
				last = time.Now()
			}
		}
		if readErr == io.EOF {
			if size >= 0 && p.size == limit && limit < p.meta.Total {
				return false, errNextRange
			}
			if size >= 0 && p.size != limit || p.meta.Total > 0 && p.size != p.meta.Total {
				return true, io.ErrUnexpectedEOF
			}
			return false, nil
		}
		if readErr != nil {
			return true, readErr
		}
	}
}

func (p *partial) comparePrefix(body io.Reader) (bool, error) {
	file, e := os.Open(p.path())
	if e != nil {
		return false, e
	}
	defer file.Close()
	var remote, local [16 << 10]byte

	for left := p.size; left > 0; {
		n, err := body.Read(remote[:min(left, int64(len(remote)))])
		if n > 0 {

			if _, e := io.ReadFull(file, local[:n]); e != nil {
				return false, e
			}
			if !bytes.Equal(local[:n], remote[:n]) {
				return false, errRestart
			}
			left -= int64(n)
		}
		if err != nil && left > 0 {
			if err == io.EOF {
				err = io.ErrUnexpectedEOF
			}
			return true, err
		}
	}
	return false, nil
}

// Only time the blocking network read. A timer that already fired is never
// reused for a subsequent read, even if cancellation races with a final byte.
type idleReader struct {
	io.Reader
	ctx    context.Context
	cancel context.CancelCauseFunc
	idle   time.Duration
	timer  *time.Timer
}

var errIdle = fmt.Errorf("response body idle: %w", context.DeadlineExceeded)

func (r *idleReader) Read(b []byte) (int, error) {
	if r.timer == nil {
		r.timer = time.AfterFunc(r.idle, func() { r.cancel(errIdle) })
	} else {
		r.timer.Reset(r.idle)
	}
	n, e := r.Reader.Read(b)
	if !r.timer.Stop() {
		r.cancel(errIdle)
		return n, context.Cause(r.ctx)
	}
	return n, e
}
