package backup

import (
	"errors"
	"os"
	"syscall"
)

// LockOperation serializes restore and self-update across daemon restarts.
// Use the directory inode: Restore preserves it. Only close, never LOCK_UN,
// because the detached installer inherits the same open file description.
func LockOperation(dir string) (*os.File, error) {
	if dir == "" {
		return nil, nil
	}
	f, e := os.Open(dir)
	if e != nil {
		return nil, e
	}
	if e = syscall.Flock(int(f.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); e != nil {
		f.Close()
		if errors.Is(e, syscall.EWOULDBLOCK) {
			return nil, ErrOperationBusy
		}
		return nil, e
	}
	return f, nil
}
