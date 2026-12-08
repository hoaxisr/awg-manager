package traffic

import (
	"testing"
	"time"
)

func TestParseLatestHandshakes(t *testing.T) {
	out := "PUBA=\t1700000000\nPUBB=\t1700000100\nPUBC=\t0\n"
	if got := parseLatestHandshakes(out); !got.Equal(time.Unix(1700000100, 0)) {
		t.Fatalf("want freshest peer, got %v", got)
	}
	if got := parseLatestHandshakes("PUBA=\t0\n"); !got.IsZero() {
		t.Fatalf("no handshake must be zero, got %v", got)
	}
}
