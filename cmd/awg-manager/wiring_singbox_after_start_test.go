package main

import (
	"context"
	"errors"
	"slices"
	"testing"
)

// Разбуженный проход берёт тот же лок, что и cloud-reconcile, и под занятым
// локом молча пропускается: будить планировщик можно только после него.
func TestSingboxAfterStart_WakesAfterCloudReconcile(t *testing.T) {
	fail := errors.New("cloud")
	var calls []string
	hook := singboxAfterStart(
		func(context.Context) error { calls = append(calls, "cloud"); return fail },
		func() { calls = append(calls, "wake") },
	)
	if err := hook(context.Background()); !errors.Is(err, fail) {
		t.Fatalf("err = %v", err)
	}
	if want := []string{"cloud", "wake"}; !slices.Equal(calls, want) {
		t.Fatalf("calls = %v, want %v", calls, want)
	}
}
