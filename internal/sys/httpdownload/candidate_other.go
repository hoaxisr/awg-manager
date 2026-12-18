//go:build !linux

package httpdownload

import "os"

func ownedCandidate(os.FileInfo) bool { return true }

func sameCandidate(a, b os.FileInfo) bool {
	return false
}
