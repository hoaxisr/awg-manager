package main

import (
	"context"
	"testing"
)

// Ручной запуск sing-box будит планировщик роутера: перехват ждут сразу, а не
// после стартовой задержки.
func TestSingboxAfterStart_Wakes(t *testing.T) {
	woken := 0
	hook := singboxAfterStart(func() { woken++ })
	if err := hook(context.Background()); err != nil {
		t.Fatalf("err = %v", err)
	}
	if woken != 1 {
		t.Fatalf("wake calls = %d, want 1", woken)
	}
}
