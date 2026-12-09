package singbox

import (
	"context"
	"os/exec"
	"slices"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/singbox/installer"
)

// Токены строки `Capabilities:` из `awgm-box version`.
const (
	CapBandwidthTest = "bandwidth-test-v1"
	CapDesync2       = "desync2"
)

// HasCapability сообщает, умеет ли установленный бинарь token. Возможность,
// которую узнать не удалось, считается отсутствующей: конфиг материализуется
// без неё, а не падает на `sing-box check`.
func (o *Operator) HasCapability(ctx context.Context, token string) bool {
	return slices.Contains(o.capabilities(ctx), token)
}

// capabilities — возможности бинаря с кэшем по отпечатку, как у версии.
// Неудачная проба держится versionProbeEmptyRetry, потом повтор.
func (o *Operator) capabilities(ctx context.Context) []string {
	fingerprint := binaryFingerprint(o.binary)
	if fingerprint == "" {
		return nil
	}
	o.versionProbeMu.Lock()
	defer o.versionProbeMu.Unlock()
	if o.capsFingerprint == fingerprint && (o.capsValue != nil || time.Now().Before(o.capsRetryAt)) {
		return o.capsValue
	}
	caps := o.resolveCapabilitiesLocked(ctx)
	o.capsValue, o.capsFingerprint = caps, fingerprint
	o.capsRetryAt = time.Now().Add(versionProbeEmptyRetry)
	return caps
}

// resolveCapabilitiesLocked: pinned по SHA ⇒ installer.RequiredCapabilities;
// sidecar с полем capabilities; иначе субпроцесс `version` (UPX-стабу нужно
// ~90 МБ — поэтому последним) с записью в sidecar. Clash API возможностей
// не отдаёт. Вызывается под versionProbeMu.
func (o *Operator) resolveCapabilitiesLocked(ctx context.Context) []string {
	if o.inst != nil && o.inst.MatchesPinnedBytes("") {
		return slices.Clone(installer.RequiredCapabilities)
	}
	if meta, ok := readFreshSidecar(o.binary); ok && meta.Capabilities != nil {
		return meta.Capabilities
	}
	probeCtx, cancel := context.WithTimeout(ctx, singboxVersionProbeTimeout)
	defer cancel()
	out, err := exec.CommandContext(probeCtx, o.binary, "version").Output()
	if err != nil {
		return nil
	}
	caps := parseCapabilities(string(out))
	if v := parseSingboxVersionOutput(string(out)); v != "" {
		m := metaSidecar{Version: v, Capabilities: caps}
		_ = writeSidecarMeta(o.binary, m)
	}
	return caps
}

// parseCapabilities — токены строки `Capabilities:`; нет строки ⇒ пустой
// (не nil) список: бинарь ответил, возможностей нет.
func parseCapabilities(out string) []string {
	for line := range strings.SplitSeq(out, "\n") {
		if caps, ok := strings.CutPrefix(strings.TrimSpace(line), "Capabilities:"); ok {
			return append([]string{}, strings.Fields(caps)...)
		}
	}
	return []string{}
}
