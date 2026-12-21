package vlessserver

import "testing"

// Поле endpoints отсутствует — список не трогаем; endpoints: [] — XHTTP-точек
// больше нет, и public_domain (производный от них) не воскрешает удалённую.
func TestUpdateConfig_EndpointsAbsentVsEmpty(t *testing.T) {
	t.Setenv("AWGM_DISABLE_C_XHTTPD", "1")
	svc := New(t.TempDir(), nil)
	ep := EndpointConfig{ID: "ep-1", Enabled: true, PublicDomain: "vless.example.keenetic.pro"}
	if err := svc.UpdateConfig(Config{ListenPort: 9008, Endpoints: []EndpointConfig{ep}}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	absent := svc.GetConfig()
	absent.Endpoints = nil
	absent.PublicDomain = "other.example" // производное поле: при точках не правится
	if err := svc.UpdateConfig(absent); err != nil {
		t.Fatalf("absent: %v", err)
	}
	if got := svc.GetConfig(); len(got.Endpoints) != 1 || got.PublicDomain != ep.PublicDomain {
		t.Fatalf("absent endpoints must keep the list, got %d endpoints, domain %q", len(got.Endpoints), got.PublicDomain)
	}

	empty := svc.GetConfig()
	empty.Endpoints = []EndpointConfig{}
	if err := svc.UpdateConfig(empty); err != nil {
		t.Fatalf("empty: %v", err)
	}
	got := svc.GetConfig()
	if len(got.Endpoints) != 0 || got.PublicDomain != "" {
		t.Fatalf("endpoints: [] must delete all, got %d endpoints, domain %q", len(got.Endpoints), got.PublicDomain)
	}
	if syn := SynthesizeEndpoints(got); len(syn) != 0 {
		t.Fatalf("deleted endpoint re-synthesized: %+v", syn)
	}
}

// Клон конфига уходит во внутренние записи целиком (Reality, links): пустой
// список точек в памяти (старый конфиг) не должен стать «удалить все» и
// стереть public_domain.
func TestCloneConfig_EmptyEndpointsMeanAbsent(t *testing.T) {
	t.Setenv("AWGM_DISABLE_C_XHTTPD", "1")
	svc := New(t.TempDir(), nil)
	svc.mu.Lock()
	svc.config.Endpoints = []EndpointConfig{}
	svc.config.PublicDomain = "vless.example.keenetic.pro"
	clone := svc.cloneConfigLocked()
	svc.mu.Unlock()
	if clone.Endpoints != nil {
		t.Fatalf("empty endpoints cloned as non-nil: %#v", clone.Endpoints)
	}
	ResolveEndpoints(&clone, nil)
	if clone.PublicDomain != "vless.example.keenetic.pro" {
		t.Fatalf("public_domain wiped: %q", clone.PublicDomain)
	}
}
