package httpdownload

import (
	"context"
	"errors"
	"os"
)

// Failure is additional error data. Keep the existing API code and the
// underlying error (including cancellation, ENOSPC and checksum errors).
type Failure struct {
	Cause             error  `json:"-"`
	Retained          string `json:"retained,omitempty"`
	Downloaded        int64  `json:"downloaded"`
	Total             int64  `json:"total"`
	Retryable         bool   `json:"retryable"`
	RetryAfterSeconds int64  `json:"retryAfterSeconds,omitempty"`
	HTTPStatus        int    `json:"httpStatus,omitempty"`
	Reason            string `json:"reason"`
}

func (e *Failure) Error() string { return e.Cause.Error() }
func (e *Failure) Unwrap() error { return e.Cause }

// Ready is used only after verification, before activation.
func Ready(err error, path string) error {
	st, e := os.Lstat(path)
	if e != nil || !st.Mode().IsRegular() || !ownedCandidate(st) {
		return err
	}
	reason := "install"
	if errors.Is(err, context.DeadlineExceeded) {
		reason = "timeout"
	} else if errors.Is(err, context.Canceled) {
		reason = "canceled"
	}
	return &Failure{Cause: err, Retained: "ready", Downloaded: st.Size(), Total: st.Size(), Retryable: true, Reason: reason}
}
