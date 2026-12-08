package main

import (
	"errors"
	"strings"
	"testing"
)

type fakeBound struct {
	out []string
	err error
}

func (f fakeBound) OutboundsBoundTo(string) ([]string, error) { return f.out, f.err }

// D1: защита удаления туннеля видит привязки из обоих мест — выходы AWG
// (15-awg.json, теги) и direct-выходы слотов роутера (места как есть).
func TestBoundOutbounds_BothPlaces(t *testing.T) {
	b := boundOutbounds{
		awg:    fakeBound{out: []string{"nl"}},
		router: fakeBound{out: []string{`20-router.json: outbounds["r"]`}},
	}
	got, err := b.OutboundsBoundTo("nwg4")
	if err != nil || strings.Join(got, "|") != `15-awg.json: outbounds["nl"]|20-router.json: outbounds["r"]` {
		t.Fatalf("got %v, %v", got, err)
	}
	for _, broken := range []boundOutbounds{
		{awg: fakeBound{err: errors.New("x")}, router: fakeBound{}},
		{awg: fakeBound{}, router: fakeBound{err: errors.New("y")}},
	} {
		if _, err := broken.OutboundsBoundTo("nwg4"); err == nil {
			t.Fatal("сбой источника — ждали ошибку")
		}
	}
}
