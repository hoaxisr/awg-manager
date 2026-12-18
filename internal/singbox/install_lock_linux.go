package singbox

import (
	"errors"
	"os"
	"path/filepath"
	"syscall"
)

// A sibling survives removal of the managed directory. Never unlink the
// lock while another process could be waiting on its inode.
func lockInstall(dir string) (func(), error) {
	path := filepath.Clean(dir) + ".install-lock.tmp"
	if err := os.MkdirAll(filepath.Dir(path), 0755); err != nil {
		return nil, err
	}
	f, err := os.OpenFile(path, os.O_CREATE|os.O_RDWR|syscall.O_NOFOLLOW, 0600)
	if err != nil {
		return nil, err
	}
	if err = syscall.Flock(int(f.Fd()), syscall.LOCK_EX|syscall.LOCK_NB); err != nil {
		f.Close()
		if errors.Is(err, syscall.EWOULDBLOCK) {
			return nil, ErrInstallInProgress
		}
		return nil, err
	}
	return func() { f.Close() }, nil
}

// The staged and live files coexist before rename. This distinguishes a
// same-digest reinstall interrupted on either side of the swap.
func candidateInode(path string) uint64 {
	var st syscall.Stat_t
	if syscall.Lstat(path, &st) != nil {
		return 0
	}
	return uint64(st.Ino)
}
