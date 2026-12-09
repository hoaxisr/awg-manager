package awgoutbounds

import (
	"errors"
	"testing"
)

func boolp(b bool) *bool { return &b }

func mustServer(t *testing.T, f fileShape, tag string) dnsServer {
	t.Helper()
	for _, s := range f.DNS.Servers {
		if s.Tag == tag {
			return s
		}
	}
	t.Fatalf("dns server %q нет: %+v", tag, f.DNS.Servers)
	return dnsServer{}
}

func TestFile_AddWithDNS(t *testing.T) {
	var f fileShape
	if err := f.add(Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)}, "10.8.0.1"); err != nil {
		t.Fatal(err)
	}
	o := f.Outbounds[0]
	if o.Type != "direct" || o.BindInterface != "nwg0" || o.DomainResolver == nil || o.DomainResolver.Server != "dns-nl" {
		t.Fatalf("outbound = %+v", o)
	}
	s := mustServer(t, f, "dns-nl")
	if s.Type != "udp" || s.Server != "10.8.0.1" || s.Detour != "nl" {
		t.Fatalf("server = %+v", s)
	}
}

func TestFile_AddWithoutDNS_NoServer(t *testing.T) {
	var f fileShape
	if err := f.add(Input{Tag: "nl", BindInterface: "nwg0"}, "10.8.0.1"); err != nil {
		t.Fatal(err)
	}
	if f.Outbounds[0].DomainResolver != nil || len(f.DNS.Servers) != 0 {
		t.Fatalf("флажок выключен, а DNS есть: %+v", f)
	}
}

func TestFile_AddFallbackResolver(t *testing.T) {
	var f fileShape
	if err := f.add(Input{Tag: "sys", BindInterface: "Wireguard0", DNSViaInterface: boolp(true)}, ""); err != nil {
		t.Fatal(err)
	}
	if s := mustServer(t, f, "dns-sys"); s.Server != fallbackResolver {
		t.Fatalf("server = %+v", s)
	}
}

func TestFile_AddConflict(t *testing.T) {
	var f fileShape
	_ = f.add(Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)}, "")
	if err := f.add(Input{Tag: "nl", BindInterface: "nwg1"}, ""); !errors.Is(err, ErrTagConflict) {
		t.Fatalf("дубль тега: %v", err)
	}
	if err := f.add(Input{Tag: "dns-nl", BindInterface: "nwg1"}, ""); !errors.Is(err, ErrTagConflict) {
		t.Fatalf("тег = чужой dns-сервер: %v", err)
	}
	if err := f.add(Input{Tag: "", BindInterface: "nwg1"}, ""); !errors.Is(err, ErrInvalid) {
		t.Fatalf("пустой тег: %v", err)
	}
}

func TestFile_RenameMovesDNS(t *testing.T) {
	var f fileShape
	_ = f.add(Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)}, "10.8.0.1")
	if err := f.update("nl", Input{Tag: "nl2", BindInterface: "nwg0"}, "10.8.0.1"); err != nil {
		t.Fatal(err)
	}
	if len(f.DNS.Servers) != 1 {
		t.Fatalf("servers = %+v", f.DNS.Servers)
	}
	s := mustServer(t, f, "dns-nl2")
	if s.Detour != "nl2" || f.Outbounds[0].DomainResolver.Server != "dns-nl2" {
		t.Fatalf("после переименования: %+v / %+v", f.Outbounds[0], s)
	}
}

// I3: смена интерфейса при включённом флажке переводит резолвер и detour.
func TestFile_RebindUpdatesResolver(t *testing.T) {
	var f fileShape
	_ = f.add(Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)}, "10.8.0.1")
	if err := f.update("nl", Input{Tag: "nl", BindInterface: "nwg1"}, "10.9.0.1"); err != nil {
		t.Fatal(err)
	}
	if f.Outbounds[0].BindInterface != "nwg1" {
		t.Fatalf("outbound = %+v", f.Outbounds[0])
	}
	if s := mustServer(t, f, "dns-nl"); s.Server != "10.9.0.1" || s.Detour != "nl" {
		t.Fatalf("резолвер старого туннеля: %+v", s)
	}
}

// dns_via_interface не прислан — состояние флажка сохраняется.
func TestFile_UpdateNilFlagKeeps(t *testing.T) {
	var f fileShape
	_ = f.add(Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)}, "10.8.0.1")
	if err := f.update("nl", Input{Tag: "nl", BindInterface: "nwg0"}, "10.8.0.1"); err != nil {
		t.Fatal(err)
	}
	if !f.Outbounds[0].dnsOn() || len(f.DNS.Servers) != 1 {
		t.Fatalf("флажок снят без запроса: %+v", f)
	}
	_ = f.add(Input{Tag: "de", BindInterface: "nwg1"}, "")
	if err := f.update("de", Input{Tag: "de", BindInterface: "nwg1"}, ""); err != nil {
		t.Fatal(err)
	}
	if f.Outbounds[1].dnsOn() || len(f.DNS.Servers) != 1 {
		t.Fatalf("флажок включён без запроса: %+v", f)
	}
}

func TestFile_UpdateTurnOffAndOn(t *testing.T) {
	var f fileShape
	_ = f.add(Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)}, "10.8.0.1")
	_ = f.update("nl", Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(false)}, "")
	if f.Outbounds[0].DomainResolver != nil || len(f.DNS.Servers) != 0 {
		t.Fatalf("выключение: %+v", f)
	}
	_ = f.update("nl", Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)}, "10.8.0.1")
	if s := mustServer(t, f, "dns-nl"); s.Server != "10.8.0.1" {
		t.Fatalf("включение: %+v", s)
	}
}

func TestFile_RemoveDropsDNS(t *testing.T) {
	var f fileShape
	_ = f.add(Input{Tag: "nl", BindInterface: "nwg0", DNSViaInterface: boolp(true)}, "")
	_ = f.add(Input{Tag: "de", BindInterface: "nwg1", DNSViaInterface: boolp(true)}, "")
	if err := f.remove("nl"); err != nil {
		t.Fatal(err)
	}
	if len(f.Outbounds) != 1 || f.Outbounds[0].Tag != "de" || len(f.DNS.Servers) != 1 || f.DNS.Servers[0].Tag != "dns-de" {
		t.Fatalf("после удаления: %+v", f)
	}
	if err := f.remove("nl"); !errors.Is(err, ErrNotFound) {
		t.Fatalf("повторное удаление: %v", err)
	}
}
