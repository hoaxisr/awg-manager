package router

import (
	"context"
	"errors"
	"testing"
)

// sing-box 1.13+ declares only "direct" implicitly: a route to "block" or
// "dns" passes `sing-box check` but fails the engine start. The router must
// not accept them as known outbounds anymore.
func TestLegacySpecialOutboundsNotKnown(t *testing.T) {
	svc := &ServiceImpl{deps: Deps{Singbox: newTestSingbox(t)}}
	ctx := context.Background()

	for _, tag := range []string{"block", "dns"} {
		if svc.isKnownOutboundTag(ctx, tag, NewEmptyConfig()) {
			t.Errorf("isKnownOutboundTag(%q) = true, want false", tag)
		}
		if isKnownOutboundRef(tag, nil) {
			t.Errorf("isKnownOutboundRef(%q) = true, want false", tag)
		}
		if err := svc.SetRouteFinal(ctx, tag); err == nil {
			t.Errorf("SetRouteFinal(%q) must be rejected", tag)
		}
	}
	if !svc.isKnownOutboundTag(ctx, "direct", NewEmptyConfig()) {
		t.Error(`"direct" must stay known`)
	}
}

// The legacy names stay reserved for composites, so a user group cannot be
// mistaken for a built-in outbound.
func TestCompositeTagLegacyNamesReserved(t *testing.T) {
	svc := &ServiceImpl{deps: Deps{Singbox: newTestSingbox(t)}}
	for _, tag := range []string{"direct", "block", "dns"} {
		err := svc.validateCompositeTag(context.Background(), "", Outbound{Type: "selector", Tag: tag})
		if !errors.Is(err, ErrOutboundTagConflict) {
			t.Errorf("composite tag %q: want ErrOutboundTagConflict, got %v", tag, err)
		}
	}
}
