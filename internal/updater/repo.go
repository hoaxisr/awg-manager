package updater

import (
	"bufio"
	"compress/gzip"
	"encoding/hex"
	"fmt"
	"io"
	"runtime"
	"strconv"
	"strings"
)

// PackageEntry is a single Debian-style package block from a Packages index,
// limited to the fields we care about.
type PackageEntry struct {
	Version  string
	Filename string
	SHA256   string
	Size     int64
}

// parsePackagesGz reads a gzipped Debian-style Packages index from r and
// returns the entry with the highest Version field whose Package name matches
// pkgName. Returns an error if the gzip stream is invalid or no matching
// package is found.
func parsePackagesGz(r io.Reader, pkgName string, cmp func(a, b string) int) (PackageEntry, error) {
	gz, err := gzip.NewReader(r)
	if err != nil {
		return PackageEntry{}, fmt.Errorf("gunzip: %w", err)
	}
	defer gz.Close()

	var best PackageEntry
	var current struct {
		pkg, ver, fn, sum string
		size              int64
	}
	flush := func() {
		if current.pkg == pkgName && current.ver != "" && current.fn != "" {
			if best.Version == "" || cmp(current.ver, best.Version) > 0 {
				best = PackageEntry{Version: current.ver, Filename: current.fn, SHA256: current.sum, Size: current.size}
			}
		}
		current.size = 0
		current.pkg, current.ver, current.fn, current.sum = "", "", "", ""
	}

	scanner := bufio.NewScanner(gz)
	scanner.Buffer(make([]byte, 64*1024), 1024*1024)
	for scanner.Scan() {
		line := scanner.Text()
		if line == "" {
			flush()
			continue
		}
		switch {
		case strings.HasPrefix(line, "Package: "):
			current.pkg = line[len("Package: "):]
		case strings.HasPrefix(line, "Version: "):
			current.ver = line[len("Version: "):]
		case strings.HasPrefix(line, "Filename: "):
			current.fn = line[len("Filename: "):]
		case strings.HasPrefix(line, "Size:"):
			n, err := strconv.ParseUint(strings.TrimSpace(line[len("Size:"):]), 10, 63)
			if err != nil || n == 0 || current.size != 0 {
				current.size = -1
			} else {
				current.size = int64(n)
			}
		case strings.HasPrefix(line, "SHA256sum:"):
			value := strings.TrimSpace(line[len("SHA256sum:"):])
			if _, err := hex.DecodeString(value); err != nil || len(value) != 64 || current.sum != "" {
				current.sum = "invalid"
			} else {
				current.sum = value
			}
		}
	}
	flush()
	if err := scanner.Err(); err != nil {
		return PackageEntry{}, fmt.Errorf("scan: %w", err)
	}

	if best.Version == "" {
		return PackageEntry{}, fmt.Errorf("package %q not found in index", pkgName)
	}
	if best.Size < 0 {
		return PackageEntry{}, fmt.Errorf("invalid or duplicate package Size")
	}
	if best.SHA256 == "invalid" {
		return PackageEntry{}, fmt.Errorf("invalid or duplicate package SHA256sum")
	}
	return best, nil
}

// archSuffix returns the entware architecture string for the current platform,
// matching the format used in .ipk filenames (e.g. "aarch64-3.10").
func archSuffix() string {
	switch runtime.GOARCH {
	case "mipsle":
		return "mipsel-3.4"
	case "mips":
		return "mips-3.4"
	case "arm64":
		return "aarch64-3.10"
	default:
		return runtime.GOARCH
	}
}

// archSuffixToRepoDir converts an entware filename arch ("aarch64-3.10") to
// the entware repo directory name ("aarch64-k3.10"). The conversion inserts
// "k" before the kernel-version digit. Mirrors the sed expression in
// scripts/install.sh.
func archSuffixToRepoDir(suffix string) string {
	for i := 0; i < len(suffix)-1; i++ {
		if suffix[i] == '-' && suffix[i+1] >= '0' && suffix[i+1] <= '9' {
			return suffix[:i+1] + "k" + suffix[i+1:]
		}
	}
	return suffix
}
