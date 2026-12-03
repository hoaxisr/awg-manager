package api

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"testing"
)

func TestSingboxHandler_EgressOptions(t *testing.T) {
	h := NewSingboxHandler(nil, nil, nil, nil)

	// Method not allowed for POST.
	rr := httptest.NewRecorder()
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/egress-options", nil)
	h.EgressOptions(rr, req)
	if rr.Code != http.StatusMethodNotAllowed {
		t.Fatalf("POST status=%d want 405", rr.Code)
	}

	// Empty safe default when provider is not wired.
	rr = httptest.NewRecorder()
	req = httptest.NewRequest(http.MethodGet, "/api/singbox/egress-options", nil)
	h.EgressOptions(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("GET status=%d want 200", rr.Code)
	}

	var gotQuery EgressOptionsQuery
	h.SetEgressOptionsProvider(func(_ context.Context, q EgressOptionsQuery) (EgressOptionsData, error) {
		gotQuery = q
		return EgressOptionsData{
			Interfaces: []EgressInterfaceOptionDTO{{Name: "eth3", Label: "ISP2", Up: true}},
			AWG:        []EgressTargetOptionDTO{{Tag: "awg-vpn1", Label: "VPN 1", Running: true, Enabled: true}},
		}, nil
	})

	rr = httptest.NewRecorder()
	req = httptest.NewRequest(http.MethodGet, "/api/singbox/egress-options?exclude=agg-1&excludeSub=sub-1&memberSubIds=s1,s2", nil)
	h.EgressOptions(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("GET wired status=%d want 200", rr.Code)
	}
	if gotQuery.Exclude != "agg-1" || gotQuery.ExcludeSub != "sub-1" || !gotQuery.HasMemberParam || len(gotQuery.MemberSubIDs) != 2 {
		t.Fatalf("unexpected parsed query: %+v", gotQuery)
	}

	var env EgressOptionsResponse
	if err := json.Unmarshal(rr.Body.Bytes(), &env); err != nil {
		t.Fatal(err)
	}
	if !env.Success || len(env.Data.Interfaces) != 1 || len(env.Data.AWG) != 1 {
		t.Fatalf("unexpected response payload: %+v", env)
	}
}
