//go:build !linux

package backup

import "os"

func LockOperation(string) (*os.File, error) { return nil, nil }
