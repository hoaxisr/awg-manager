package vlink

import (
	"testing"
	"time"
)

func TestCheckSessionIDTable_HugeRangeDoesNotHang(t *testing.T) {
	cases := []struct {
		table, length string
		want          bool
	}{
		{"x", "1-2147483647", false},
		{"hex", "1-2147483647", true},
		{"hex", "8", true},
		{"hex", "7", false},
		{"x", "2147483647", false},
	}
	for _, c := range cases {
		done := make(chan bool, 1)
		go func() { done <- checkSessionIDTable(c.table, c.length) }()
		select {
		case got := <-done:
			if got != c.want {
				t.Errorf("%q %q: got %v, want %v", c.table, c.length, got, c.want)
			}
		case <-time.After(10 * time.Second):
			t.Fatalf("%q %q: hang", c.table, c.length)
		}
	}
}
