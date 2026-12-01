package firc

import (
	"context"
	"errors"
	"fmt"
	"os/exec"
	"runtime"
	"strings"
	"sync"
)

// KeenDNS Cloud был частью AWGM Route (группа c100d001, ipset FEXT_CLOUD, цепочка
// FEXT_c100d001). Его заменил модуль keendnscloud; здесь остались только уборка
// следов прежних версий и общий запуск ipset.
// ponytail: уборку можно удалить вместе с переходом на пакет firc (фаза 3).

const (
	// KeenDNSGroupID — служебная группа прежнего KeenDNS; при сверке групп снимается.
	KeenDNSGroupID = "c100d001"

	legacyCloudIpset        = "FEXT_CLOUD"
	legacyCloudStagingIpset = "FEXT_CLOUD_TMP"
)

type ExtIpsetRunner func(ctx context.Context, stdin string, args ...string) ([]byte, error)

var (
	extIpsetMu      sync.RWMutex
	extIpsetRunner  ExtIpsetRunner = defaultExtIpsetRunner
	extIpsetCustom  bool
	pkgCloudIpsetMu sync.Mutex
)

func defaultExtIpsetRunner(ctx context.Context, stdin string, args ...string) ([]byte, error) {
	cmd := exec.CommandContext(ctx, "ipset", args...)
	if stdin != "" {
		cmd.Stdin = strings.NewReader(stdin)
	}
	return cmd.CombinedOutput()
}

// SetExtIpsetRunner overrides the ipset command runner (for tests).
func SetExtIpsetRunner(fn ExtIpsetRunner) {
	extIpsetMu.Lock()
	if fn == nil {
		extIpsetRunner, extIpsetCustom = defaultExtIpsetRunner, false
	} else {
		extIpsetRunner, extIpsetCustom = fn, true
	}
	extIpsetMu.Unlock()
}

func hasCustomExtIpsetRunner() bool {
	extIpsetMu.RLock()
	defer extIpsetMu.RUnlock()
	return extIpsetCustom
}

func runExtIpset(ctx context.Context, stdin string, args ...string) ([]byte, error) {
	extIpsetMu.RLock()
	fn := extIpsetRunner
	extIpsetMu.RUnlock()
	return fn(ctx, stdin, args...)
}

func isCloudIpsetDestroyEnabled() bool {
	if hasCustomExtIpsetRunner() {
		return true
	}
	return !hasCustomExtIptablesRunner() && runtime.GOOS == "linux"
}

func isMissingIpsetError(out []byte, err error) bool {
	if err == nil {
		return false
	}
	s := strings.ToLower(strings.TrimSpace(string(out)))
	return strings.Contains(s, "does not exist") || strings.Contains(s, "no such set") || strings.Contains(s, "cannot find")
}

// TeardownLegacyKeenDNS — то же для переезда в модуль keendnscloud.
func TeardownLegacyKeenDNS(ctx context.Context) error { return teardownLegacyKeenDNS(ctx) }

// teardownLegacyKeenDNS снимает цепочку FEXT_c100d001 и ipset прежнего KeenDNS.
// Набор уничтожается только после цепочки: на занятый набор ipset отказывает.
func teardownLegacyKeenDNS(ctx context.Context) error {
	chain := "FEXT_" + KeenDNSGroupID
	out, err := runExtIptablesOutput(ctx, "-w", "-t", "mangle", "-S", chain)
	if err == nil {
		if err := runIptables(ctx, "-t", "mangle", "-F", chain); err != nil {
			return err
		}
		_ = runIptables(ctx, "-t", "mangle", "-X", chain)
	} else if !isMissingIptablesChain(ctx, "mangle", chain, out, err) {
		return fmt.Errorf("iptables -t mangle -S %s: %w (%s)", chain, err, strings.TrimSpace(string(out)))
	}
	delete(lastGroupChainSigs, KeenDNSGroupID)
	if !isCloudIpsetDestroyEnabled() {
		return nil
	}
	pkgCloudIpsetMu.Lock()
	defer pkgCloudIpsetMu.Unlock()
	var errs []error
	for _, set := range []string{legacyCloudStagingIpset, legacyCloudIpset} {
		if out, err := runExtIpset(ctx, "", "destroy", set); err != nil && !isMissingIpsetError(out, err) {
			errs = append(errs, fmt.Errorf("ipset destroy %s: %w (%s)", set, err, strings.TrimSpace(string(out))))
		}
	}
	return errors.Join(errs...)
}
