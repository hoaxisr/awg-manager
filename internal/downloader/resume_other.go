//go:build !linux

package downloader

import "os"

func owned(os.FileInfo) bool               { return true }
func lockDirectory(string) (func(), error) { return func() {}, nil }
