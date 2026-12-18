package downloader

import (
	"context"
	"errors"
	"fmt"
	"syscall"
	"time"

	"github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
)

type writeError struct{ error }

func (e *writeError) Unwrap() error { return e.error }

type statusError int

func (e statusError) Error() string { return fmt.Sprintf("HTTP status %d", int(e)) }

// Inspect the final files while still holding the slot. The last callback
// may have reported bytes that failed to reach disk.
func (p *partial) failure(cause error, policy ResumePolicy) error {
	var interrupted *interruption
	f := &httpdownload.Failure{Cause: cause, Reason: "transfer", Retryable: errors.As(cause, &interrupted)}
	var status statusError
	var budget *retryBudgetError
	var config routeConfigurationError
	var write *writeError
	if errors.As(cause, &status) {
		f.HTTPStatus = int(status)
		f.Reason = "http"
		f.Retryable = retryStatus(int(status))
	}
	if errors.As(cause, &budget) && budget.after > 0 {
		f.RetryAfterSeconds = int64((budget.after-1)/time.Second) + 1
	}
	switch {
	case errors.Is(cause, errSizeConflict):
		f.Reason = "size_conflict"
		f.Retryable = false
	case errors.Is(cause, syscall.ENOSPC):
		f.Reason = "no_space"
		f.Retryable = false
	case errors.As(cause, &write):
		f.Reason = "write"
		f.Retryable = false
	case errors.Is(cause, context.Canceled):
		f.Reason = "canceled"
		f.Retryable = true
	case errors.Is(cause, context.DeadlineExceeded):
		f.Reason = "timeout"
		f.Retryable = true
	case errors.As(cause, &config):
		f.Reason = "route"
		f.Retryable = false
	}
	saved := partial{dir: p.dir}
	if ok, e := saved.load(policy.ExpectedSHA256, policy.ExpectedSize, false); ok && e == nil && !p.writeFailed {
		f.Retained = "partial"
		f.Downloaded = saved.size
		f.Total = saved.meta.Total
		if p.verified && saved.size == p.size {
			f.Retained = "ready"
		}
	}
	if interrupted != nil {
		if f.Retained == "partial" {
			f.Cause = fmt.Errorf("%w: %w", ErrPartial, cause)
		}
		return f
	}
	if f.Reason == "transfer" && f.Retained == "" && f.HTTPStatus == 0 && f.RetryAfterSeconds == 0 {
		return cause
	}
	return f
}
