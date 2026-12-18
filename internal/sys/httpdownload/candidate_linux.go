package httpdownload

import (
	"os"
	"syscall"
)

func ownedCandidate(st os.FileInfo) bool {
	s, ok := st.Sys().(*syscall.Stat_t)
	return ok && s.Uid == uint32(os.Geteuid()) && s.Nlink == 1
}

func sameCandidate(a, b os.FileInfo) bool {
	x, ok := a.Sys().(*syscall.Stat_t)
	y, ok2 := b.Sys().(*syscall.Stat_t)
	return ok && ok2 && os.SameFile(a, b) && a.Size() == b.Size() && a.ModTime() == b.ModTime() && x.Ctim == y.Ctim && ownedCandidate(b)
}
