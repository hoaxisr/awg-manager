package api

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox/awgoutbounds"
)

type fakeAWGOutbounds struct {
	tags    []awgoutbounds.TagInfo
	tag     string
	in      awgoutbounds.Input
	err     error
	deleted string
}

func (f *fakeAWGOutbounds) ListTags(context.Context) ([]awgoutbounds.TagInfo, error) {
	return f.tags, nil
}
func (f *fakeAWGOutbounds) Interfaces(context.Context) ([]awgoutbounds.Interface, error) {
	return []awgoutbounds.Interface{{Name: "nwg0", Label: "Office", Kind: "managed"}}, nil
}
func (f *fakeAWGOutbounds) Create(_ context.Context, in awgoutbounds.Input) error {
	f.in = in
	return f.err
}
func (f *fakeAWGOutbounds) Update(_ context.Context, tag string, in awgoutbounds.Input) error {
	f.tag, f.in = tag, in
	return f.err
}
func (f *fakeAWGOutbounds) Delete(_ context.Context, tag string) error {
	f.deleted = tag
	return f.err
}

func TestAWGOutboundsTags_Success(t *testing.T) {
	svc := &fakeAWGOutbounds{tags: []awgoutbounds.TagInfo{
		{Tag: "awg-x", Label: "X", Kind: "managed", Iface: "t2s0"},
	}}
	h := NewAWGOutboundsHandler(svc, nil)
	rr := httptest.NewRecorder()
	req := httptest.NewRequest("GET", "/api/singbox/awg-outbounds/tags", nil)
	h.ServeHTTP(rr, req)
	if rr.Code != 200 {
		t.Fatalf("want 200, got %d", rr.Code)
	}
	var env struct {
		Success bool             `json:"success"`
		Data    []map[string]any `json:"data"`
	}
	if err := json.Unmarshal(rr.Body.Bytes(), &env); err != nil {
		t.Fatalf("body: %v", err)
	}
	if !env.Success {
		t.Errorf("envelope success should be true: %s", rr.Body.String())
	}
	if len(env.Data) != 1 || env.Data[0]["tag"] != "awg-x" {
		t.Errorf("body wrong: %v", env.Data)
	}
}

func TestAWGOutboundsTags_Empty(t *testing.T) {
	svc := &fakeAWGOutbounds{tags: nil}
	h := NewAWGOutboundsHandler(svc, nil)
	rr := httptest.NewRecorder()
	req := httptest.NewRequest("GET", "/api/singbox/awg-outbounds/tags", nil)
	h.ServeHTTP(rr, req)
	if rr.Code != 200 {
		t.Fatalf("want 200, got %d", rr.Code)
	}
	body := strings.TrimSpace(rr.Body.String())
	// Empty result still uses the envelope shape so the frontend
	// request<T>() helper resolves data.data to an empty array.
	if body != `{"success":true,"data":[]}` {
		t.Errorf("expected envelope with empty array, got %q", body)
	}
}

func TestAWGOutboundsTags_MethodNotAllowed(t *testing.T) {
	svc := &fakeAWGOutbounds{}
	h := NewAWGOutboundsHandler(svc, nil)
	rr := httptest.NewRecorder()
	req := httptest.NewRequest("POST", "/api/singbox/awg-outbounds/tags", nil)
	h.ServeHTTP(rr, req)
	if rr.Code != 405 {
		t.Errorf("want 405, got %d", rr.Code)
	}
}

func doAWG(h http.HandlerFunc, method, body string) *httptest.ResponseRecorder {
	req := httptest.NewRequest(method, "/x", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	rec := httptest.NewRecorder()
	h(rec, req)
	return rec
}

// dns_via_interface не прислан — nil (сервис сохранит текущее), false — снять.
func TestAWGOutboundsUpdate_DNSFlagOptional(t *testing.T) {
	svc := &fakeAWGOutbounds{}
	h := NewAWGOutboundsHandler(svc, nil)
	rec := doAWG(h.Update, http.MethodPost, `{"tag":"nl","outbound":{"tag":"nl2","bind_interface":"nwg0"}}`)
	if rec.Code != http.StatusOK || svc.tag != "nl" || svc.in.Tag != "nl2" || svc.in.DNSViaInterface != nil {
		t.Fatalf("code=%d tag=%q in=%+v", rec.Code, svc.tag, svc.in)
	}
	rec = doAWG(h.Update, http.MethodPost, `{"tag":"nl","outbound":{"tag":"nl","bind_interface":"nwg0","dns_via_interface":false}}`)
	if rec.Code != http.StatusOK || svc.in.DNSViaInterface == nil || *svc.in.DNSViaInterface {
		t.Fatalf("code=%d in=%+v", rec.Code, svc.in)
	}
}

func TestAWGOutbounds_ErrorStatuses(t *testing.T) {
	cases := []struct {
		err  error
		code int
	}{
		{fmt.Errorf("%w: nl", awgoutbounds.ErrReferenced), http.StatusConflict},
		{fmt.Errorf("%w: nl", awgoutbounds.ErrTagConflict), http.StatusConflict},
		{fmt.Errorf("%w: nwg0", awgoutbounds.ErrIfaceTaken), http.StatusConflict},
		{fmt.Errorf("%w: nl", awgoutbounds.ErrNotFound), http.StatusNotFound},
		{fmt.Errorf("%w: eth3", awgoutbounds.ErrInvalid), http.StatusBadRequest},
	}
	for _, tc := range cases {
		svc := &fakeAWGOutbounds{err: tc.err}
		h := NewAWGOutboundsHandler(svc, nil)
		if rec := doAWG(h.Delete, http.MethodPost, `{"tag":"nl"}`); rec.Code != tc.code {
			t.Errorf("%v: code=%d want %d", tc.err, rec.Code, tc.code)
		}
	}
	svc := &fakeAWGOutbounds{}
	h := NewAWGOutboundsHandler(svc, nil)
	if rec := doAWG(h.Create, http.MethodPost, `{"tag":"nl","bind_interface":"nwg0","dns_via_interface":true}`); rec.Code != http.StatusOK || svc.in.DNSViaInterface == nil || !*svc.in.DNSViaInterface {
		t.Fatalf("create: code=%d in=%+v", rec.Code, svc.in)
	}
	if rec := doAWG(h.Interfaces, http.MethodGet, ``); rec.Code != http.StatusOK || !strings.Contains(rec.Body.String(), `"Office"`) {
		t.Fatalf("interfaces: %d %s", rec.Code, rec.Body.String())
	}
}
