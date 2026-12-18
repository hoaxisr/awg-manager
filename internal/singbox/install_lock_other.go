//go:build !linux

package singbox

func lockInstall(string) (func(), error) { return func() {}, nil }

func candidateInode(string) uint64 { return 0 }
