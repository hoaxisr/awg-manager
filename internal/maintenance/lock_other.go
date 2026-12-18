//go:build !linux

package maintenance

import "os"

func sharedLock(string) (*os.File, error) { return nil, nil }

func ReleaseInherited(string) {}
