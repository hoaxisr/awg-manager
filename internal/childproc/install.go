package childproc

import (
	"context"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/maintenance"
	"os"
	"path/filepath"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/httpdownload"
)

// downloadSlack tops up the transfer cap over the expected size so a
// legitimate asset a few bytes larger than pinned doesn't fail mid-transfer
// (it would still fail SHA256 afterwards — the slack only moves WHERE it
// fails).
const downloadSlack = 1 << 20

// Downloader is the narrow download contract; the adapter in cmd/awg-manager
// bridges it to the shared downloader.Service (timeouts, redirects, limits).
type Downloader interface {
	// DownloadFile fetches url into destPath (mode 0644, non-atomic —
	// Install activates via chmod+rename). maxBytes hard-caps the transfer.
	DownloadFile(ctx context.Context, url, destPath string, maxBytes int64) error
}

// ChecksumError is returned by Install when the downloaded file's SHA256 does
// not match the pinned value. It carries both hashes so a caller can log the
// mismatch without re-parsing the message.
type ChecksumError struct {
	Got  string
	Want string
}

func (e *ChecksumError) Error() string {
	return fmt.Sprintf("контрольная сумма не совпала (получено %s, ожидалось %s)", e.Got, e.Want)
}

type pinnedDownloader interface {
	DownloadPinned(context.Context, string, string, string, int64, int64) error
}

// Install downloads url into binPath.tmp, verifies its SHA256, chmods it 0755
// and atomically renames it into place. A verified candidate survives cancellation
// and binPath is left untouched. An empty expected sha256hex is treated as a
// spec misconfiguration and rejected (fail-closed) — installing an unverified
// executable is never allowed. A SHA256 mismatch is reported as *ChecksumError.
func Install(ctx context.Context, d Downloader, binPath, url, sha256hex string, size int64) error {
	if err := os.MkdirAll(filepath.Dir(binPath), 0755); err != nil {
		return err
	}
	tmp := binPath + ".tmp"
	if err := ctx.Err(); err != nil {
		return err
	}
	ctx = httpdownload.VerificationScope(ctx)
	ready, err := httpdownload.Candidate(ctx, tmp, sha256hex, size, size+downloadSlack)
	if err != nil {
		return err
	}
	if !ready {
		if err := os.Remove(tmp); err != nil && !os.IsNotExist(err) {
			return err
		}
		if pinned, ok := d.(pinnedDownloader); ok && sha256hex != "" {
			err = pinned.DownloadPinned(ctx, url, tmp, sha256hex, size, size+downloadSlack)
		} else {
			err = d.DownloadFile(ctx, url, tmp, size+downloadSlack)
		}
		if err != nil {
			_ = os.Remove(tmp)
			return fmt.Errorf("загрузка %s: %w", url, err)
		}
	}
	if sha256hex == "" {
		_ = os.Remove(tmp)
		return fmt.Errorf("childproc: пустой ожидаемый SHA256 для %s — отказ установки", url)
	}
	got, err := httpdownload.Digest(ctx, tmp)
	if err != nil {
		if _, pinned := d.(pinnedDownloader); pinned && ctx.Err() != nil {
			return httpdownload.Ready(err, tmp)
		}
		return err
	}
	if !strings.EqualFold(got, sha256hex) {
		_ = os.Remove(tmp)
		return &ChecksumError{Got: got, Want: sha256hex}
	}
	if err := maintenance.Commit(ctx); err != nil {
		return httpdownload.Ready(err, tmp)
	}
	if err := os.Chmod(tmp, 0755); err != nil {
		_ = os.Remove(tmp)
		return err
	}
	// Atomic activation: same directory → same filesystem, rename не рвётся.
	if err := storage.CommitFile(tmp, binPath); err != nil {
		_ = os.Remove(tmp)
		return err
	}
	return nil
}
