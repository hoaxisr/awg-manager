package connections

import (
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	"net/netip"
	"strings"
)

type Routing struct {
	ClashReason string            `json:"clashReason,omitempty"`
	DNSReason   string            `json:"dnsReason,omitempty"`
	AutoOnly    bool              `json:"autoOnly,omitempty"`
	Mixed       bool              `json:"mixed,omitempty"`
	Configured  string            `json:"configured"`
	Active      string            `json:"active"`
	State       string            `json:"state"`
	Mode        string            `json:"mode"`
	Clash       string            `json:"clash"`
	Firc        bool              `json:"firc"`
	Singbox     bool              `json:"singbox"`
	Selection   bool              `json:"selection"`
	Types       map[string]string `json:"-"`
}

func selectionClass(typ string) (auto, manual bool) {
	switch typ {
	case "urltest", "fallback":
		return true, false
	case "selector":
		return false, true
	}
	return false, false
}

func flowKey(kind, mode, value string) string {
	if value == "" {
		return ""
	}
	sum := sha256.Sum256([]byte(mode + "\x00" + value))
	return fmt.Sprintf("%s:%x", kind, sum[:12])
}
func validKey(key, kind string) bool {
	if key == "" {
		return true
	}
	value, ok := strings.CutPrefix(key, kind+":")
	if !ok || len(value) != 24 {
		return false
	}
	_, err := hex.DecodeString(value)
	return err == nil && strings.ToLower(value) == value
}
func (r *routeSnapshot) enrich(c *Connection, b *singbox.ClashConnection) {
	mode := r.routing.Mode
	if r.routing.Active != "singbox" {
		mode = "independent"
	}
	if label := safe(b.Rule); label != "" {
		c.RuleLabel = label
		if p := safe(b.RulePayload); p != "" {
			c.RuleLabel += " · " + p
		}
		c.RuleKey = flowKey("rule", mode, b.Rule+"\x00"+b.RulePayload)
	}
	if ip, err := netip.ParseAddr(b.Metadata.DestinationIP); err == nil && ip.IsGlobalUnicast() && !r.pool(ip.String()) && !r.locals[ip.String()] {
		c.TargetIP = ip.String()
	}
	for i, tag := range b.Chains {
		typ := r.routing.Types[tag]
		if safe(tag) == "" {
			continue
		}
		if i == 0 {
			c.Outbound = safe(tag)
			c.OutboundType = typ
			c.OutboundKey = flowKey("sb", mode, tag)
		} else if auto, manual := selectionClass(typ); auto || manual {
			c.Selection = safe(tag)
			c.SelectionType = typ
			c.SelectionKey = flowKey("choice", mode, typ+"\x00"+tag)
		}
	}
}
func classifyExit(c Connection) string {
	if c.Engine == "singbox" {
		switch c.OutboundType {
		case "direct", "vpn":
			return c.OutboundType
		case "shadowsocks", "trojan", "vless", "vmess", "hysteria", "hysteria2", "tuic", "socks", "http", "anytls", "shadowtls", "ssh", "naive":
			return "proxy"
		case "wireguard":
			return "vpn"
		}
		return "unknown"
	}
	switch exitKey(&c) {
	case "@direct":
		return "direct"
	case "@local":
		return "local"
	case "@estimated", "@unknown", "@singbox":
		return "unknown"
	}
	return "vpn"
}
