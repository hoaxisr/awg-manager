package maintenance

import (
	"os"
	"syscall"
)

func sharedLock(dir string) (*os.File, error) {
	f, e := os.Open(dir)
	if e != nil {
		return nil, e
	}
	if e = syscall.Flock(int(f.Fd()), syscall.LOCK_SH|syscall.LOCK_NB); e != nil {
		f.Close()
		if e == syscall.EWOULDBLOCK {
			return nil, Busy
		}
		return nil, e
	}
	return f, nil
}

// Never close a descriptor belonging to another launcher.
func ReleaseInherited(dir string) {
	marker := os.Getenv("AWGM_INSTALL_GUARD")
	if marker == "" {
		return
	}
	os.Unsetenv("AWGM_INSTALL_GUARD")
	st, e := os.Stat(marker)
	if e != nil || !st.IsDir() {
		return
	}
	root, e := os.Stat(dir)
	if e != nil || !os.SameFile(st, root) {
		return
	}
	inherited, e := os.Stat("/proc/self/fd/3")
	if e == nil && os.SameFile(st, inherited) {
		syscall.Close(3)
		// Older launchers passed only fd 3. Never release an unrelated fd 4.
		if owner, err := os.Stat(InstallerGuard(dir)); err == nil && owner.IsDir() {
			if file, err := os.Stat("/proc/self/fd/4"); err == nil && os.SameFile(owner, file) {
				syscall.Close(4)
			}
		}
	}
}
