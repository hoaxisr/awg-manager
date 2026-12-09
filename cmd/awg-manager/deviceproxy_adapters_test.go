package main

import (
	"context"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox/router"
)

type fakeCompositeLister []router.CompositeOutboundView

func (f fakeCompositeLister) ListCompositeOutbounds(context.Context) ([]router.CompositeOutboundView, error) {
	return f, nil
}

// D1: Enable больше не вырезает direct по имени интерфейса — каталог
// device-proxy показывает каждый direct роутера, что лежит в 20-router.json.
func TestDeviceproxyRouterOutbounds_DirectListedRegardlessOfName(t *testing.T) {
	src := fakeCompositeLister{
		{Source: "router", Outbound: router.Outbound{Type: "direct", Tag: "csqtt", BindInterface: "opkgtun7"}},
		{Source: "router", Outbound: router.Outbound{Type: "direct", Tag: "kern", BindInterface: "wg5"}},
	}
	a := &deviceproxyRouterOutboundsAdapter{src: src}
	var got []string
	for _, o := range a.ListDeviceProxyRouterOutbounds() {
		got = append(got, o.Tag)
	}
	if len(got) != 2 || got[0] != "csqtt" || got[1] != "kern" {
		t.Fatalf("got %v, ждали [csqtt kern]", got)
	}
}
