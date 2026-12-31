package api

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"sync"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
	"github.com/hoaxisr/awg-manager/internal/singbox/vlink"
	sysfiles "github.com/hoaxisr/awg-manager/internal/sys/files"
)

// noopMutator implements subscription.ConfigMutator with all-zero responses.
// Sufficient for handler tests that exercise read paths (Get, GetStream).
type noopMutator struct{}

func (noopMutator) AllocListenPort() (uint16, error)                            { return 11000, nil }
func (noopMutator) AllocProxyIndex(context.Context) (int, error)                { return 1, nil }
func (noopMutator) AddOutbound(string, []byte) error                            { return nil }
func (noopMutator) UpdateOutbound(string, []byte) error                         { return nil }
func (noopMutator) RemoveOutbound(string) error                                 { return nil }
func (noopMutator) ReferencedAmong([]string) (map[string]bool, error)           { return nil, nil }
func (noopMutator) AddInbound(string, []byte) error                             { return nil }
func (noopMutator) RemoveInbound(string) error                                  { return nil }
func (noopMutator) AddRouteRule([]byte) error                                   { return nil }
func (noopMutator) RemoveRouteRule(string, string) error                        { return nil }
func (noopMutator) EnsureProxy(context.Context, int, int, string, string) error { return nil }
func (noopMutator) RemoveProxy(context.Context, int, string) error              { return nil }
func (noopMutator) Reload(context.Context) error                                { return nil }
func (noopMutator) Rollback()                                                   {}
func (noopMutator) PersistSelectorDefault(string, string) error                 { return nil }
func (noopMutator) SelectClashProxy(string, string) error                       { return nil }
func (noopMutator) GetClashSelectorActive(string) (string, error)               { return "", nil }
func (noopMutator) DeclaredOutboundTags() []string                              { return nil }
func (noopMutator) SubscriptionOutbounds() []map[string]any                     { return nil }

type fakePresenceProbe struct{ installed bool }

func (f *fakePresenceProbe) HasCapability(context.Context, string) bool { return false }

func (f *fakePresenceProbe) IsPresent() bool { return f.installed }

// seedSubscription creates a subscription with N vless members via Service.Create.
// Each link uses a unique UUID and host so StableTag deduplication doesn't collapse them.
func seedSubscription(t *testing.T, n int) (*subscription.Service, string) {
	t.Helper()
	store, err := subscription.NewStore(filepath.Join(t.TempDir(), "sub.json"))
	if err != nil {
		t.Fatalf("NewStore: %v", err)
	}
	svc := subscription.NewService(store, noopMutator{})

	links := make([]string, n)
	for i := 0; i < n; i++ {
		// Each member: unique UUID + unique host → unique StableTag
		links[i] = "vless://aaaaaaaa-bbbb-cccc-dddd-" + leftPad(i+1, 12) +
			"@h" + leftPad(i+1, 1) + ".example:443?security=tls#member-" + leftPad(i+1, 1)
	}
	inline := strings.Join(links, "\n")
	sub, err := svc.Create(context.Background(), subscription.CreateInput{
		Label:   "test",
		Inline:  inline,
		Enabled: true,
	})
	if err != nil {
		t.Fatalf("Create: %v", err)
	}
	if len(sub.MemberTags) != n {
		t.Fatalf("seeded %d members, got %d", n, len(sub.MemberTags))
	}
	return svc, sub.ID
}

func leftPad(n, width int) string {
	s := ""
	v := n
	for v > 0 || len(s) < width {
		s = string(rune('0'+v%10)) + s
		v /= 10
	}
	return s
}

func TestSubscriptionHandler_GetStream_HappyPath(t *testing.T) {
	svc, subID := seedSubscription(t, 3)
	h := NewSubscriptionHandler(svc, &fakePresenceProbe{installed: true})

	req := httptest.NewRequest(http.MethodGet, "/api/singbox/subscriptions/get-stream?id="+subID, nil)
	rr := httptest.NewRecorder()
	h.GetStream(rr, req)

	if rr.Code != http.StatusOK {
		t.Fatalf("status=%d body=%s", rr.Code, rr.Body.String())
	}

	body := rr.Body.String()
	if got := strings.Count(body, "event: meta\n"); got != 1 {
		t.Errorf("meta events=%d want 1\nbody: %s", got, body)
	}
	if got := strings.Count(body, "event: member\n"); got != 3 {
		t.Errorf("member events=%d want 3\nbody: %s", got, body)
	}
	if got := strings.Count(body, "event: done\n"); got != 1 {
		t.Errorf("done events=%d want 1\nbody: %s", got, body)
	}

	if !strings.Contains(body, `"total":3`) {
		t.Errorf("meta should include total:3, body: %s", body)
	}

	// Done event must include orphanTags as an empty array (not null).
	// A nil slice would serialize as "orphanTags":null and break frontend
	// consumers that call .length on the field.
	if !strings.Contains(body, `"orphanTags":[]`) {
		t.Errorf("done event should include empty orphanTags array, body: %s", body)
	}
}

// TestSubscriptionHandler_Create_ExcludedKeys guards the handler-boundary wiring
// of the import-preview server-picker: the JSON body's excludedKeys must reach
// CreateInput.ExcludedKeys. Before the fix CreateSubscriptionRequest had no
// ExcludedKeys field, so json.Decode silently dropped it and every member was
// materialized regardless of the user's unchecks (silent NO-OP).
func TestSubscriptionHandler_Create_ExcludedKeys(t *testing.T) {
	store, err := subscription.NewStore(filepath.Join(t.TempDir(), "sub.json"))
	if err != nil {
		t.Fatalf("NewStore: %v", err)
	}
	svc := subscription.NewService(store, noopMutator{})
	h := NewSubscriptionHandler(svc, &fakePresenceProbe{installed: true})

	linkA := "vless://3a3b1c2e-9999-4321-aaaa-1234567890a1@a.example:443?security=tls&sni=a#A"
	linkB := "vless://3a3b1c2e-9999-4321-aaaa-1234567890a2@b.example:443?security=tls&sni=b#B"
	keyB := exclusionKeyOf(t, linkB)

	body, _ := json.Marshal(CreateSubscriptionRequest{
		Label:        "x",
		Inline:       linkA + "\n" + linkB,
		Enabled:      true,
		ExcludedKeys: []string{keyB},
	})
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/subscriptions/create", strings.NewReader(string(body)))
	rr := httptest.NewRecorder()
	h.Create(rr, req)

	if rr.Code != http.StatusOK {
		t.Fatalf("status=%d body=%s", rr.Code, rr.Body.String())
	}

	var resp SubscriptionResponse
	if err := json.Unmarshal(rr.Body.Bytes(), &resp); err != nil {
		t.Fatalf("decode response: %v body=%s", err, rr.Body.String())
	}
	wantTag := "sub-" + resp.Data.ID[:8] + "-" + keyB
	if !containsString(resp.Data.ExcludedTags, wantTag) {
		t.Fatalf("want %s in ExcludedTags %v", wantTag, resp.Data.ExcludedTags)
	}
	// The excluded member must NOT be materialized as an active member.
	if containsString(resp.Data.MemberTags, wantTag) {
		t.Fatalf("excluded-by-key member %s must not be materialized, MemberTags=%v", wantTag, resp.Data.MemberTags)
	}
}

// TestSubscriptionHandler_ExcludeLifecycle drives the full member-exclusion
// lifecycle of feature #383 through the REAL HTTP handlers + real
// subscription.Service, with only the sing-box ConfigMutator mocked (the same
// seam the C1 test used). It guards the cross-layer wiring end-to-end:
// preview → create-with-import-exclusion → post-create exclude → restore →
// last-member guard. Each step asserts on the handler-returned DTO so a
// regression in any handler→service hop fails the test (non-tautological).
func TestSubscriptionHandler_ExcludeLifecycle(t *testing.T) {
	// 3 valid vless share-links: real 8-4-4-4-12 UUIDs, security=tls&sni so
	// they pass vlink's regex (bare UUIDs / security=reality are rejected).
	linkA := "vless://3a3b1c2e-9999-4321-aaaa-1234567890a1@a.example:443?security=tls&sni=a#A"
	linkB := "vless://3a3b1c2e-9999-4321-aaaa-1234567890b2@b.example:443?security=tls&sni=b#B"
	linkC := "vless://3a3b1c2e-9999-4321-aaaa-1234567890c3@c.example:443?security=tls&sni=c#C"
	body := strings.Join([]string{linkA, linkB, linkC}, "\n")

	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.Write([]byte(body))
	}))
	t.Cleanup(srv.Close)

	keyA := exclusionKeyOf(t, linkA)
	keyB := exclusionKeyOf(t, linkB)
	keyC := exclusionKeyOf(t, linkC)

	store, err := subscription.NewStore(filepath.Join(t.TempDir(), "sub.json"))
	if err != nil {
		t.Fatalf("NewStore: %v", err)
	}
	svc := subscription.NewService(store, noopMutator{})
	h := NewSubscriptionHandler(svc, &fakePresenceProbe{installed: true})

	// 1+2. Preview: real handler must fetch+parse the URL and return all 3
	// members keyed by the tag suffix (8 hex chars).
	previewBody, _ := json.Marshal(PreviewURLRequest{URL: srv.URL})
	prr := httptest.NewRecorder()
	h.PreviewURL(prr, httptest.NewRequest(http.MethodPost, "/preview", strings.NewReader(string(previewBody))))
	if prr.Code != http.StatusOK {
		t.Fatalf("preview status=%d body=%s", prr.Code, prr.Body.String())
	}
	var preview struct {
		Data []struct {
			Key string `json:"key"`
		} `json:"data"`
	}
	if err := json.Unmarshal(prr.Body.Bytes(), &preview); err != nil {
		t.Fatalf("decode preview: %v body=%s", err, prr.Body.String())
	}
	if len(preview.Data) != 3 {
		t.Fatalf("preview members=%d want 3 (body=%s)", len(preview.Data), prr.Body.String())
	}
	previewKeys := make(map[string]bool, 3)
	hex8 := regexp.MustCompile(`^[0-9a-f]{8}$`)
	for _, m := range preview.Data {
		if !hex8.MatchString(m.Key) {
			t.Fatalf("preview key %q is not 8 hex chars", m.Key)
		}
		previewKeys[m.Key] = true
	}
	for _, k := range []string{keyA, keyB, keyC} {
		if !previewKeys[k] {
			t.Fatalf("derived key %q missing from preview keys %v", k, previewKeys)
		}
	}

	// 3. Create with import-exclusion of member B.
	createBody, _ := json.Marshal(CreateSubscriptionRequest{
		Label:        "lifecycle",
		URL:          srv.URL,
		Enabled:      true,
		ExcludedKeys: []string{keyB},
	})
	crr := httptest.NewRecorder()
	h.Create(crr, httptest.NewRequest(http.MethodPost, "/create", strings.NewReader(string(createBody))))
	if crr.Code != http.StatusOK {
		t.Fatalf("create status=%d body=%s", crr.Code, crr.Body.String())
	}
	var created SubscriptionResponse
	if err := json.Unmarshal(crr.Body.Bytes(), &created); err != nil {
		t.Fatalf("decode create: %v body=%s", err, crr.Body.String())
	}
	id := created.Data.ID
	idShort := id
	if len(idShort) > 8 {
		idShort = idShort[:8]
	}
	tagA := "sub-" + idShort + "-" + keyA
	tagB := "sub-" + idShort + "-" + keyB
	tagC := "sub-" + idShort + "-" + keyC

	if !containsString(created.Data.ExcludedTags, tagB) {
		t.Fatalf("post-create: %s not in ExcludedTags %v", tagB, created.Data.ExcludedTags)
	}
	if !memberDTOHasTag(created.Data.ExcludedMembers, tagB) {
		t.Fatalf("post-create: B not in ExcludedMembers (tags=%v)", memberDTOTags(created.Data.ExcludedMembers))
	}
	if containsString(created.Data.MemberTags, tagB) {
		t.Fatalf("post-create: excluded B leaked into MemberTags %v", created.Data.MemberTags)
	}
	if memberDTOHasTag(created.Data.Members, tagB) {
		t.Fatalf("post-create: excluded B leaked into Members %v", memberDTOTags(created.Data.Members))
	}
	if !containsString(created.Data.MemberTags, tagA) || !containsString(created.Data.MemberTags, tagC) {
		t.Fatalf("post-create: A and C must be active, MemberTags=%v", created.Data.MemberTags)
	}

	// 4. Post-create exclude of member C.
	exBody, _ := json.Marshal(ExcludeMembersRequest{MemberTags: []string{tagC}})
	err4 := httptest.NewRecorder()
	h.ExcludeMembers(err4, httptest.NewRequest(http.MethodPost, "/members/exclude?id="+id, strings.NewReader(string(exBody))))
	if err4.Code != http.StatusOK {
		t.Fatalf("exclude status=%d body=%s", err4.Code, err4.Body.String())
	}
	var afterExclude SubscriptionResponse
	if err := json.Unmarshal(err4.Body.Bytes(), &afterExclude); err != nil {
		t.Fatalf("decode exclude: %v body=%s", err, err4.Body.String())
	}
	if !containsString(afterExclude.Data.ExcludedTags, tagC) {
		t.Fatalf("after-exclude: C not in ExcludedTags %v", afterExclude.Data.ExcludedTags)
	}
	if !containsString(afterExclude.Data.ExcludedTags, tagB) {
		t.Fatalf("after-exclude: B must remain excluded, ExcludedTags=%v", afterExclude.Data.ExcludedTags)
	}
	if containsString(afterExclude.Data.MemberTags, tagC) {
		t.Fatalf("after-exclude: C still active, MemberTags=%v", afterExclude.Data.MemberTags)
	}
	if !containsString(afterExclude.Data.MemberTags, tagA) {
		t.Fatalf("after-exclude: A must stay active, MemberTags=%v", afterExclude.Data.MemberTags)
	}

	// 5. Restore member C.
	resBody, _ := json.Marshal(RestoreMembersRequest{MemberTags: []string{tagC}})
	rrr := httptest.NewRecorder()
	h.RestoreMembers(rrr, httptest.NewRequest(http.MethodPost, "/members/restore?id="+id, strings.NewReader(string(resBody))))
	if rrr.Code != http.StatusOK {
		t.Fatalf("restore status=%d body=%s", rrr.Code, rrr.Body.String())
	}
	var afterRestore SubscriptionResponse
	if err := json.Unmarshal(rrr.Body.Bytes(), &afterRestore); err != nil {
		t.Fatalf("decode restore: %v body=%s", err, rrr.Body.String())
	}
	if containsString(afterRestore.Data.ExcludedTags, tagC) {
		t.Fatalf("after-restore: C still in ExcludedTags %v", afterRestore.Data.ExcludedTags)
	}
	if !containsString(afterRestore.Data.MemberTags, tagC) {
		t.Fatalf("after-restore: C not back in MemberTags %v", afterRestore.Data.MemberTags)
	}
	// B was import-excluded (no stored ExcludedMember row → no URL match on
	// refresh), so it must remain excluded; restore must be surgical.
	if !containsString(afterRestore.Data.ExcludedTags, tagB) {
		t.Fatalf("after-restore: B must stay excluded, ExcludedTags=%v", afterRestore.Data.ExcludedTags)
	}

	// 6. Guard: excluding the last two active members (A + C) trips the
	// ALL_MEMBERS_EXCLUDED 409 via the handler.
	guardBody, _ := json.Marshal(ExcludeMembersRequest{MemberTags: []string{tagA, tagC}})
	grr := httptest.NewRecorder()
	h.ExcludeMembers(grr, httptest.NewRequest(http.MethodPost, "/members/exclude?id="+id, strings.NewReader(string(guardBody))))
	if grr.Code != http.StatusConflict {
		t.Fatalf("guard status=%d want 409 body=%s", grr.Code, grr.Body.String())
	}
	if !strings.Contains(grr.Body.String(), "ALL_MEMBERS_EXCLUDED") {
		t.Fatalf("guard body missing ALL_MEMBERS_EXCLUDED: %s", grr.Body.String())
	}
}

func exclusionKeyOf(t *testing.T, link string) string {
	t.Helper()
	parsed := vlink.ParseBatch([]string{link})
	if len(parsed.Outbounds) != 1 {
		t.Fatalf("link %q: want 1 parsed outbound, got %d (errors=%v)", link, len(parsed.Outbounds), parsed.Errors)
	}
	// Суффикс узкого тега совпадает с ключом превью, пока в фиде нет коллизий
	// узкого ключа — у фидов этих тестов их нет.
	tag := subscription.StableTag("x", parsed.Outbounds[0])
	return tag[len(tag)-8:]
}

func memberDTOHasTag(ms []SubscriptionMemberDTO, tag string) bool {
	for _, m := range ms {
		if m.Tag == tag {
			return true
		}
	}
	return false
}

func memberDTOTags(ms []SubscriptionMemberDTO) []string {
	out := make([]string, len(ms))
	for i, m := range ms {
		out[i] = m.Tag
	}
	return out
}

func containsString(ss []string, want string) bool {
	for _, s := range ss {
		if s == want {
			return true
		}
	}
	return false
}

func TestSubscriptionHandler_GetStream_MissingID_400(t *testing.T) {
	svc, _ := seedSubscription(t, 1)
	h := NewSubscriptionHandler(svc, &fakePresenceProbe{installed: true})

	req := httptest.NewRequest(http.MethodGet, "/api/singbox/subscriptions/get-stream", nil)
	rr := httptest.NewRecorder()
	h.GetStream(rr, req)

	if rr.Code != http.StatusBadRequest {
		t.Errorf("status=%d want 400 (body=%s)", rr.Code, rr.Body.String())
	}
}

func TestSubscriptionHandler_GetStream_UnknownID_404(t *testing.T) {
	svc, _ := seedSubscription(t, 1)
	h := NewSubscriptionHandler(svc, &fakePresenceProbe{installed: true})

	req := httptest.NewRequest(http.MethodGet, "/api/singbox/subscriptions/get-stream?id=does-not-exist", nil)
	rr := httptest.NewRecorder()
	h.GetStream(rr, req)

	if rr.Code != http.StatusNotFound {
		t.Errorf("status=%d want 404 (body=%s)", rr.Code, rr.Body.String())
	}
}

func TestSubscriptionHandler_GetStream_HeadersAreSSE(t *testing.T) {
	svc, subID := seedSubscription(t, 1)
	h := NewSubscriptionHandler(svc, &fakePresenceProbe{installed: true})

	req := httptest.NewRequest(http.MethodGet, "/api/singbox/subscriptions/get-stream?id="+subID, nil)
	rr := httptest.NewRecorder()
	h.GetStream(rr, req)

	if got := rr.Header().Get("Content-Type"); got != "text/event-stream" {
		t.Errorf("Content-Type=%q want text/event-stream", got)
	}
	if got := rr.Header().Get("Cache-Control"); got != "no-cache" {
		t.Errorf("Cache-Control=%q want no-cache", got)
	}
	if got := rr.Header().Get("X-Accel-Buffering"); got != "no" {
		t.Errorf("X-Accel-Buffering=%q want no", got)
	}
}

func TestToSubscriptionDTO_PreservesMemberLabel(t *testing.T) {
	in := subscription.Subscription{
		ID:    "sub-abc",
		Label: "Test",
		URL:   "https://example.com",
		Members: []subscription.MemberInfo{
			{Tag: "sub-abc-aaaa", Label: "🇺🇸 LA-1", Protocol: "vless", Server: "h", Port: 443},
			{Tag: "sub-abc-bbbb", Label: "", Protocol: "trojan", Server: "h", Port: 444},
		},
		MemberTags: []string{"sub-abc-aaaa", "sub-abc-bbbb"},
		OrphanTags: []string{},
	}
	dto := toSubscriptionDTO(in, true)
	_ = buildSubscriptionMetaDTO(in, true) // exercise the meta path too for compile coverage
	if len(dto.Members) != 2 {
		t.Fatalf("Members=%d want 2", len(dto.Members))
	}
	if dto.Members[0].Label != "🇺🇸 LA-1" {
		t.Errorf("Members[0].Label=%q want 🇺🇸 LA-1", dto.Members[0].Label)
	}
	// Verify it serializes correctly with omitempty.
	raw, _ := json.Marshal(dto.Members[0])
	if !strings.Contains(string(raw), `"label":"🇺🇸 LA-1"`) {
		t.Errorf("JSON doesn't contain Label: %s", raw)
	}
	raw2, _ := json.Marshal(dto.Members[1])
	if strings.Contains(string(raw2), `"label"`) {
		t.Errorf("empty Label should be omitted, got: %s", raw2)
	}
}

// TestToSubscriptionDTO_ProxyIndexGate verifies that proxyIndex is
// surfaced as -1 when ndmsProxyEnabled is false (issue: cards retained
// stale t2sN/ProxyN refs after the global "Create NDMS Proxy" toggle
// was switched off, even though the composite interfaces had been
// torn down by MigrateOff).
func TestToSubscriptionDTO_ProxyIndexGate(t *testing.T) {
	in := subscription.Subscription{
		ID:         "sub-gate",
		Label:      "Gate test",
		ProxyIndex: 7,
		ListenPort: 11007,
	}

	if dto := toSubscriptionDTO(in, true); dto.ProxyIndex != 7 {
		t.Errorf("enabled=true: ProxyIndex=%d want 7 (passthrough)", dto.ProxyIndex)
	}
	if dto := toSubscriptionDTO(in, false); dto.ProxyIndex != -1 {
		t.Errorf("enabled=false: ProxyIndex=%d want -1 (gated)", dto.ProxyIndex)
	}

	if meta := buildSubscriptionMetaDTO(in, true); meta.ProxyIndex != 7 {
		t.Errorf("meta enabled=true: ProxyIndex=%d want 7", meta.ProxyIndex)
	}
	if meta := buildSubscriptionMetaDTO(in, false); meta.ProxyIndex != -1 {
		t.Errorf("meta enabled=false: ProxyIndex=%d want -1", meta.ProxyIndex)
	}
}

func TestSubscriptionHandler_GetStream_DoneIncludesExcluded(t *testing.T) {
	linkA := "vless://3a3b1c2e-9999-4321-aaaa-1234567890a1@a.example:443?security=tls&sni=a#A"
	linkB := "vless://3a3b1c2e-9999-4321-aaaa-1234567890b2@b.example:443?security=tls&sni=b#B"
	body := linkA + "\n" + linkB
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, _ *http.Request) {
		w.Write([]byte(body))
	}))
	t.Cleanup(srv.Close)

	store, err := subscription.NewStore(filepath.Join(t.TempDir(), "sub.json"))
	if err != nil {
		t.Fatalf("NewStore: %v", err)
	}
	svc := subscription.NewService(store, noopMutator{})
	h := NewSubscriptionHandler(svc, &fakePresenceProbe{installed: true})

	// create from URL → оба члена материализованы
	createBody, _ := json.Marshal(CreateSubscriptionRequest{Label: "x", URL: srv.URL, Enabled: true})
	crr := httptest.NewRecorder()
	h.Create(crr, httptest.NewRequest(http.MethodPost, "/create", strings.NewReader(string(createBody))))
	if crr.Code != http.StatusOK {
		t.Fatalf("create status=%d body=%s", crr.Code, crr.Body.String())
	}
	var created SubscriptionResponse
	if err := json.Unmarshal(crr.Body.Bytes(), &created); err != nil {
		t.Fatalf("decode create: %v body=%s", err, crr.Body.String())
	}
	id := created.Data.ID
	excludeTag := created.Data.MemberTags[0]

	// post-create exclude одного члена → пишет строку в ExcludedMembers (service.go:1087)
	exBody, _ := json.Marshal(ExcludeMembersRequest{MemberTags: []string{excludeTag}})
	exr := httptest.NewRecorder()
	h.ExcludeMembers(exr, httptest.NewRequest(http.MethodPost, "/members/exclude?id="+id, strings.NewReader(string(exBody))))
	if exr.Code != http.StatusOK {
		t.Fatalf("exclude status=%d body=%s", exr.Code, exr.Body.String())
	}

	// stream: событие done обязано нести исключённого члена
	rr := httptest.NewRecorder()
	h.GetStream(rr, httptest.NewRequest(http.MethodGet, "/get-stream?id="+id, nil))
	if rr.Code != http.StatusOK {
		t.Fatalf("stream status=%d body=%s", rr.Code, rr.Body.String())
	}
	_, doneData, ok := strings.Cut(rr.Body.String(), "event: done\ndata: ")
	if !ok {
		t.Fatalf("no done event: %s", rr.Body.String())
	}
	doneData, _, _ = strings.Cut(doneData, "\n")
	var done SubscriptionStreamDoneDTO
	if err := json.Unmarshal([]byte(doneData), &done); err != nil {
		t.Fatalf("unmarshal done: %v (%s)", err, doneData)
	}
	if !containsString(done.ExcludedTags, excludeTag) {
		t.Fatalf("excludedTags missing %s: %v", excludeTag, done.ExcludedTags)
	}
	if !memberDTOHasTag(done.ExcludedMembers, excludeTag) {
		t.Fatalf("excludedMembers missing %s: %v", excludeTag, memberDTOTags(done.ExcludedMembers))
	}
}

// oneVlessLink — одна валидная share-ссылка: тело файлового источника
// в тестах ниже (один участник → проверяемое len(...) == 1).
const oneVlessLink = "vless://3a3b1c2e-9999-4321-aaaa-1234567890a1@a.example:443?security=tls&sni=a#A\n"

// fileSourceHandler собирает хендлер, чей файловый источник ограничен
// свежим TempDir, и возвращает сервис и этот каталог. Всё, что снаружи
// каталога, сервис отбивает sysfiles.ErrPathDenied.
func fileSourceHandler(t *testing.T) (*SubscriptionHandler, *subscription.Service, string) {
	t.Helper()
	store, err := subscription.NewStore(filepath.Join(t.TempDir(), "sub.json"))
	if err != nil {
		t.Fatalf("NewStore: %v", err)
	}
	svc := subscription.NewService(store, noopMutator{})
	dir := t.TempDir()
	svc.SetFileSandbox(sysfiles.NewSandbox([]sysfiles.Root{{Path: dir, Label: "t"}}))
	return NewSubscriptionHandler(svc, &fakePresenceProbe{installed: true}), svc, dir
}

func writeLinkFile(t *testing.T, dir, name string) string {
	t.Helper()
	p := filepath.Join(dir, name)
	if err := os.WriteFile(p, []byte(oneVlessLink), 0o644); err != nil {
		t.Fatalf("WriteFile: %v", err)
	}
	return p
}

// TestSubscriptionHandler_Create_FileSource сторожит проводку третьего
// источника через границу API: path из тела должен дойти до CreateInput,
// а оба конвертера — вернуть path/isFile наружу.
func TestSubscriptionHandler_Create_FileSource(t *testing.T) {
	h, svc, dir := fileSourceHandler(t)
	p := writeLinkFile(t, dir, "sub.txt")

	rr := postJSON(t, h.Create, "/api/singbox/subscriptions/create",
		CreateSubscriptionRequest{Label: "f", Path: p, Enabled: true})
	if rr.Code != http.StatusOK {
		t.Fatalf("status=%d body=%s", rr.Code, rr.Body.String())
	}
	var resp SubscriptionResponse
	if err := json.Unmarshal(rr.Body.Bytes(), &resp); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	if !resp.Data.IsFile || resp.Data.Path != p || len(resp.Data.MemberTags) != 1 {
		t.Fatalf("isFile=%v path=%q members=%d", resp.Data.IsFile, resp.Data.Path, len(resp.Data.MemberTags))
	}

	// Второй конвертер — meta-событие /get-stream. Он собирается отдельно
	// от toSubscriptionDTO, поэтому забытое поле там ловится только здесь:
	// карточка, отрисованная стримом, иначе теряет «источник — файл».
	all := svc.List()
	if len(all) != 1 {
		t.Fatalf("subscriptions=%d want 1", len(all))
	}
	meta := buildSubscriptionMetaDTO(all[0], true)
	if !meta.IsFile || meta.Path != p {
		t.Fatalf("meta isFile=%v path=%q", meta.IsFile, meta.Path)
	}
}

// TestSubscriptionHandler_Create_PathDenied_400 фиксирует класс ошибки:
// путь вне разрешённых корней — ввод пользователя (400 PATH_DENIED),
// а не внутренний сбой (500).
func TestSubscriptionHandler_Create_PathDenied_400(t *testing.T) {
	h, _, _ := fileSourceHandler(t)
	outside := writeLinkFile(t, t.TempDir(), "x.txt")

	rr := postJSON(t, h.Create, "/api/singbox/subscriptions/create",
		CreateSubscriptionRequest{Label: "f", Path: outside, Enabled: true})
	if rr.Code != http.StatusBadRequest {
		t.Fatalf("status=%d want 400, body=%s", rr.Code, rr.Body.String())
	}
	if !strings.Contains(rr.Body.String(), "PATH_DENIED") {
		t.Fatalf("body=%s want PATH_DENIED", rr.Body.String())
	}
}

func TestSubscriptionHandler_PreviewPath(t *testing.T) {
	h, _, dir := fileSourceHandler(t)
	p := writeLinkFile(t, dir, "sub.txt")

	rr := postJSON(t, h.PreviewURL, "/api/singbox/subscriptions/preview",
		PreviewURLRequest{Path: p})
	if rr.Code != http.StatusOK {
		t.Fatalf("status=%d body=%s", rr.Code, rr.Body.String())
	}
	var resp struct {
		Data []subscription.PreviewMember `json:"data"`
	}
	if err := json.Unmarshal(rr.Body.Bytes(), &resp); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}
	if len(resp.Data) != 1 || resp.Data[0].Server != "a.example" {
		t.Fatalf("members=%+v", resp.Data)
	}

	// Отказ по корням — ввод пользователя (400), а не сбой апстрима (502).
	outside := writeLinkFile(t, t.TempDir(), "x.txt")
	rr = postJSON(t, h.PreviewURL, "/api/singbox/subscriptions/preview",
		PreviewURLRequest{Path: outside})
	if rr.Code != http.StatusBadRequest || !strings.Contains(rr.Body.String(), "PATH_DENIED") {
		t.Fatalf("status=%d body=%s", rr.Code, rr.Body.String())
	}
}

// F417/F418: опечатка в пути (файла нет, каталог) — ввод пользователя (400
// FILE_UNREADABLE), а не «провайдер недоступен» (502); оба источника в одном
// теле — отказ, как у Create, а не молчаливый выбор файла.
func TestSubscriptionHandler_PreviewPath_InputErrors(t *testing.T) {
	h, _, dir := fileSourceHandler(t)
	for _, tc := range []struct {
		name string
		req  PreviewURLRequest
		code string
	}{
		{"нет файла", PreviewURLRequest{Path: filepath.Join(dir, "missing.txt")}, "FILE_UNREADABLE"},
		{"каталог", PreviewURLRequest{Path: dir}, "FILE_UNREADABLE"},
		{"оба источника", PreviewURLRequest{Path: writeLinkFile(t, dir, "sub.txt"), URL: "https://provider.example/sub"}, "INVALID_INPUT"},
	} {
		rr := postJSON(t, h.PreviewURL, "/api/singbox/subscriptions/preview", tc.req)
		if rr.Code != http.StatusBadRequest || !strings.Contains(rr.Body.String(), tc.code) {
			t.Errorf("%s: status=%d body=%s, want 400 %s", tc.name, rr.Code, rr.Body.String(), tc.code)
		}
	}
}

// TestSubscriptionHandler_Create_TwoSources_400 фиксирует класс ошибки:
// два источника в одном теле — ввод пользователя (400 INVALID_INPUT),
// а не внутренний сбой (500 + Warn со свободным вводом в app-лог).
func TestSubscriptionHandler_Create_TwoSources_400(t *testing.T) {
	h, _, dir := fileSourceHandler(t)
	p := writeLinkFile(t, dir, "sub.txt")

	rr := postJSON(t, h.Create, "/api/singbox/subscriptions/create",
		CreateSubscriptionRequest{Label: "f", URL: "https://example.com/sub", Path: p, Enabled: true})
	if rr.Code != http.StatusBadRequest {
		t.Fatalf("status=%d want 400, body=%s", rr.Code, rr.Body.String())
	}
	if !strings.Contains(rr.Body.String(), "INVALID_INPUT") {
		t.Fatalf("body=%s want INVALID_INPUT", rr.Body.String())
	}
}

// TestSubscriptionHandler_Update_URLOnInline_400 — та же граница на PUT:
// смена источника у созданной подписки отбивается как ввод, не как 500.
func TestSubscriptionHandler_Update_URLOnInline_400(t *testing.T) {
	h, _, _ := fileSourceHandler(t)

	rr := postJSON(t, h.Create, "/api/singbox/subscriptions/create",
		CreateSubscriptionRequest{Label: "i", Inline: oneVlessLink, Enabled: true})
	if rr.Code != http.StatusOK {
		t.Fatalf("create status=%d body=%s", rr.Code, rr.Body.String())
	}
	var created SubscriptionResponse
	if err := json.Unmarshal(rr.Body.Bytes(), &created); err != nil {
		t.Fatalf("unmarshal: %v", err)
	}

	newURL := "https://example.com/sub"
	body, _ := json.Marshal(UpdateSubscriptionRequest{URL: &newURL})
	req := httptest.NewRequest(http.MethodPut,
		"/api/singbox/subscriptions/update?id="+created.Data.ID, strings.NewReader(string(body)))
	rec := httptest.NewRecorder()
	h.Update(rec, req)

	if rec.Code != http.StatusBadRequest {
		t.Fatalf("status=%d want 400, body=%s", rec.Code, rec.Body.String())
	}
	if !strings.Contains(rec.Body.String(), "INVALID_INPUT") {
		t.Fatalf("body=%s want INVALID_INPUT", rec.Body.String())
	}
}

func (noopMutator) CreateProxy(context.Context, int, int, string) (bool, error) {
	return true, nil
}

// orphanMutator — noopMutator, у которого в слоте лежит ещё и сирота
// подписки (оставлена из-за ссылки).
type orphanMutator struct {
	noopMutator
	extra string
}

func (m *orphanMutator) DeclaredOutboundTags() []string { return []string{m.extra} }

// routerRefsFor — роутер ссылается правилом #2 ровно на один тег.
type routerRefsFor string

func (r routerRefsFor) RulesReferencing(tag string) []int {
	if tag == string(r) {
		return []int{2}
	}
	return nil
}
func (routerRefsFor) OutboundReferenceLocations(string) []string { return nil }

// Удаление подписки проверяет ссылки по всем её outbound'ам в слоте, включая
// сироту, а не только по группе и членам (F761).
func TestSubscriptionHandler_Delete_RefusesReferencedOrphan(t *testing.T) {
	store, err := subscription.NewStore(filepath.Join(t.TempDir(), "sub.json"))
	if err != nil {
		t.Fatal(err)
	}
	mut := &orphanMutator{}
	h := NewSubscriptionHandler(subscription.NewService(store, mut), &fakePresenceProbe{installed: true})
	body, _ := json.Marshal(CreateSubscriptionRequest{Label: "x", Enabled: true,
		Inline: "vless://3a3b1c2e-9999-4321-aaaa-1234567890a1@a.example:443?security=tls&sni=a#A"})
	rr := httptest.NewRecorder()
	h.Create(rr, httptest.NewRequest(http.MethodPost, "/api/singbox/subscriptions/create", strings.NewReader(string(body))))
	var created SubscriptionResponse
	if err := json.Unmarshal(rr.Body.Bytes(), &created); err != nil || rr.Code != http.StatusOK {
		t.Fatalf("create: %d %s", rr.Code, rr.Body.String())
	}
	mut.extra = created.Data.SelectorTag + "-deadbeef"
	h.SetOutboundRefCheckers(nil, routerRefsFor(mut.extra), nil)

	rr = httptest.NewRecorder()
	h.Delete(rr, httptest.NewRequest(http.MethodDelete, "/api/singbox/subscriptions/delete?id="+created.Data.ID, nil))
	if rr.Code != http.StatusConflict {
		t.Fatalf("сирота со ссылкой из правила: %d %s, want 409", rr.Code, rr.Body.String())
	}
}

// Снятие последнего члена inline-подписки сносит её целиком, поэтому проверяет
// ссылки как Delete, а не теряет outbound молча (F761).
func TestSubscriptionHandler_RemoveMember_LastRefusedWhileReferenced(t *testing.T) {
	store, err := subscription.NewStore(filepath.Join(t.TempDir(), "sub.json"))
	if err != nil {
		t.Fatal(err)
	}
	h := NewSubscriptionHandler(subscription.NewService(store, &noopMutator{}), &fakePresenceProbe{installed: true})
	body, _ := json.Marshal(CreateSubscriptionRequest{Label: "x", Enabled: true,
		Inline: "vless://3a3b1c2e-9999-4321-aaaa-1234567890a1@a.example:443?security=tls&sni=a#A"})
	rr := httptest.NewRecorder()
	h.Create(rr, httptest.NewRequest(http.MethodPost, "/api/singbox/subscriptions/create", strings.NewReader(string(body))))
	var created SubscriptionResponse
	if err := json.Unmarshal(rr.Body.Bytes(), &created); err != nil || rr.Code != http.StatusOK {
		t.Fatalf("create: %d %s", rr.Code, rr.Body.String())
	}
	id, tag := created.Data.ID, created.Data.MemberTags[0]
	remove := func() *httptest.ResponseRecorder {
		rr := httptest.NewRecorder()
		h.RemoveMember(rr, httptest.NewRequest(http.MethodPost, "/api/singbox/subscriptions/members/remove?id="+id,
			strings.NewReader(`{"memberTag":"`+tag+`"}`)))
		return rr
	}

	h.SetOutboundRefCheckers(nil, routerRefsFor(tag), nil)
	if rr := remove(); rr.Code != http.StatusConflict || !strings.Contains(rr.Body.String(), "tunnel_referenced") {
		t.Fatalf("последний член со ссылкой из правила: %d %s, want 409 tunnel_referenced", rr.Code, rr.Body.String())
	}
	if _, err := store.Get(id); err != nil {
		t.Fatalf("подписка не должна быть снята: %v", err)
	}

	h.SetOutboundRefCheckers(nil, routerRefsFor("другой-тег"), nil)
	if rr := remove(); rr.Code != http.StatusOK {
		t.Fatalf("без ссылок: %d %s, want 200", rr.Code, rr.Body.String())
	}
	if _, err := store.Get(id); err == nil {
		t.Fatal("без ссылок последний член сносит подписку")
	}
}

// Ссылки в неактивных копиях не блокируют удаление, но ищутся после него (F761).
func TestSubscriptionHandler_Delete_LooksForLeftoverRefs(t *testing.T) {
	store, err := subscription.NewStore(filepath.Join(t.TempDir(), "sub.json"))
	if err != nil {
		t.Fatal(err)
	}
	h := NewSubscriptionHandler(subscription.NewService(store, &noopMutator{}), &fakePresenceProbe{installed: true})
	body, _ := json.Marshal(CreateSubscriptionRequest{Label: "x", Enabled: true,
		Inline: "vless://3a3b1c2e-9999-4321-aaaa-1234567890a1@a.example:443?security=tls&sni=a#A"})
	rr := httptest.NewRecorder()
	h.Create(rr, httptest.NewRequest(http.MethodPost, "/api/singbox/subscriptions/create", strings.NewReader(string(body))))
	var created SubscriptionResponse
	if err := json.Unmarshal(rr.Body.Bytes(), &created); err != nil || rr.Code != http.StatusOK {
		t.Fatalf("create: %d %s", rr.Code, rr.Body.String())
	}
	var asked []string
	h.SetLeftoverRefs(func(tags []string) []string {
		if _, err := store.Get(created.Data.ID); err == nil {
			t.Error("поиск ссылок раньше удаления")
		}
		asked = tags
		return tags
	})
	rr = httptest.NewRecorder()
	h.Delete(rr, httptest.NewRequest(http.MethodDelete, "/api/singbox/subscriptions/delete?id="+created.Data.ID, nil))
	if rr.Code != http.StatusOK {
		t.Fatalf("%d %s", rr.Code, rr.Body.String())
	}
	if !slices.Contains(asked, created.Data.SelectorTag) {
		t.Fatalf("теги: %v", asked)
	}
}

type recordingSubMutator struct {
	noopMutator
	mu  sync.Mutex
	obs map[string][]byte
}

func (m *recordingSubMutator) AddOutbound(tag string, body []byte) error {
	m.mu.Lock()
	defer m.mu.Unlock()
	if m.obs == nil {
		m.obs = make(map[string][]byte)
	}
	m.obs[tag] = append([]byte(nil), body...)
	return nil
}

func (m *recordingSubMutator) SubscriptionOutbounds() []map[string]any {
	m.mu.Lock()
	defer m.mu.Unlock()
	var out []map[string]any
	for tag, raw := range m.obs {
		var ob map[string]any
		if json.Unmarshal(raw, &ob) == nil {
			ob["tag"] = tag
			out = append(out, ob)
		}
	}
	return out
}

type fakeTunnelCreator struct {
	got vlink.ParsedOutbound
	res singbox.TunnelInfo
	err error
}

func (f *fakeTunnelCreator) AddTunnelFromOutbound(_ context.Context, parsed vlink.ParsedOutbound) (singbox.TunnelInfo, error) {
	f.got = parsed
	if f.err != nil {
		return singbox.TunnelInfo{}, f.err
	}
	return f.res, nil
}

func TestSubscriptionHandler_CreateTunnelFromMember(t *testing.T) {
	store, err := subscription.NewStore(filepath.Join(t.TempDir(), "sub.json"))
	if err != nil {
		t.Fatal(err)
	}
	mut := &recordingSubMutator{}
	svc := subscription.NewService(store, mut)
	sub, err := svc.Create(context.Background(), subscription.CreateInput{
		Label:   "Demo",
		Inline:  "vless://3a3b1c2e-9999-4321-aaaa-1234567890a1@de.example:443?security=tls&sni=de.example#DE-Node",
		Enabled: true,
	})
	if err != nil {
		t.Fatalf("Create: %v", err)
	}
	memberTag := sub.MemberTags[0]

	creator := &fakeTunnelCreator{
		res: singbox.TunnelInfo{
			Tag:             "DE-Node",
			Protocol:        "vless",
			Server:          "de.example",
			Port:            443,
			ListenPort:      1084,
			ProxyInterface:  "Proxy4",
			KernelInterface: "t2s4",
			Running:         true,
		},
	}
	h := NewSubscriptionHandler(svc, &fakePresenceProbe{installed: true})
	h.SetTunnelCreator(creator)

	// 1. Success returns SingboxTunnelDTO with kernelInterface.
	rr := httptest.NewRecorder()
	h.CreateTunnelFromMember(rr, httptest.NewRequest(
		http.MethodPost,
		"/api/singbox/subscriptions/members/to-tunnel?id="+sub.ID,
		strings.NewReader(`{"memberTag":"`+memberTag+`"}`),
	))
	if rr.Code != http.StatusOK {
		t.Fatalf("success status=%d body=%s", rr.Code, rr.Body.String())
	}
	if creator.got.Tag != "DE-Node" || creator.got.Server != "de.example" {
		t.Fatalf("creator got unexpected outbound: %+v", creator.got)
	}
	var okResp CreateTunnelFromMemberResponse
	if err := json.Unmarshal(rr.Body.Bytes(), &okResp); err != nil {
		t.Fatalf("decode response: %v", err)
	}
	if !okResp.Success || okResp.Data.KernelInterface != "t2s4" || okResp.Data.Tag != "DE-Node" {
		t.Fatalf("unexpected response payload: %+v", okResp)
	}

	// 2. Duplicate -> 409 TUNNEL_DUPLICATE with existingTag.
	creator.err = &singbox.TunnelDuplicateError{ExistingTag: "DE-Node"}
	rr = httptest.NewRecorder()
	h.CreateTunnelFromMember(rr, httptest.NewRequest(
		http.MethodPost,
		"/api/singbox/subscriptions/members/to-tunnel?id="+sub.ID,
		strings.NewReader(`{"memberTag":"`+memberTag+`"}`),
	))
	if rr.Code != http.StatusConflict || !strings.Contains(rr.Body.String(), "TUNNEL_DUPLICATE") || !strings.Contains(rr.Body.String(), "DE-Node") {
		t.Fatalf("duplicate status=%d body=%s, want 409 TUNNEL_DUPLICATE", rr.Code, rr.Body.String())
	}

	// Протокол вне сборки бинаря -> 422 VALIDATION_FAILED.
	creator.err = fmt.Errorf("naive: %w", &singbox.MissingBuildTagError{Tag: "with_naive_outbound", Protocol: "naive"})
	rr = httptest.NewRecorder()
	h.CreateTunnelFromMember(rr, httptest.NewRequest(
		http.MethodPost,
		"/api/singbox/subscriptions/members/to-tunnel?id="+sub.ID,
		strings.NewReader(`{"memberTag":"`+memberTag+`"}`),
	))
	if rr.Code != http.StatusUnprocessableEntity || !strings.Contains(rr.Body.String(), "VALIDATION_FAILED") {
		t.Fatalf("build tag status=%d body=%s, want 422 VALIDATION_FAILED", rr.Code, rr.Body.String())
	}
	creator.err = nil

	// Неизвестная подписка -> 404 NOT_FOUND.
	rr = httptest.NewRecorder()
	h.CreateTunnelFromMember(rr, httptest.NewRequest(
		http.MethodPost,
		"/api/singbox/subscriptions/members/to-tunnel?id=missing-sub",
		strings.NewReader(`{"memberTag":"`+memberTag+`"}`),
	))
	if rr.Code != http.StatusNotFound || !strings.Contains(rr.Body.String(), `"NOT_FOUND"`) {
		t.Fatalf("missing subscription status=%d body=%s, want 404 NOT_FOUND", rr.Code, rr.Body.String())
	}

	// 3. Unknown member -> 404 MEMBER_NOT_FOUND.
	rr = httptest.NewRecorder()
	h.CreateTunnelFromMember(rr, httptest.NewRequest(
		http.MethodPost,
		"/api/singbox/subscriptions/members/to-tunnel?id="+sub.ID,
		strings.NewReader(`{"memberTag":"missing-member"}`),
	))
	if rr.Code != http.StatusNotFound || !strings.Contains(rr.Body.String(), "MEMBER_NOT_FOUND") {
		t.Fatalf("missing member status=%d body=%s, want 404 MEMBER_NOT_FOUND", rr.Code, rr.Body.String())
	}

	// 4. Empty memberTag -> 400.
	rr = httptest.NewRecorder()
	h.CreateTunnelFromMember(rr, httptest.NewRequest(
		http.MethodPost,
		"/api/singbox/subscriptions/members/to-tunnel?id="+sub.ID,
		strings.NewReader(`{"memberTag":"  "}`),
	))
	if rr.Code != http.StatusBadRequest {
		t.Fatalf("empty memberTag status=%d, want 400", rr.Code)
	}

	// 5. Missing sing-box binary -> 412 SINGBOX_NOT_INSTALLED.
	hMissing := NewSubscriptionHandler(svc, &fakePresenceProbe{installed: false})
	hMissing.SetTunnelCreator(creator)
	rr = httptest.NewRecorder()
	hMissing.CreateTunnelFromMember(rr, httptest.NewRequest(
		http.MethodPost,
		"/api/singbox/subscriptions/members/to-tunnel?id="+sub.ID,
		strings.NewReader(`{"memberTag":"`+memberTag+`"}`),
	))
	if rr.Code != http.StatusPreconditionFailed || !strings.Contains(rr.Body.String(), "SINGBOX_NOT_INSTALLED") {
		t.Fatalf("missing sing-box status=%d body=%s, want 412", rr.Code, rr.Body.String())
	}
}
