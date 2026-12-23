package dnsrewrite

import (
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"slices"
)

var (
	ErrConflict = errors.New("DNS Rewrite changed; read the list again")
	ErrManaged  = errors.New("перезапись управляется пресетом")
)

// matchesExpected — под номером index стоит та запись, которую видел
// вызывающий. nil — сверять не с чем.
func matchesExpected(expected *DNSRewrite, items []DNSRewrite, index int) bool {
	if expected == nil {
		return true
	}
	if index < 0 || index >= len(items) {
		return false
	}
	cur := items[index]
	return cur.Pattern == expected.Pattern && cur.Managed == expected.Managed && slices.Equal(cur.IPs, expected.IPs)
}

// Revision identifies the complete ordered list, including addresses and
// owners. Checking just an entry cannot detect an index shift onto an identical
// duplicate. The token is computed on read and is never persisted.
func Revision(items []DNSRewrite) string {
	data, _ := json.Marshal(items) // Entries contain only strings and string slices.
	sum := sha256.Sum256(data)
	return hex.EncodeToString(sum[:])
}
