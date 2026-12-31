package api

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// mockRouterSvc satisfies router.Service with controllable return values.
type mockRouterSvc struct {
	addRuleSetErr error
	bindMAC       string
	bindPolicy    string
	bindErr       error
	stagingStatus router.StagingStatus
	applyErr      error
	applyRes      orchestrator.ValidationResult
	discardErr    error
	datFileErr    error
	// switchTarget is written from the handler's async goroutine (SwitchMode
	// responds 202-style before the service call) and polled by the test —
	// guard it or `go test -race` trips.
	switchMu     sync.Mutex
	switchTarget string
	switchErr    error
	settings     storage.SingboxRouterSettings
	// updateSettingsErr, when set, is returned by UpdateSettings so handler
	// error-mapping (e.g. QOS_CLASSES_INVALID → 400) can be asserted.
	updateSettingsErr error
	// bulkOutboundErr / bulkDetourErr, when set, are returned by
	// BulkSetRuleOutbound / BulkSetRuleSetDetour so handler error-mapping can
	// be asserted without a real ServiceImpl.
	bulkOutboundErr error
	bulkDetourErr   error
	// teardownErr, when set, is returned by TeardownAutolistObjects so the
	// handler error-mapping (409 conflict) can be asserted.
	teardownErr         error
	teardownBackupSaved bool
	teardownCalls       int
	// restoreErr, when set, is returned by RestoreAutolistObjects so the
	// restore handler error-mapping (404/409) can be asserted.
	restoreErr error
	// backup* feed AutolistBackupInfo for the GET handler.
	backupExists     bool
	backupCapturedAt time.Time
	// dnsRuleErr, when set, is returned by AddDNSRule/UpdateDNSRule so the
	// DNS-preset error mapping (reserved tag vs managed rule) can be asserted.
	dnsRuleErr error
	// natPreview / natPreviewErr feed the policy-tun source-preserve preview.
	natPreview    []router.NATSegmentInfo
	natPreviewErr error
	// applyCalls / discardCalls count invocations of ApplyStaging /
	// DiscardStaging so handlers can be asserted to actually call the service.
	applyCalls   int
	discardCalls int
	// policies backs ListPolicies for composition assertions.
	policies []router.PolicyInfo
	// ruleSetMatch* feed MatchRuleSets and capture its read-only query.
	ruleSetMatchResults []router.RuleSetMatchResult
	ruleSetMatchErr     error
	ruleSetMatchInput   string
	ruleSetMatchTags    []string
}

func (m *mockRouterSvc) Reconcile(ctx context.Context) error { return nil }
func (m *mockRouterSvc) SwitchRoutingMode(ctx context.Context, target string) error {
	m.switchMu.Lock()
	m.switchTarget = target
	m.switchMu.Unlock()
	return m.switchErr
}
func (m *mockRouterSvc) ParkForExternalEngine(ctx context.Context) error { return nil }

func (m *mockRouterSvc) switchedTarget() string {
	m.switchMu.Lock()
	defer m.switchMu.Unlock()
	return m.switchTarget
}
func (m *mockRouterSvc) GetStatus(ctx context.Context) (router.Status, error) {
	return router.Status{}, nil
}
func (m *mockRouterSvc) GetSettings(ctx context.Context) (storage.SingboxRouterSettings, error) {
	return m.settings, nil
}
func (m *mockRouterSvc) UpdateSettings(ctx context.Context, s storage.SingboxRouterSettings) error {
	if m.updateSettingsErr != nil {
		return m.updateSettingsErr
	}
	m.settings = s
	return nil
}
func (m *mockRouterSvc) UpdateSettingsWith(ctx context.Context, edit func(*storage.SingboxRouterSettings) error) error {
	sr := m.settings
	if err := edit(&sr); err != nil {
		return err
	}
	return m.UpdateSettings(ctx, sr)
}
func (m *mockRouterSvc) ListWANInterfaces(ctx context.Context) ([]router.WANInterfaceInfo, error) {
	return nil, nil
}
func (m *mockRouterSvc) ListBindableInterfaces(ctx context.Context) ([]router.WANInterfaceInfo, error) {
	return []router.WANInterfaceInfo{{Name: "ipsec0", Label: "IPSec", Up: true}}, nil
}
func (m *mockRouterSvc) PolicyTunNATPreview(ctx context.Context) (router.NATPreview, error) {
	return router.NATPreview{Segments: m.natPreview}, m.natPreviewErr
}
func (m *mockRouterSvc) ListRules(ctx context.Context) ([]router.Rule, error) { return nil, nil }
func (m *mockRouterSvc) AddRule(ctx context.Context, rule router.Rule) error  { return nil }
func (m *mockRouterSvc) UpdateRule(ctx context.Context, index int, rule router.Rule, expected *router.Rule) error {
	return nil
}
func (m *mockRouterSvc) DeleteRule(ctx context.Context, index int, expected *router.Rule) error {
	return nil
}
func (m *mockRouterSvc) TeardownAutolistObjects(ctx context.Context) (router.AutolistTeardownResult, error) {
	m.teardownCalls++
	return router.AutolistTeardownResult{BackupSaved: m.teardownBackupSaved}, m.teardownErr
}
func (m *mockRouterSvc) RestoreAutolistObjects(ctx context.Context) error { return m.restoreErr }
func (m *mockRouterSvc) AutolistBackupInfo(ctx context.Context) (bool, time.Time, error) {
	return m.backupExists, m.backupCapturedAt, nil
}
func (m *mockRouterSvc) DeleteAutolistBackup(ctx context.Context) error { return nil }
func (m *mockRouterSvc) BulkSetRuleOutbound(ctx context.Context, indices []int, outbound string, expected []router.Rule) error {
	return m.bulkOutboundErr
}
func (m *mockRouterSvc) MoveRule(ctx context.Context, from, to int, expected *router.Rule) error {
	return nil
}
func (m *mockRouterSvc) SetRouteFinal(ctx context.Context, tag string) error        { return nil }
func (m *mockRouterSvc) ListRuleSets(ctx context.Context) ([]router.RuleSet, error) { return nil, nil }
func (m *mockRouterSvc) AddRuleSet(ctx context.Context, rs router.RuleSet) error {
	return m.addRuleSetErr
}
func (m *mockRouterSvc) UpdateRuleSet(ctx context.Context, tag string, rs router.RuleSet) error {
	return nil
}
func (m *mockRouterSvc) BulkSetRuleSetDetour(ctx context.Context, tags []string, detour string) error {
	return m.bulkDetourErr
}
func (m *mockRouterSvc) DeleteRuleSet(ctx context.Context, tag string, force bool) error {
	return nil
}
func (m *mockRouterSvc) DatRuleSetURL(ctx context.Context, kind string, tags []string) (string, error) {
	q := "kind=" + kind
	for _, tag := range tags {
		q += "&tag=" + tag
	}
	return "http://127.0.0.1:2222/api/singbox/router/rulesets/dat-srs?" + q + "&token=test", nil
}
func (m *mockRouterSvc) DatRuleSetFile(ctx context.Context, kind string, tags []string, token string) (string, error) {
	if m.datFileErr != nil {
		return "", m.datFileErr
	}
	return "", router.ErrDatRuleSetForbidden
}
func (m *mockRouterSvc) ListCompositeOutbounds(ctx context.Context) ([]router.CompositeOutboundView, error) {
	return nil, nil
}
func (m *mockRouterSvc) AddCompositeOutbound(ctx context.Context, o router.Outbound) error {
	return nil
}
func (m *mockRouterSvc) UpdateCompositeOutbound(ctx context.Context, tag string, o router.Outbound) error {
	return nil
}
func (m *mockRouterSvc) SetCompositeOutboundMembers(ctx context.Context, tag string, members []string) error {
	return nil
}
func (m *mockRouterSvc) InsertRule(ctx context.Context, index int, r router.Rule, check router.RuleCheck) error {
	return nil
}
func (m *mockRouterSvc) ReplaceUserRule(ctx context.Context, index int, r router.Rule, check router.RuleCheck) error {
	return nil
}
func (m *mockRouterSvc) DeleteUserRule(ctx context.Context, index int, check router.RuleCheck) (router.Rule, error) {
	return router.Rule{}, nil
}
func (m *mockRouterSvc) MoveUserRule(ctx context.Context, from, to int, check router.RuleCheck) error {
	return nil
}
func (m *mockRouterSvc) SetUserRuleOutbound(ctx context.Context, index int, outbound string, check router.RuleCheck) error {
	return nil
}
func (m *mockRouterSvc) DeleteCompositeOutbound(ctx context.Context, tag string, force bool) error {
	return nil
}
func (m *mockRouterSvc) ApplyPreset(ctx context.Context, presetID, outboundTag, label string) error {
	return nil
}
func (m *mockRouterSvc) ListPresets() ([]router.Preset, error) { return nil, nil }
func (m *mockRouterSvc) ListPolicies(ctx context.Context) ([]router.PolicyInfo, error) {
	return m.policies, nil
}
func (m *mockRouterSvc) CreatePolicy(ctx context.Context, description string) (router.PolicyInfo, error) {
	return router.PolicyInfo{Name: "Policy0", Description: description}, nil
}
func (m *mockRouterSvc) ListPolicyDevices(ctx context.Context, policyName string) ([]router.PolicyDevice, error) {
	return []router.PolicyDevice{}, nil
}
func (m *mockRouterSvc) BindDevice(ctx context.Context, mac, policyName string) error {
	m.bindMAC = mac
	m.bindPolicy = policyName
	return m.bindErr
}
func (m *mockRouterSvc) UnbindDevice(ctx context.Context, mac string) error { return nil }
func (m *mockRouterSvc) ListDNSServers(ctx context.Context) ([]router.DNSServer, error) {
	return nil, nil
}
func (m *mockRouterSvc) AddDNSServer(ctx context.Context, s router.DNSServer) error { return nil }
func (m *mockRouterSvc) UpdateDNSServer(ctx context.Context, tag string, s router.DNSServer) error {
	return nil
}
func (m *mockRouterSvc) SetDNSServerDetour(ctx context.Context, tag, detour string) error {
	return nil
}
func (m *mockRouterSvc) DeleteDNSServer(ctx context.Context, tag string, force bool) error {
	return nil
}
func (m *mockRouterSvc) MoveDNSServer(ctx context.Context, from, to int, expected *router.DNSServer) error {
	return nil
}
func (m *mockRouterSvc) ListDNSRules(ctx context.Context) ([]router.DNSRule, error) { return nil, nil }
func (m *mockRouterSvc) AddDNSRule(ctx context.Context, r router.DNSRule) error {
	return m.dnsRuleErr
}
func (m *mockRouterSvc) UpdateDNSRule(ctx context.Context, index int, r router.DNSRule, expected *router.DNSRule) error {
	return m.dnsRuleErr
}
func (m *mockRouterSvc) DeleteDNSRule(ctx context.Context, index int, expected *router.DNSRule) error {
	return nil
}
func (m *mockRouterSvc) MoveDNSRule(ctx context.Context, from, to int, expected *router.DNSRule) error {
	return nil
}
func (m *mockRouterSvc) GetDNSGlobals(ctx context.Context) (string, string, string, error) {
	return "", "", "", nil
}
func (m *mockRouterSvc) SetDNSGlobals(ctx context.Context, final, strategy, timeout string) error {
	return nil
}
func (m *mockRouterSvc) GetDNSChainPreset(ctx context.Context) (storage.DNSChainPresetState, error) {
	return storage.DNSChainPresetState{}, nil
}
func (m *mockRouterSvc) SetDNSChainPreset(ctx context.Context, st storage.DNSChainPresetState) error {
	return nil
}
func (m *mockRouterSvc) Inspect(ctx context.Context, input router.InspectInput) (router.InspectResult, error) {
	return router.InspectResult{Input: input.Domain, InputType: "domain", Destination: "direct", MatchedRule: -1, Matches: []router.RuleMatchResult{}, Final: "direct"}, nil
}
func (m *mockRouterSvc) InspectDNS(ctx context.Context, input router.InspectDNSInput) (router.InspectDNSResult, error) {
	return router.InspectDNSResult{
		Input: input.Domain, InputType: "domain", MatchedRule: -1,
		Server: "fakeip", Classification: "fakeip", Pool: "198.18.0.0/15",
		Matches: []router.DNSRuleMatchResult{}, Final: "fakeip",
	}, nil
}
func (m *mockRouterSvc) MatchRuleSets(ctx context.Context, input string, tags []string) ([]router.RuleSetMatchResult, error) {
	m.ruleSetMatchInput = input
	m.ruleSetMatchTags = append([]string(nil), tags...)
	return m.ruleSetMatchResults, m.ruleSetMatchErr
}
func (m *mockRouterSvc) InspectStream(ctx context.Context, input router.InspectInput) (<-chan router.InspectStreamEvent, error) {
	ch := make(chan router.InspectStreamEvent, 1)
	ch <- router.InspectStreamEvent{
		Type: "result",
		Result: &router.InspectResult{
			Input: input.Domain, InputType: "domain", Destination: "direct", MatchedRule: -1, Matches: []router.RuleMatchResult{}, Final: "direct",
		},
	}
	close(ch)
	return ch, nil
}

func (m *mockRouterSvc) StagingStatus(_ context.Context) router.StagingStatus {
	return m.stagingStatus
}

func (m *mockRouterSvc) ApplyStaging(_ context.Context) (orchestrator.ValidationResult, error) {
	m.applyCalls++
	return m.applyRes, m.applyErr
}

func (m *mockRouterSvc) DiscardStaging(_ context.Context) error {
	m.discardCalls++
	return m.discardErr
}

func newMockRouterHandler(svc *mockRouterSvc) *SingboxRouterHandler {
	return &SingboxRouterHandler{svc: svc}
}

type fakeDPRefs struct{ ref bool }

func (f fakeDPRefs) HasSelectorReference(_ string) bool { return f.ref }

func TestRouterDeleteOutbound_ReferencedByProxy_Returns409(t *testing.T) {
	svc := &mockRouterSvc{}
	h := newMockRouterHandler(svc)
	h.SetOutboundRefCheckers(fakeDPRefs{ref: true}, nil, nil)

	body := strings.NewReader(`{"tag":"grp-eu","force":true}`)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/outbounds/delete", body)
	rr := httptest.NewRecorder()
	h.DeleteOutbound(rr, req)

	if rr.Code != http.StatusConflict {
		t.Fatalf("want 409, got %d (body: %s)", rr.Code, rr.Body.String())
	}
}

func TestRouterPutSettings_QoSClassesInvalid_Returns400(t *testing.T) {
	svc := &mockRouterSvc{updateSettingsErr: fmt.Errorf("%w: qosClasses[0]: DSCP должен быть 0-63 (получено 99)", router.ErrQoSClassesInvalid)}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPut, "/api/singbox/router/settings",
		strings.NewReader(`{"qosClasses":[{"dscp":99,"outbound":"vpn","enabled":true}]}`))
	rr := httptest.NewRecorder()
	h.PutSettings(rr, req)
	if rr.Code != http.StatusBadRequest {
		t.Fatalf("want 400, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	if !strings.Contains(rr.Body.String(), "QOS_CLASSES_INVALID") {
		t.Errorf("want code QOS_CLASSES_INVALID in body: %s", rr.Body.String())
	}
	if !strings.Contains(rr.Body.String(), "DSCP") {
		t.Errorf("want detailed DSCP message in body: %s", rr.Body.String())
	}
}

// IPv6-подсети в исключениях при неработающем перехвате IPv6 — 400 со своим
// кодом и текстом, называющим подсеть: интерфейс показывает его как есть.
func TestRouterPutSettings_IPv6BypassInactive_Returns400(t *testing.T) {
	svc := &mockRouterSvc{updateSettingsErr: fmt.Errorf("%w: 2001:db8::/48", router.ErrIPv6BypassInactive)}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPut, "/api/singbox/router/settings",
		strings.NewReader(`{"wanAutoDetect":true,"bypassExtraSubnets":"2001:db8::/48"}`))
	rr := httptest.NewRecorder()
	h.PutSettings(rr, req)
	if rr.Code != http.StatusBadRequest {
		t.Fatalf("want 400, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	for _, want := range []string{"IPV6_BYPASS_INACTIVE", "2001:db8::/48"} {
		if !strings.Contains(rr.Body.String(), want) {
			t.Errorf("want %q in body: %s", want, rr.Body.String())
		}
	}
}

func TestRouterPutSettings_RoundTripsQoSClasses(t *testing.T) {
	svc := &mockRouterSvc{}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/settings",
		strings.NewReader(`{"enabled":true,"wanAutoDetect":true,"qosClasses":[{"dscp":46,"name":"VoIP","outbound":"vpn-a","enabled":true}]}`))
	rr := httptest.NewRecorder()
	h.PutSettings(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	if len(svc.settings.QoSClasses) != 1 {
		t.Fatalf("qosClasses not decoded: %+v", svc.settings)
	}
	got := svc.settings.QoSClasses[0]
	if got.DSCP != 46 || got.Name != "VoIP" || got.Outbound != "vpn-a" || !got.Enabled {
		t.Errorf("qos class round-trip mismatch: %+v", got)
	}
}

// PUT settings декодируется прямо в storage.SingboxRouterSettings (маппинга
// DTO нет — DTO существует только как swagger-зеркало), поэтому регресс имён
// json-тегов ловится только сквозным PUT→GET.
func TestRouterPutSettings_RoundTripsPolicyTunSourcePreserve(t *testing.T) {
	svc := &mockRouterSvc{}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPut, "/api/singbox/router/settings",
		strings.NewReader(`{"enabled":true,"wanAutoDetect":true,"routingMode":"policy-tun",`+
			`"policyTunSourcePreserve":true,"policyTunNatSegments":["Home","Guest"]}`))
	rr := httptest.NewRecorder()
	h.PutSettings(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("PUT: want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	if !svc.settings.PolicyTunSourcePreserve {
		t.Errorf("policyTunSourcePreserve not decoded: %+v", svc.settings)
	}
	if got := svc.settings.PolicyTunNATSegments; len(got) != 2 || got[0] != "Home" || got[1] != "Guest" {
		t.Errorf("policyTunNatSegments round-trip mismatch: %+v", got)
	}

	getRR := httptest.NewRecorder()
	h.GetSettings(getRR, httptest.NewRequest(http.MethodGet, "/api/singbox/router/settings", nil))
	if getRR.Code != http.StatusOK {
		t.Fatalf("GET: want 200, got %d (body: %s)", getRR.Code, getRR.Body.String())
	}
	body := getRR.Body.String()
	for _, want := range []string{`"policyTunSourcePreserve":true`, `"policyTunNatSegments":["Home","Guest"]`} {
		if !strings.Contains(body, want) {
			t.Errorf("GET body missing %s: %s", want, body)
		}
	}
}

func TestRouterSwitchMode_CallsService(t *testing.T) {
	svc := &mockRouterSvc{}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/mode",
		strings.NewReader(`{"mode":"fakeip-tun"}`))
	rr := httptest.NewRecorder()
	h.SwitchMode(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	deadline := time.Now().Add(10 * time.Second)
	for time.Now().Before(deadline) {
		if svc.switchedTarget() == "fakeip-tun" {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	if got := svc.switchedTarget(); got != "fakeip-tun" {
		t.Errorf("svc.SwitchRoutingMode target = %q want fakeip-tun", got)
	}
}

func TestRouterSwitchMode_PolicyTun(t *testing.T) {
	svc := &mockRouterSvc{}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/mode",
		strings.NewReader(`{"mode":"policy-tun"}`))
	rr := httptest.NewRecorder()
	h.SwitchMode(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	deadline := time.Now().Add(10 * time.Second)
	for time.Now().Before(deadline) {
		if svc.switchedTarget() == "policy-tun" {
			break
		}
		time.Sleep(10 * time.Millisecond)
	}
	if got := svc.switchedTarget(); got != "policy-tun" {
		t.Errorf("svc.SwitchRoutingMode target = %q want policy-tun", got)
	}
}

// Отказ при включённом AWGM Route виден в ответе, а не только в журнале:
// переход асинхронный, и «ok» оставлял бы пользователя ждать.
func TestRouterSwitchMode_RefusedWhileFircEnabled(t *testing.T) {
	svc := &mockRouterSvc{settings: storage.SingboxRouterSettings{RoutingEngine: "firc"}}
	h := newMockRouterHandler(svc)
	rr := httptest.NewRecorder()
	h.SwitchMode(rr, httptest.NewRequest(http.MethodPost, "/api/singbox/router/mode", strings.NewReader(`{"mode":"tproxy"}`)))
	if rr.Code != http.StatusConflict || !strings.Contains(rr.Body.String(), "FIRC_ACTIVE") {
		t.Fatalf("want 409 FIRC_ACTIVE, got %d %s", rr.Code, rr.Body.String())
	}
	if got := svc.switchedTarget(); got != "" {
		t.Fatalf("переход запущен: %q", got)
	}
}

func TestRouterSwitchMode_BadMode_Returns400(t *testing.T) {
	svc := &mockRouterSvc{}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/mode",
		strings.NewReader(`{"mode":"bogus"}`))
	rr := httptest.NewRecorder()
	h.SwitchMode(rr, req)
	if rr.Code != http.StatusBadRequest {
		t.Errorf("want 400, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	if got := svc.switchedTarget(); got != "" {
		t.Errorf("service should not be called for bad mode, got target=%q", got)
	}
}

func TestRouterSwitchMode_MethodNotAllowed(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/mode", nil)
	rr := httptest.NewRecorder()
	h.SwitchMode(rr, req)
	if rr.Code != http.StatusMethodNotAllowed {
		t.Errorf("want 405, got %d", rr.Code)
	}
}

func TestRouterBindDevice_DelegatesToService(t *testing.T) {
	svc := &mockRouterSvc{}
	h := newMockRouterHandler(svc)
	body := strings.NewReader(`{"mac":"aa:bb:cc:dd:ee:ff","policyName":"Policy0"}`)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/policy-devices/bind", body)
	rr := httptest.NewRecorder()
	h.BindDevice(rr, req)
	if rr.Code != http.StatusOK {
		t.Errorf("want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	if svc.bindMAC != "aa:bb:cc:dd:ee:ff" {
		t.Errorf("bind MAC wrong: got %q", svc.bindMAC)
	}
	if svc.bindPolicy != "Policy0" {
		t.Errorf("bind policy wrong: got %q", svc.bindPolicy)
	}
}

func TestRouterListPolicies_Returns200(t *testing.T) {
	svc := &mockRouterSvc{policies: []router.PolicyInfo{{Name: "Policy0"}, {Name: "Policy7"}}}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/policies", nil)
	rr := httptest.NewRecorder()
	h.PoliciesCollection(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	var got struct {
		Data []struct {
			Name string `json:"name"`
		} `json:"data"`
	}
	if err := json.Unmarshal(rr.Body.Bytes(), &got); err != nil {
		t.Fatal(err)
	}
	if len(got.Data) != 2 || got.Data[0].Name != "Policy0" || got.Data[1].Name != "Policy7" {
		t.Fatalf("wrong data: %#v", got.Data)
	}
}

func TestRouterListPolicyDevices_MissingName_Returns400(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/policy-devices", nil)
	rr := httptest.NewRecorder()
	h.ListPolicyDevices(rr, req)
	if rr.Code != http.StatusBadRequest {
		t.Errorf("want 400, got %d (body: %s)", rr.Code, rr.Body.String())
	}
}

// unmarshalStagingStatus unwraps the {success:true, data:{...}} envelope
// and returns the inner RouterStagingStatusResponse.
func unmarshalStagingStatus(t *testing.T, body []byte) RouterStagingStatusResponse {
	t.Helper()
	var env struct {
		Data RouterStagingStatusResponse `json:"data"`
	}
	if err := json.Unmarshal(body, &env); err != nil {
		t.Fatalf("unmarshal staging status: %v (body: %s)", err, body)
	}
	return env.Data
}

func TestGetStaging_NoDraft(t *testing.T) {
	svc := &mockRouterSvc{}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/staging", nil)
	rr := httptest.NewRecorder()
	h.GetStaging(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("status: got %d, body=%s", rr.Code, rr.Body)
	}
	got := unmarshalStagingStatus(t, rr.Body.Bytes())
	if got.HasDraft {
		t.Errorf("HasDraft true on fresh setup")
	}
	if got.DraftedAt != nil {
		t.Errorf("DraftedAt should be nil")
	}
}

func TestGetStaging_WithDraft(t *testing.T) {
	at := time.Date(2026, 5, 11, 16, 32, 0, 0, time.UTC)
	svc := &mockRouterSvc{stagingStatus: router.StagingStatus{HasDraft: true, DraftedAt: at}}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/staging", nil)
	rr := httptest.NewRecorder()
	h.GetStaging(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("status: %d body=%s", rr.Code, rr.Body)
	}
	got := unmarshalStagingStatus(t, rr.Body.Bytes())
	if !got.HasDraft {
		t.Error("HasDraft false")
	}
	if got.DraftedAt == nil || !got.DraftedAt.Equal(at) {
		t.Errorf("DraftedAt: got %v want %v", got.DraftedAt, at)
	}
}

func TestPostStagingApply_200(t *testing.T) {
	svc := &mockRouterSvc{}
	h := newMockRouterHandler(svc)
	rr := perform(h.PostStagingApply, http.MethodPost, "/api/singbox/router/staging/apply", "")
	if rr.Code != 200 || svc.applyCalls != 1 {
		t.Fatalf("code=%d applyCalls=%d body=%s", rr.Code, svc.applyCalls, rr.Body)
	}
	if decodeJSONBody(t, rr)["data"].(map[string]any)["ok"] != true {
		t.Fatalf("тело: %s", rr.Body)
	}
}

func TestPostStagingApply_409OnNoDraft(t *testing.T) {
	svc := &mockRouterSvc{applyErr: orchestrator.ErrNoDraft}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/staging/apply", nil)
	rr := httptest.NewRecorder()
	h.PostStagingApply(rr, req)
	if rr.Code != http.StatusConflict {
		t.Errorf("status: %d body=%s", rr.Code, rr.Body)
	}
}

func TestPostStagingApply_422OnValidation(t *testing.T) {
	svc := &mockRouterSvc{
		applyRes: orchestrator.ValidationResult{Errors: []orchestrator.ValidationError{
			{Slot: orchestrator.SlotRouter, Kind: "unknown-outbound", Tag: "ghost", InRule: "route.final", Message: "no slot declares this outbound tag"},
		}},
	}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/staging/apply", nil)
	rr := httptest.NewRecorder()
	h.PostStagingApply(rr, req)
	if rr.Code != http.StatusUnprocessableEntity {
		t.Fatalf("status: %d body=%s", rr.Code, rr.Body)
	}
	var got RouterStagingValidationError
	if err := json.Unmarshal(rr.Body.Bytes(), &got); err != nil {
		t.Fatal(err)
	}
	if got.Validation == nil || len(got.Validation.Errors) != 1 {
		t.Errorf("validation errors missing: %#v", got)
	}
	if got.Validation.Errors[0].Tag != "ghost" {
		t.Errorf("wrong tag: %#v", got.Validation.Errors[0])
	}
}

func TestPostStagingApply_422OnSbCheck(t *testing.T) {
	svc := &mockRouterSvc{applyErr: errors.New("\x1b[31mFATAL\x1b[0m sing-box check failed: bad rule")}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/staging/apply", nil)
	rr := httptest.NewRecorder()
	h.PostStagingApply(rr, req)
	if rr.Code != http.StatusUnprocessableEntity {
		t.Fatalf("status: %d", rr.Code)
	}
	var got RouterStagingValidationError
	if err := json.Unmarshal(rr.Body.Bytes(), &got); err != nil {
		t.Fatal(err)
	}
	if got.SbCheck == "" {
		t.Error("SbCheck empty")
	}
	if strings.Contains(got.SbCheck, "\x1b") {
		t.Errorf("ANSI not stripped: %q", got.SbCheck)
	}
}

func TestPostStagingDiscard_200(t *testing.T) {
	svc := &mockRouterSvc{}
	h := newMockRouterHandler(svc)
	rr := perform(h.PostStagingDiscard, http.MethodPost, "/api/singbox/router/staging/discard", "")
	if rr.Code != 200 || svc.discardCalls != 1 {
		t.Fatalf("code=%d discardCalls=%d body=%s", rr.Code, svc.discardCalls, rr.Body)
	}
}

func TestPostStagingDiscard_500OnServiceError(t *testing.T) {
	svc := &mockRouterSvc{discardErr: errors.New("io")}
	rr := perform(newMockRouterHandler(svc).PostStagingDiscard, http.MethodPost, "/api/singbox/router/staging/discard", "")
	if rr.Code != 500 {
		t.Fatalf("отказ службы → 500, got %d", rr.Code)
	}
}

func TestGetStaging_405OnWrongMethod(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/staging", nil)
	rr := httptest.NewRecorder()
	h.GetStaging(rr, req)
	if rr.Code != http.StatusMethodNotAllowed {
		t.Errorf("status: got %d, want 405", rr.Code)
	}
}

func TestPostStagingApply_405OnWrongMethod(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/staging/apply", nil)
	rr := httptest.NewRecorder()
	h.PostStagingApply(rr, req)
	if rr.Code != http.StatusMethodNotAllowed {
		t.Errorf("status: got %d, want 405", rr.Code)
	}
}

func TestPostStagingDiscard_405OnWrongMethod(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/staging/discard", nil)
	rr := httptest.NewRecorder()
	h.PostStagingDiscard(rr, req)
	if rr.Code != http.StatusMethodNotAllowed {
		t.Errorf("status: got %d, want 405", rr.Code)
	}
}

// newTestRouterHandlerReal wires a real *router.ServiceImpl over a real
// *orchestrator.Orchestrator rooted at t.TempDir(). This gives the
// regression test a full file-system path to verify staging behaviour.
func newTestRouterHandlerReal(t *testing.T) (*SingboxRouterHandler, string) {
	t.Helper()
	dir := t.TempDir()
	orch := orchestrator.NewWithAppliedPath(dir, nil, filepath.Join(t.TempDir(), "singbox-applied.json"))
	t.Cleanup(orch.Close)
	if err := orch.Register(orchestrator.SlotMeta{Slot: orchestrator.SlotRouter, Filename: "20-router.json"}); err != nil {
		t.Fatal(err)
	}
	if err := orch.Bootstrap(); err != nil {
		t.Fatal(err)
	}
	if err := orch.SetEnabled(orchestrator.SlotRouter, true); err != nil {
		t.Fatal(err)
	}
	deps := router.Deps{
		Orch:           orch,
		WANIPCollector: &noopWANIPCollector{},
	}
	svc := router.NewService(deps)
	h := NewSingboxRouterHandler(svc, nil)
	return h, dir
}

// noopWANIPCollector is a test double that returns no WAN IPs. Wired
// into router.Deps so NewService doesn't fall back to the production
// collector (which shells out to /opt/sbin/ip — unavailable in tests).
type noopWANIPCollector struct{}

func (noopWANIPCollector) Collect(_ context.Context) ([]string, error) { return nil, nil }

func TestAddRule_RegressionStagesNotApplies(t *testing.T) {
	h, dir := newTestRouterHandlerReal(t)

	body := `{"action":"route","outbound":"direct","domain_suffix":["example.com"]}`
	req := httptest.NewRequest("POST", "/api/singbox/router/rules",
		strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	rr := httptest.NewRecorder()
	h.AddRule(rr, req)

	if rr.Code != http.StatusOK && rr.Code != http.StatusCreated {
		t.Fatalf("AddRule status: %d body=%s", rr.Code, rr.Body)
	}
	pendingPath := filepath.Join(dir, "pending", "20-router.json")
	if _, err := os.Stat(pendingPath); err != nil {
		t.Errorf("pending file missing: %v", err)
	}
	activePath := filepath.Join(dir, "20-router.json")
	if _, err := os.Stat(activePath); !os.IsNotExist(err) {
		t.Errorf("active file should not exist, got err=%v", err)
	}
}

// TestRouterBulkSetRuleOutbound_200 exercises the endpoint against a real
// ServiceImpl: seeds one route rule, bulk-sets its outbound, and verifies
// both the {"updated":1} response and that the rule was actually mutated.
func TestRouterBulkSetRuleOutbound_200(t *testing.T) {
	h, _ := newTestRouterHandlerReal(t)

	addBody := `{"action":"route","outbound":"old","domain_suffix":["example.com"]}`
	addReq := httptest.NewRequest(http.MethodPost, "/api/singbox/router/rules/add", strings.NewReader(addBody))
	addReq.Header.Set("Content-Type", "application/json")
	addRR := httptest.NewRecorder()
	h.AddRule(addRR, addReq)
	if addRR.Code != http.StatusOK {
		t.Fatalf("seed AddRule: want 200, got %d (body: %s)", addRR.Code, addRR.Body.String())
	}

	body := `{"indices":[0],"outbound":"direct"}`
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/rules/bulk-outbound", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	rr := httptest.NewRecorder()
	h.BulkSetRuleOutbound(rr, req)

	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	var env struct {
		Success bool `json:"success"`
		Data    struct {
			Updated int `json:"updated"`
		} `json:"data"`
	}
	if err := json.Unmarshal(rr.Body.Bytes(), &env); err != nil {
		t.Fatalf("unmarshal: %v (body: %s)", err, rr.Body.String())
	}
	if !env.Success || env.Data.Updated != 1 {
		t.Fatalf("want success=true updated=1, got %+v", env)
	}

	rules, err := h.svc.ListRules(context.Background())
	if err != nil {
		t.Fatalf("ListRules: %v", err)
	}
	if len(rules) != 1 || rules[0].Outbound != "direct" {
		t.Fatalf("rule outbound not updated: %+v", rules)
	}
}

// TestRouterBulkSetRuleOutbound_EmptyIndices_Returns400 verifies the service's
// empty-selection guard (ErrBulkEmptyIndices) maps to 400, not 500.
func TestRouterBulkSetRuleOutbound_EmptyIndices_Returns400(t *testing.T) {
	h, _ := newTestRouterHandlerReal(t)

	body := `{"indices":[],"outbound":"direct"}`
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/rules/bulk-outbound", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	rr := httptest.NewRecorder()
	h.BulkSetRuleOutbound(rr, req)

	if rr.Code != http.StatusBadRequest {
		t.Fatalf("want 400, got %d (body: %s)", rr.Code, rr.Body.String())
	}
}

// TestRouterBulkSetRuleOutbound_DuplicateIndex_Returns400 verifies the
// service's non-empty-but-invalid selection guard (ErrBulkInvalidSelection)
// maps to 400, not 500.
func TestRouterBulkSetRuleOutbound_DuplicateIndex_Returns400(t *testing.T) {
	h, _ := newTestRouterHandlerReal(t)

	addBody := `{"action":"route","outbound":"old","domain_suffix":["example.com"]}`
	addReq := httptest.NewRequest(http.MethodPost, "/api/singbox/router/rules/add", strings.NewReader(addBody))
	addReq.Header.Set("Content-Type", "application/json")
	addRR := httptest.NewRecorder()
	h.AddRule(addRR, addReq)
	if addRR.Code != http.StatusOK {
		t.Fatalf("seed AddRule: want 200, got %d (body: %s)", addRR.Code, addRR.Body.String())
	}

	body := `{"indices":[0,0],"outbound":"direct"}`
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/rules/bulk-outbound", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	rr := httptest.NewRecorder()
	h.BulkSetRuleOutbound(rr, req)

	if rr.Code != http.StatusBadRequest {
		t.Fatalf("want 400, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	var env struct {
		Code string `json:"code"`
	}
	if err := json.Unmarshal(rr.Body.Bytes(), &env); err != nil {
		t.Fatalf("unmarshal: %v (body: %s)", err, rr.Body.String())
	}
	if env.Code != "BULK_INVALID_SELECTION" {
		t.Fatalf("want code BULK_INVALID_SELECTION, got %q", env.Code)
	}
}

func TestRouterBulkSetRuleOutbound_MethodNotAllowed(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/rules/bulk-outbound", nil)
	rr := httptest.NewRecorder()
	h.BulkSetRuleOutbound(rr, req)
	if rr.Code != http.StatusMethodNotAllowed {
		t.Errorf("status: got %d, want 405", rr.Code)
	}
}

// TestRouterBulkSetRuleSetDetour_200 exercises the endpoint against a real
// ServiceImpl: seeds one remote ruleset, bulk-sets its detour, and verifies
// both the {"updated":1} response and that the ruleset was actually mutated.
func TestRouterBulkSetRuleSetDetour_200(t *testing.T) {
	h, _ := newTestRouterHandlerReal(t)

	addBody := `{"tag":"geosite-test","type":"remote","url":"https://cdn.example.com/geosite-test.srs","download_detour":"old"}`
	addReq := httptest.NewRequest(http.MethodPost, "/api/singbox/router/rulesets/add", strings.NewReader(addBody))
	addReq.Header.Set("Content-Type", "application/json")
	addRR := httptest.NewRecorder()
	h.AddRuleSet(addRR, addReq)
	if addRR.Code != http.StatusOK {
		t.Fatalf("seed AddRuleSet: want 200, got %d (body: %s)", addRR.Code, addRR.Body.String())
	}

	body := `{"tags":["geosite-test"],"downloadDetour":"direct"}`
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/rulesets/bulk-detour", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	rr := httptest.NewRecorder()
	h.BulkSetRuleSetDetour(rr, req)

	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	var env struct {
		Success bool `json:"success"`
		Data    struct {
			Updated int `json:"updated"`
		} `json:"data"`
	}
	if err := json.Unmarshal(rr.Body.Bytes(), &env); err != nil {
		t.Fatalf("unmarshal: %v (body: %s)", err, rr.Body.String())
	}
	if !env.Success || env.Data.Updated != 1 {
		t.Fatalf("want success=true updated=1, got %+v", env)
	}

	ruleSets, err := h.svc.ListRuleSets(context.Background())
	if err != nil {
		t.Fatalf("ListRuleSets: %v", err)
	}
	if len(ruleSets) != 1 || ruleSets[0].DownloadDetour != "direct" {
		t.Fatalf("ruleset detour not updated: %+v", ruleSets)
	}
}

// TestRouterBulkSetRuleSetDetour_EmptyTags_Returns400 verifies the service's
// empty-selection guard (ErrBulkEmptyTags) maps to 400, not 500.
func TestRouterBulkSetRuleSetDetour_EmptyTags_Returns400(t *testing.T) {
	h, _ := newTestRouterHandlerReal(t)

	body := `{"tags":[],"downloadDetour":"direct"}`
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/rulesets/bulk-detour", strings.NewReader(body))
	req.Header.Set("Content-Type", "application/json")
	rr := httptest.NewRecorder()
	h.BulkSetRuleSetDetour(rr, req)

	if rr.Code != http.StatusBadRequest {
		t.Fatalf("want 400, got %d (body: %s)", rr.Code, rr.Body.String())
	}
}

func TestRouterBulkSetRuleSetDetour_MethodNotAllowed(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/rulesets/bulk-detour", nil)
	rr := httptest.NewRecorder()
	h.BulkSetRuleSetDetour(rr, req)
	if rr.Code != http.StatusMethodNotAllowed {
		t.Errorf("status: got %d, want 405", rr.Code)
	}
}

func TestInspectStream_InvalidPortNotNumber_Returns400(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/inspect/stream?domain=google.com&port=abc", nil)
	rr := httptest.NewRecorder()
	h.InspectStream(rr, req)
	if rr.Code != http.StatusBadRequest {
		t.Fatalf("want 400, got %d body=%s", rr.Code, rr.Body.String())
	}
}

func TestInspectStream_InvalidPortRange_Returns400(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/inspect/stream?domain=google.com&port=70000", nil)
	rr := httptest.NewRecorder()
	h.InspectStream(rr, req)
	if rr.Code != http.StatusBadRequest {
		t.Fatalf("want 400, got %d body=%s", rr.Code, rr.Body.String())
	}
}

func TestInspectStream_InvalidProtocol_Returns400(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/inspect/stream?domain=google.com&protocol=icmp", nil)
	rr := httptest.NewRecorder()
	h.InspectStream(rr, req)
	if rr.Code != http.StatusBadRequest {
		t.Fatalf("want 400, got %d body=%s", rr.Code, rr.Body.String())
	}
}

func TestInspectStream_ValidParams_Returns200SSE(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/inspect/stream?domain=google.com&port=443&protocol=tcp", nil)
	rr := httptest.NewRecorder()
	h.InspectStream(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d body=%s", rr.Code, rr.Body.String())
	}
	if got := rr.Header().Get("Content-Type"); !strings.Contains(got, "text/event-stream") {
		t.Fatalf("unexpected content-type: %q", got)
	}
}

func TestInspectPost_InvalidPortAndProtocol_Returns400(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	body := strings.NewReader(`{"domain":"google.com","port":70000,"protocol":"icmp"}`)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/inspect", body)
	rr := httptest.NewRecorder()
	h.Inspect(rr, req)
	if rr.Code != http.StatusBadRequest {
		b, _ := io.ReadAll(rr.Body)
		t.Fatalf("want 400, got %d body=%s", rr.Code, string(b))
	}
}

func TestAutolistTeardown_RunningSatellite_Returns409(t *testing.T) {
	svc := &mockRouterSvc{}
	h := newMockRouterHandler(svc)
	h.SetAutolistRunningProbe(func(*http.Request) bool { return true })
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/autolist/teardown", nil)
	rr := httptest.NewRecorder()
	h.TeardownAutolistObjects(rr, req)
	if rr.Code != http.StatusConflict {
		t.Fatalf("want 409, got %d body=%s", rr.Code, rr.Body.String())
	}
}

func TestAutolistTeardown_StoppedSatellite_Deletes(t *testing.T) {
	svc := &mockRouterSvc{}
	h := newMockRouterHandler(svc)
	h.SetAutolistRunningProbe(func(*http.Request) bool { return false })
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/autolist/teardown", nil)
	rr := httptest.NewRecorder()
	h.TeardownAutolistObjects(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d body=%s", rr.Code, rr.Body.String())
	}
}

func TestAutolistTeardown_ConflictError_MapsTo409(t *testing.T) {
	svc := &mockRouterSvc{teardownErr: fmt.Errorf("%w: outbound awgm-autolist-target referenced", router.ErrOutboundReferenced)}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/autolist/teardown", nil)
	rr := httptest.NewRecorder()
	h.TeardownAutolistObjects(rr, req)
	if rr.Code != http.StatusBadRequest {
		t.Fatalf("want 400 (CONFLICT code envelope), got %d body=%s", rr.Code, rr.Body.String())
	}
}

func TestAutolistTeardown_RespondsBackupSaved(t *testing.T) {
	svc := &mockRouterSvc{teardownBackupSaved: false}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/autolist/teardown", nil)
	rr := httptest.NewRecorder()
	h.TeardownAutolistObjects(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d body=%s", rr.Code, rr.Body.String())
	}
	var env struct {
		Data struct {
			BackupSaved bool `json:"backupSaved"`
		} `json:"data"`
	}
	if err := json.Unmarshal(rr.Body.Bytes(), &env); err != nil {
		t.Fatalf("unmarshal: %v (body: %s)", err, rr.Body.String())
	}
	if env.Data.BackupSaved {
		t.Error("backupSaved=false должен доехать до фронта без изменений")
	}
}

func TestAutolistRestore_BackupNotFound_MapsTo404(t *testing.T) {
	svc := &mockRouterSvc{restoreErr: router.ErrAutolistBackupNotFound}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/autolist/restore", nil)
	rr := httptest.NewRecorder()
	h.RestoreAutolistObjects(rr, req)
	if rr.Code != http.StatusNotFound {
		t.Fatalf("want 404, got %d body=%s", rr.Code, rr.Body.String())
	}
}

func TestAutolistRestore_ObjectsExist_MapsTo409(t *testing.T) {
	svc := &mockRouterSvc{restoreErr: router.ErrAutolistBackupExists}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/autolist/restore", nil)
	rr := httptest.NewRecorder()
	h.RestoreAutolistObjects(rr, req)
	if rr.Code != http.StatusConflict {
		t.Fatalf("want 409, got %d body=%s", rr.Code, rr.Body.String())
	}
}

func TestAutolistRestore_RunningSatellite_Returns409(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	h.SetAutolistRunningProbe(func(*http.Request) bool { return true })
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/autolist/restore", nil)
	rr := httptest.NewRecorder()
	h.RestoreAutolistObjects(rr, req)
	if rr.Code != http.StatusConflict {
		t.Fatalf("want 409, got %d body=%s", rr.Code, rr.Body.String())
	}
}

func TestAutolistRestore_Success_Returns200(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/autolist/restore", nil)
	rr := httptest.NewRecorder()
	h.RestoreAutolistObjects(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d body=%s", rr.Code, rr.Body.String())
	}
}

func TestAutolistBackupGET_ReturnsInfo(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{backupExists: true, backupCapturedAt: time.Now()})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/autolist/backup", nil)
	rr := httptest.NewRecorder()
	h.GetAutolistBackup(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d body=%s", rr.Code, rr.Body.String())
	}
	var env struct {
		Data struct {
			Exists bool `json:"exists"`
		} `json:"data"`
	}
	if err := json.Unmarshal(rr.Body.Bytes(), &env); err != nil {
		t.Fatalf("unmarshal: %v (body: %s)", err, rr.Body.String())
	}
	if !env.Data.Exists {
		t.Error("exists=true должен доехать до фронта")
	}
}

func TestAutolistBackupGET_Absent_Returns404(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/autolist/backup", nil)
	rr := httptest.NewRecorder()
	h.GetAutolistBackup(rr, req)
	if rr.Code != http.StatusNotFound {
		t.Fatalf("want 404, got %d body=%s", rr.Code, rr.Body.String())
	}
}

func TestAutolistBackupDELETE_Returns200(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodDelete, "/api/singbox/router/autolist/backup", nil)
	rr := httptest.NewRecorder()
	h.DeleteAutolistBackup(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d body=%s", rr.Code, rr.Body.String())
	}
}

func TestListBindableInterfaces_Returns200WithData(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/bindable-interfaces", nil)
	rr := httptest.NewRecorder()
	h.ListBindableInterfaces(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	var env struct {
		Data []struct {
			Name string `json:"name"`
		} `json:"data"`
	}
	if err := json.Unmarshal(rr.Body.Bytes(), &env); err != nil {
		t.Fatalf("unmarshal: %v (body: %s)", err, rr.Body.String())
	}
	if len(env.Data) != 1 || env.Data[0].Name != "ipsec0" {
		t.Errorf("unexpected data: %+v", env.Data)
	}
}

func TestPolicyTunNATPreview_Returns200WithSegments(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{natPreview: []router.NATSegmentInfo{
		{Name: "Home", Mode: "dynamic"},
		{Name: "Guest", Mode: "static", StaticWAN: "PPPoE0"},
	}})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/policy-tun/nat-preview", nil)
	rr := httptest.NewRecorder()
	h.PolicyTunNATPreview(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	var env struct {
		Data struct {
			Segments []struct {
				Name      string `json:"name"`
				Mode      string `json:"mode"`
				StaticWAN string `json:"staticWan"`
			} `json:"segments"`
		} `json:"data"`
	}
	if err := json.Unmarshal(rr.Body.Bytes(), &env); err != nil {
		t.Fatalf("unmarshal: %v (body: %s)", err, rr.Body.String())
	}
	segs := env.Data.Segments
	if len(segs) != 2 || segs[0].Name != "Home" || segs[0].Mode != "dynamic" ||
		segs[1].StaticWAN != "PPPoE0" {
		t.Errorf("unexpected segments: %+v", segs)
	}
}

// Пустой список обязан приезжать как [], а не null: фронт рисует по нему
// редактируемый предпоказ.
func TestPolicyTunNATPreview_EmptyIsArray(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/policy-tun/nat-preview", nil)
	rr := httptest.NewRecorder()
	h.PolicyTunNATPreview(rr, req)
	if !strings.Contains(rr.Body.String(), `"segments":[]`) {
		t.Errorf("empty preview must serialise as []: %s", rr.Body.String())
	}
}

func TestListBindableInterfaces_405OnWrongMethod(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/bindable-interfaces", nil)
	rr := httptest.NewRecorder()
	h.ListBindableInterfaces(rr, req)
	if rr.Code != http.StatusMethodNotAllowed {
		t.Errorf("want 405, got %d", rr.Code)
	}
}

func TestDatRuleSetURL_InvalidQuery_Returns400(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/rulesets/dat-url?kind=bad&tag=GOOGLE", nil)
	rr := httptest.NewRecorder()
	h.DatRuleSetURL(rr, req)
	if rr.Code != http.StatusBadRequest {
		t.Fatalf("want 400, got %d body=%s", rr.Code, rr.Body.String())
	}
}

func TestDatRuleSetURL_MultipleTags_ReturnsURLWithRepeatedTagParams(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/rulesets/dat-url?kind=geosite&tag=GOOGLE&tag=YOUTUBE", nil)
	rr := httptest.NewRecorder()
	h.DatRuleSetURL(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d body=%s", rr.Code, rr.Body.String())
	}
	if !strings.Contains(rr.Body.String(), "tag=GOOGLE") || !strings.Contains(rr.Body.String(), "tag=YOUTUBE") {
		t.Fatalf("response missing repeated tag params: %s", rr.Body.String())
	}
}

func TestDatRuleSetSRS_BadToken_Returns403(t *testing.T) {
	h := newMockRouterHandler(&mockRouterSvc{datFileErr: router.ErrDatRuleSetForbidden})
	req := httptest.NewRequest(http.MethodGet, "/api/singbox/router/rulesets/dat-srs?kind=geosite&tag=GOOGLE&token=bad", nil)
	rr := httptest.NewRecorder()
	h.DatRuleSetSRS(rr, req)
	if rr.Code != http.StatusForbidden {
		t.Fatalf("want 403, got %d body=%s", rr.Code, rr.Body.String())
	}
}

// DNS-preset errors map to two distinct codes: claiming the reserved awgm-dns-*
// tag namespace is a different fix for the caller than touching a managed rule.
func TestRouterAddDNSRule_ChainTagReserved_ReturnsOwnCode(t *testing.T) {
	svc := &mockRouterSvc{dnsRuleErr: router.ErrDNSChainTagReserved}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/dns/rules",
		strings.NewReader(`{"tag":"awgm-dns-mine","server":"dns-direct"}`))
	req.Header.Set("Content-Type", "application/json")
	rr := httptest.NewRecorder()
	h.AddDNSRule(rr, req)

	if rr.Code != http.StatusBadRequest {
		t.Fatalf("want 400, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	var env struct {
		Code string `json:"code"`
	}
	if err := json.Unmarshal(rr.Body.Bytes(), &env); err != nil {
		t.Fatalf("unmarshal: %v (body: %s)", err, rr.Body.String())
	}
	if env.Code != "DNS_TAG_RESERVED" {
		t.Fatalf("want code DNS_TAG_RESERVED, got %q", env.Code)
	}
}

func TestRouterUpdateDNSRule_Managed_ReturnsManagedCode(t *testing.T) {
	svc := &mockRouterSvc{dnsRuleErr: router.ErrDNSRuleManaged}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/dns/rules/update",
		strings.NewReader(`{"index":0,"rule":{"server":"dns-direct"}}`))
	req.Header.Set("Content-Type", "application/json")
	rr := httptest.NewRecorder()
	h.UpdateDNSRule(rr, req)

	if rr.Code != http.StatusBadRequest {
		t.Fatalf("want 400, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	var env struct {
		Code string `json:"code"`
	}
	if err := json.Unmarshal(rr.Body.Bytes(), &env); err != nil {
		t.Fatalf("unmarshal: %v (body: %s)", err, rr.Body.String())
	}
	if env.Code != "DNS_RULE_MANAGED" {
		t.Fatalf("want code DNS_RULE_MANAGED, got %q", env.Code)
	}
}

// Footgun Д2: после того как "" стало значимым («v6 выключен»), PUT без поля
// fakeipPool6 декодировался бы в Go zero "" и МОЛЧА выключал v6 (узор
// PR #757 с routingMode). Absent обязан сохранять текущее значение.
func TestRouterPutSettings_OmittedPool6KeepsStored(t *testing.T) {
	svc := &mockRouterSvc{settings: storage.SingboxRouterSettings{FakeIPPool6: "fc00::/18"}}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPut, "/api/singbox/router/settings",
		strings.NewReader(`{"enabled":true,"wanAutoDetect":true,"policyName":"awgm-router"}`))
	rr := httptest.NewRecorder()
	h.PutSettings(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	if svc.settings.FakeIPPool6 != "fc00::/18" {
		t.Errorf("fakeipPool6 = %q, want сохранённое \"fc00::/18\" (absent ≠ empty)", svc.settings.FakeIPPool6)
	}
}

// fakeipTunAddr4: PUT клиента, не знающего поля, не возвращает адрес tun к
// дефолту (конфликт с WAN) и не роняет правку при поднятом tun.
func TestRouterPutSettings_OmittedTunAddr4KeepsStored(t *testing.T) {
	svc := &mockRouterSvc{settings: storage.SingboxRouterSettings{FakeIPTunAddr4: "10.99.0.1/30"}}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPut, "/api/singbox/router/settings",
		strings.NewReader(`{"enabled":true,"wanAutoDetect":true,"fakeipPool6":"","interceptFamily":"ipv4_only"}`))
	rr := httptest.NewRecorder()
	h.PutSettings(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	if svc.settings.FakeIPTunAddr4 != "10.99.0.1/30" {
		t.Errorf("fakeipTunAddr4 = %q, want сохранённое \"10.99.0.1/30\" (absent ≠ empty)", svc.settings.FakeIPTunAddr4)
	}
}

// Обратное направление: явное "" доходит до сервиса как "" (осознанное
// выключение). На уровне handler'а это СТРАХОВКА (decode и сегодня отдаёт ""),
// краснота выключения целиком — сквозной тест роутера.
func TestRouterPutSettings_ExplicitEmptyPool6Passes(t *testing.T) {
	svc := &mockRouterSvc{settings: storage.SingboxRouterSettings{FakeIPPool6: "fc00::/18"}}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPut, "/api/singbox/router/settings",
		strings.NewReader(`{"enabled":true,"wanAutoDetect":true,"fakeipPool6":""}`))
	rr := httptest.NewRecorder()
	h.PutSettings(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	if svc.settings.FakeIPPool6 != "" {
		t.Errorf("fakeipPool6 = %q, want \"\" (подстановки быть не должно)", svc.settings.FakeIPPool6)
	}
}

// Тот же узор для interceptFamily: клиент, не знающий поля (старый фронтенд,
// скрипт), не должен своим PUT молча выключать перехват IPv6.
func TestRouterPutSettings_OmittedInterceptFamilyKeepsStored(t *testing.T) {
	svc := &mockRouterSvc{settings: storage.SingboxRouterSettings{InterceptFamily: "both"}}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPut, "/api/singbox/router/settings",
		strings.NewReader(`{"enabled":true,"wanAutoDetect":true,"policyName":"awgm-router"}`))
	rr := httptest.NewRecorder()
	h.PutSettings(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	if svc.settings.InterceptFamily != "both" {
		t.Errorf("interceptFamily = %q, want сохранённое \"both\" (absent ≠ empty)", svc.settings.InterceptFamily)
	}
}

// Присланное значение доходит до сервиса, и подстановка одного поля не
// затирает другое: fakeipPool6 прислан, interceptFamily — нет.
func TestRouterPutSettings_InterceptFamilyAndPool6Independent(t *testing.T) {
	svc := &mockRouterSvc{settings: storage.SingboxRouterSettings{InterceptFamily: "both", FakeIPPool6: "fc00::/18"}}
	h := newMockRouterHandler(svc)

	req := httptest.NewRequest(http.MethodPut, "/api/singbox/router/settings",
		strings.NewReader(`{"enabled":true,"wanAutoDetect":true,"fakeipPool6":""}`))
	rr := httptest.NewRecorder()
	h.PutSettings(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	if svc.settings.InterceptFamily != "both" || svc.settings.FakeIPPool6 != "" {
		t.Errorf("family=%q pool6=%q, want \"both\" и \"\"", svc.settings.InterceptFamily, svc.settings.FakeIPPool6)
	}

	req = httptest.NewRequest(http.MethodPut, "/api/singbox/router/settings",
		strings.NewReader(`{"enabled":true,"wanAutoDetect":true,"interceptFamily":"ipv6_only"}`))
	rr = httptest.NewRecorder()
	h.PutSettings(rr, req)
	if rr.Code != http.StatusOK {
		t.Fatalf("want 200, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	if svc.settings.InterceptFamily != "ipv6_only" {
		t.Errorf("interceptFamily = %q, want \"ipv6_only\"", svc.settings.InterceptFamily)
	}
}

// F434 (#941): отказ по небезопасному тегу inline-набора — ошибка ввода, а не
// сбой демона: 400 с кодом, который фронт покажет пользователю, вместо 500.
func TestRouterAddRuleSet_UnsafeTag_Returns400(t *testing.T) {
	svc := &mockRouterSvc{addRuleSetErr: fmt.Errorf("%w: %q: latin letters, digits", router.ErrRuleSetTagUnsafe, "\u041c\u043e\u0451")}
	h := newMockRouterHandler(svc)
	req := httptest.NewRequest(http.MethodPost, "/api/singbox/router/rulesets/add",
		strings.NewReader(`{"tag":"\u041c\u043e\u0451","type":"inline","rules":[{"domain_suffix":[".example.com"]}]}`))
	rr := httptest.NewRecorder()
	h.AddRuleSet(rr, req)
	if rr.Code != http.StatusBadRequest {
		t.Fatalf("want 400, got %d (body: %s)", rr.Code, rr.Body.String())
	}
	if !strings.Contains(rr.Body.String(), "RULE_SET_TAG_UNSAFE") {
		t.Errorf("want code RULE_SET_TAG_UNSAFE in body: %s", rr.Body.String())
	}
}

// F429: bind_interface вне каталога — ввод (400 BIND_NOT_SELECTABLE), а не
// 500 INTERNAL_ERROR; у слота fakeip свой handleErr, проверяются оба.
func TestHandleErr_BindNotSelectable400(t *testing.T) {
	err := fmt.Errorf("%w: %q", router.ErrBindNotSelectable, "eth9")
	for name, h := range map[string]func(http.ResponseWriter, string, error){
		"router": newMockRouterHandler(&mockRouterSvc{}).handleErr,
		"fakeip": newTestFakeIPConfigHandler(t).handleErr,
	} {
		rr := httptest.NewRecorder()
		h(rr, "add-outbound", err)
		if rr.Code != http.StatusBadRequest || !strings.Contains(rr.Body.String(), "BIND_NOT_SELECTABLE") {
			t.Errorf("%s: status=%d body=%s", name, rr.Code, rr.Body.String())
		}
	}
}

// D1: direct на интерфейс AWG-туннеля — ввод (400 BIND_AWG_IFACE): по коду
// форма показывает подсказку про «Выходы через AWG»; проверяются оба слота.
func TestHandleErr_BindAWGIface400(t *testing.T) {
	err := fmt.Errorf("%w: %q", router.ErrBindAWGIface, "nwg0")
	for name, h := range map[string]func(http.ResponseWriter, string, error){
		"router": newMockRouterHandler(&mockRouterSvc{}).handleErr,
		"fakeip": newTestFakeIPConfigHandler(t).handleErr,
	} {
		rr := httptest.NewRecorder()
		h(rr, "add-outbound", err)
		if rr.Code != http.StatusBadRequest || !strings.Contains(rr.Body.String(), "BIND_AWG_IFACE") {
			t.Errorf("%s: status=%d body=%s", name, rr.Code, rr.Body.String())
		}
	}
}

// Адрес отправителя DNS-сервера — ввод (400 DNS_BIND_ADDRESS_INVALID), а не
// 500; у слота fakeip свой handleErr, проверяются оба.
func TestHandleErr_DNSBindAddress400(t *testing.T) {
	err := fmt.Errorf("%w: 10.0.20.2 не назначен ни одному интерфейсу роутера", router.ErrDNSBindAddress)
	for name, h := range map[string]func(http.ResponseWriter, string, error){
		"router": newMockRouterHandler(&mockRouterSvc{}).handleErr,
		"fakeip": newTestFakeIPConfigHandler(t).handleErr,
	} {
		rr := httptest.NewRecorder()
		h(rr, "dns-server-add", err)
		if rr.Code != http.StatusBadRequest || !strings.Contains(rr.Body.String(), "DNS_BIND_ADDRESS_INVALID") {
			t.Errorf("%s: status=%d body=%s", name, rr.Code, rr.Body.String())
		}
	}
}

// Отвергнутая validateOutbound форма группы (тип, участники, direct в
// urltest) — ввод (400 OUTBOUND_INVALID), а не 500; проверяются оба слота.
func TestHandleErr_OutboundInvalid400(t *testing.T) {
	err := router.NewEmptyConfig().AddCompositeOutbound(router.Outbound{Tag: "lb", Type: "loadbalance", Outbounds: []string{"awg10"}})
	if !errors.Is(err, router.ErrOutboundInvalid) {
		t.Fatalf("AddCompositeOutbound err = %v, want ErrOutboundInvalid", err)
	}
	for name, h := range map[string]func(http.ResponseWriter, string, error){
		"router": newMockRouterHandler(&mockRouterSvc{}).handleErr,
		"fakeip": newTestFakeIPConfigHandler(t).handleErr,
	} {
		rr := httptest.NewRecorder()
		h(rr, "add-outbound", err)
		if rr.Code != http.StatusBadRequest || !strings.Contains(rr.Body.String(), "OUTBOUND_INVALID") {
			t.Errorf("%s: status=%d body=%s", name, rr.Code, rr.Body.String())
		}
	}
}
