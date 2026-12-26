package peerip

import (
	"fmt"
	"net"
	"testing"
)

func nextFree(t *testing.T, server string, used []string) string {
	t.Helper()
	ip, subnet, err := net.ParseCIDR(server)
	if err != nil {
		t.Fatal(err)
	}
	return NextFree(ip, subnet, used)
}

// TestNextFree — адрес выдаётся вместо пользователя, поэтому ошибка здесь
// тихая: пир создастся и просто не будет работать. Повторяет
// suggestNextPeerIP из веб-интерфейса.
func TestNextFree(t *testing.T) {
	cases := []struct {
		name    string
		address string
		used    []string
		want    string
	}{
		{"first peer starts at .2", "10.0.0.1/24", nil, "10.0.0.2/32"},
		{"skips taken addresses", "10.0.0.1/24", []string{"10.0.0.2/32", "10.0.0.3/32"}, "10.0.0.4/32"},
		{"fills a gap left by a deleted peer", "10.0.0.1/24", []string{"10.0.0.3/32", "10.0.0.4/32"}, "10.0.0.2/32"},
		// The server's own address must never be handed to a client, even
		// when it sits in the middle of the range.
		{"never hands out the server address", "10.0.0.2/24", []string{}, "10.0.0.3/32"},
		{"subnet not starting at .0", "10.0.0.17/28", nil, "10.0.0.18/32"},
		{"/16 goes past the last octet", "10.0.0.1/16", usedRange(2, 255), "10.0.1.0/32"},
		{"first host is tried last", "10.0.0.2/30", nil, "10.0.0.1/32"},
		{"/30 is full with one peer", "10.0.0.1/30", []string{"10.0.0.2/32"}, ""},
		{"/31 has no network address", "10.0.0.1/31", nil, "10.0.0.0/32"},
		{"/32 has no room", "10.0.0.1/32", nil, ""},
		{"used entries without a prefix still count", "10.0.0.1/24", []string{"10.0.0.2"}, "10.0.0.3/32"},
		{"ignores entries that are not addresses", "10.0.0.1/24", []string{"", "garbage", "10.0.0.2/32"}, "10.0.0.3/32"},
		// No address is better than a wrong one: the caller must ask.
		{"refuses an IPv6 server address", "fd00::1/64", nil, ""},
	}
	for _, c := range cases {
		if got := nextFree(t, c.address, c.used); got != c.want {
			t.Errorf("%s: NextFree(%q, %v) = %q, want %q", c.name, c.address, c.used, got, c.want)
		}
	}
}

// TestNextFreeExhausted — когда свободных нет, пустая строка заставляет
// вызывающего сказать об этом, а не выдать .255 или .0.
func TestNextFreeExhausted(t *testing.T) {
	if got := nextFree(t, "10.0.0.1/24", usedRange(2, 254)); got != "" {
		t.Fatalf("a full subnet returned %q, want an empty result", got)
	}
	if got := NextFree(nil, nil, nil); got != "" {
		t.Fatalf("an unknown server returned %q", got)
	}
}

func usedRange(from, to int) []string {
	var used []string
	for n := from; n <= to; n++ {
		used = append(used, fmt.Sprintf("10.0.0.%d/32", n))
	}
	return used
}
