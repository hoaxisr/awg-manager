// Package signature captures real QUIC and TLS handshake packets from a domain
// and returns them in AWG CPS <b 0x...> format for use as I1-I5 signature fields.
package signature

import (
	"crypto/hmac"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"net"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/tunnel/netutil"
)

const (
	captureTimeout = 5 * time.Second
	maxPackets     = 5
)

// CaptureResult holds the outcome of a packet capture attempt.
type CaptureResult struct {
	OK      bool   `json:"ok"`
	Source  string `json:"source"` // "quic", "tls", or "error"
	Packets struct {
		I1 string `json:"i1"`
		I2 string `json:"i2"`
		I3 string `json:"i3"`
		I4 string `json:"i4"`
		I5 string `json:"i5"`
	} `json:"packets"`
	Warning string `json:"warning,omitempty"`
}

// NormalizeDomain strips protocol prefix, path, and port from a domain string.
func NormalizeDomain(d string) string {
	return normalizeDomain(d)
}

func normalizeDomain(d string) string {
	d = strings.TrimSpace(d)
	d = strings.TrimPrefix(d, "https://")
	d = strings.TrimPrefix(d, "http://")
	// Remove path
	if idx := strings.IndexByte(d, '/'); idx >= 0 {
		d = d[:idx]
	}
	// Remove port
	if host, _, err := net.SplitHostPort(d); err == nil {
		d = host
	}
	return d
}

// Capture performs a real QUIC packet capture against the given domain.
// Only QUIC is supported — TLS signatures are incompatible with AWG and cause crashes.
func Capture(domain string) CaptureResult {
	domain = normalizeDomain(domain)
	if domain == "" {
		return CaptureResult{Source: "error", Warning: "Пустой домен"}
	}

	// Resolve domain to IP
	ip, err := netutil.ResolveHost(domain)
	if err != nil {
		return CaptureResult{Source: "error", Warning: "Домен не найден: " + domain}
	}

	// Capture QUIC Initial exchange
	packets, err := captureQUIC(domain, ip, captureTimeout)
	if err == nil && len(packets) >= 2 {
		var r CaptureResult
		r.OK = true
		r.Source = "quic"
		fillPackets(&r, packets)
		return r
	}

	return CaptureResult{Source: "error", Warning: "Домен " + domain + " не поддерживает QUIC (UDP 443). Выберите другой домен."}
}

// captureQUIC sends a QUIC Initial packet to the domain and collects responses.
func captureQUIC(domain, ip string, timeout time.Duration) ([][]byte, error) {
	initial, err := buildQUICInitialPacket(newCryptoSeededRand(), domain)
	if err != nil {
		return nil, fmt.Errorf("build QUIC Initial: %w", err)
	}

	addr := net.JoinHostPort(ip, "443")
	conn, err := net.DialTimeout("udp", addr, timeout)
	if err != nil {
		return nil, fmt.Errorf("dial UDP %s: %w", addr, err)
	}
	defer conn.Close()

	if err := conn.SetDeadline(time.Now().Add(timeout)); err != nil {
		return nil, err
	}

	// Send our QUIC Initial
	if _, err := conn.Write(initial); err != nil {
		return nil, fmt.Errorf("write QUIC Initial: %w", err)
	}

	// Collect: first packet is what we sent, then server responses
	var packets [][]byte
	packets = append(packets, initial)

	buf := make([]byte, 2048)
	for len(packets) < maxPackets+1 { // +1 because we already have our sent packet
		n, err := conn.Read(buf)
		if err != nil {
			break // timeout or other error — we have what we have
		}
		if n > 0 {
			pkt := make([]byte, n)
			copy(pkt, buf[:n])
			packets = append(packets, pkt)
		}
	}

	if len(packets) < 2 {
		return nil, fmt.Errorf("no QUIC response from %s", ip)
	}

	return packets, nil
}

// --- QUIC Initial Key Derivation (RFC 9001 §5.2) ---

// QUIC v1 initial salt (RFC 9001 §5.2)
var quicV1InitialSalt, _ = hex.DecodeString("38762cf7f55934b34d179ae6a4c80cadccbb7f0a")

// deriveInitialKeys derives the client Initial key, IV, and HP key from a DCID.
func deriveInitialKeys(dcid []byte) (key, iv, hp []byte, err error) {
	// initial_secret = HKDF-Extract(initial_salt, DCID)
	initialSecret := hkdfExtract(quicV1InitialSalt, dcid)

	// client_initial_secret = HKDF-Expand-Label(initial_secret, "client in", "", 32)
	clientSecret := hkdfExpandLabel(initialSecret, "client in", nil, 32)

	// key = HKDF-Expand-Label(client_secret, "quic key", "", 16)
	key = hkdfExpandLabel(clientSecret, "quic key", nil, 16)
	// iv = HKDF-Expand-Label(client_secret, "quic iv", "", 12)
	iv = hkdfExpandLabel(clientSecret, "quic iv", nil, 12)
	// hp = HKDF-Expand-Label(client_secret, "quic hp", "", 16)
	hp = hkdfExpandLabel(clientSecret, "quic hp", nil, 16)

	return key, iv, hp, nil
}

// hkdfExtract performs HKDF-Extract (RFC 5869) using HMAC-SHA256.
func hkdfExtract(salt, ikm []byte) []byte {
	mac := hmac.New(sha256.New, salt)
	mac.Write(ikm)
	return mac.Sum(nil)
}

// hkdfExpandLabel performs HKDF-Expand-Label as defined in TLS 1.3 (RFC 8446 §7.1).
// Label is prefixed with "tls13 " automatically.
func hkdfExpandLabel(secret []byte, label string, context []byte, length int) []byte {
	// HkdfLabel = length(2) + "tls13 " + label + context_length(1) + context
	fullLabel := "tls13 " + label
	var hkdfLabel []byte
	hkdfLabel = append(hkdfLabel, byte(length>>8), byte(length))
	hkdfLabel = append(hkdfLabel, byte(len(fullLabel)))
	hkdfLabel = append(hkdfLabel, []byte(fullLabel)...)
	hkdfLabel = append(hkdfLabel, byte(len(context)))
	hkdfLabel = append(hkdfLabel, context...)

	return hkdfExpand(secret, hkdfLabel, length)
}

// hkdfExpand performs HKDF-Expand (RFC 5869) using HMAC-SHA256.
func hkdfExpand(prk, info []byte, length int) []byte {
	hashLen := sha256.Size
	n := (length + hashLen - 1) / hashLen
	var out []byte
	var prev []byte

	for i := 1; i <= n; i++ {
		mac := hmac.New(sha256.New, prk)
		mac.Write(prev)
		mac.Write(info)
		mac.Write([]byte{byte(i)})
		prev = mac.Sum(nil)
		out = append(out, prev...)
	}

	return out[:length]
}

// fillPackets converts raw packet bytes to CPS <b 0x...> format and fills I1-I5.
// Пакеты кладутся, пока сумма строк влезает в MaxSignatureChars: настоящее
// рукопожатие сервера — пакеты по 1200 байт, и туннель с ними не сохранился бы
// (SIGNATURE_TOO_LARGE). Первый не влезший пакет обрывает цепочку — слоты без
// дыр. I1 (наш Initial, 2406 символов) влезает всегда.
func fillPackets(r *CaptureResult, packets [][]byte) {
	fields := []*string{&r.Packets.I1, &r.Packets.I2, &r.Packets.I3, &r.Packets.I4, &r.Packets.I5}

	total := 0
	for i := 0; i < len(fields) && i < len(packets); i++ {
		tok := "<b 0x" + hex.EncodeToString(packets[i]) + ">"
		if total+len(tok) > MaxSignatureChars {
			return
		}
		total += len(tok)
		*fields[i] = tok
	}
}
