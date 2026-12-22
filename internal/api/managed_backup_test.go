package api

import (
	"bytes"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"reflect"
	"slices"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/managed"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

func TestExport_MethodGuard(t *testing.T) {
	h := &ManagedServerBackupHandler{}
	req := httptest.NewRequest(http.MethodPost, "/api/managed/export", nil)
	w := httptest.NewRecorder()
	h.Export(w, req)
	if w.Code != http.StatusMethodNotAllowed {
		t.Errorf("status: got %d, want 405", w.Code)
	}
}

func TestImport_MethodGuard(t *testing.T) {
	h := &ManagedServerBackupHandler{}
	req := httptest.NewRequest(http.MethodGet, "/api/managed/import", nil)
	w := httptest.NewRecorder()
	h.Import(w, req)
	if w.Code != http.StatusMethodNotAllowed {
		t.Errorf("status: got %d, want 405", w.Code)
	}
}

func TestDrift_MethodGuard(t *testing.T) {
	h := &ManagedServerBackupHandler{}
	req := httptest.NewRequest(http.MethodPost, "/api/managed/drift", nil)
	w := httptest.NewRecorder()
	h.Drift(w, req)
	if w.Code != http.StatusMethodNotAllowed {
		t.Errorf("status: got %d, want 405", w.Code)
	}
}

func TestRestoreDrift_MethodGuard(t *testing.T) {
	h := &ManagedServerBackupHandler{}
	req := httptest.NewRequest(http.MethodGet, "/api/managed/restore-drift", nil)
	w := httptest.NewRecorder()
	h.RestoreDrift(w, req)
	if w.Code != http.StatusMethodNotAllowed {
		t.Errorf("status: got %d, want 405", w.Code)
	}
}

func TestImport_RequiresTypeAndVersion(t *testing.T) {
	h := &ManagedServerBackupHandler{svc: &managed.Service{}, bus: events.NewBus()}
	req := httptest.NewRequest(http.MethodPost, "/api/managed/import", bytes.NewBufferString(`{"managedServers":[],"options":{"allowRenumber":false}}`))
	w := httptest.NewRecorder()
	h.Import(w, req)
	if w.Code != http.StatusBadRequest {
		t.Fatalf("status: got %d, want 400", w.Code)
	}
}

func TestBackupDTO_RoundtripPreservesPeerSignature(t *testing.T) {
	src := storage.ManagedServer{
		InterfaceName: "Wireguard7",
		Address:       "10.7.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51827,
		PrivateKey:    "PRIV7=",
		Policy:        "none",
		Peers: []storage.ManagedPeer{{
			PublicKey: "P", TunnelIP: "10.7.0.2/32",
			I1: "I1", I2: "I2", I3: "I3", I4: "I4", I5: "I5", SignatureProfile: "stun",
		}},
		ASC: []byte(`{"jc":3}`),
	}
	dto := managedServerToBackupDTO(src)
	if dto.LegacyI1 != "" {
		t.Fatalf("new backups must not carry a server-level signature: %+v", dto)
	}
	got := backupDTOToManagedServer(dto)
	p, want := got.Peers[0], src.Peers[0]
	if p.I1 != want.I1 || p.I2 != want.I2 || p.I3 != want.I3 || p.I4 != want.I4 || p.I5 != want.I5 || p.SignatureProfile != want.SignatureProfile {
		t.Fatalf("peer signature mismatch after roundtrip: got=%+v", p)
	}
	if string(got.ASC) != string(src.ASC) {
		t.Fatalf("ASC mismatch after roundtrip: got=%s want=%s", string(got.ASC), string(src.ASC))
	}
}

// Бэкап до схемы 36 нёс одну сигнатуру на сервер — при импорте она
// достаётся пирам без своей, у сервера не остаётся.
func TestBackupDTO_OldServerSignatureGoesToPeers(t *testing.T) {
	dto := ManagedServerBackupDTO{
		InterfaceName: "Wireguard7",
		Address:       "10.7.0.1",
		Mask:          "255.255.255.0",
		ListenPort:    51827,
		Policy:        "none",
		LegacyI1:      "<b 0x0a>",
		LegacyI3:      "<t>",
		Peers: []ManagedPeerDTO{
			{PublicKey: "P1", TunnelIP: "10.7.0.2/32"},
			{PublicKey: "P2", TunnelIP: "10.7.0.3/32", I1: "<b 0xff>", SignatureProfile: "sip"},
		},
	}
	got := backupDTOToManagedServer(dto)
	if got.LegacyI1 != "" || got.LegacyI3 != "" {
		t.Fatalf("server signature must be cleared: %+v", got)
	}
	if got.Peers[0].I1 != "<b 0x0a>" || got.Peers[0].I3 != "<t>" || got.Peers[0].SignatureProfile != "" {
		t.Fatalf("peer without own signature must inherit: %+v", got.Peers[0])
	}
	if got.Peers[1].I1 != "<b 0xff>" || got.Peers[1].I3 != "" || got.Peers[1].SignatureProfile != "sip" {
		t.Fatalf("peer with own signature must keep it: %+v", got.Peers[1])
	}
}

func TestIsEmptyASC(t *testing.T) {
	cases := []struct {
		name string
		in   json.RawMessage
		want bool
	}{
		{name: "nil", in: nil, want: true},
		{name: "empty", in: []byte(""), want: true},
		{name: "spaces", in: []byte("   "), want: true},
		{name: "null", in: []byte("null"), want: true},
		{name: "empty object", in: []byte(`{}`), want: true},
		{name: "zero defaults", in: []byte(`{"jc":0,"jmin":0,"jmax":0,"s1":0,"s2":0,"h1":"","h2":"","h3":"","h4":""}`), want: false},
		{name: "partial invalid", in: []byte(`{"jc":0,"jmin":0,"jmax":0,"s1":0,"s2":0,"h1":"100","h2":"","h3":"","h4":""}`), want: true},
		{name: "invalid jmax<=jmin", in: []byte(`{"jc":3,"jmin":77,"jmax":77,"s1":18,"s2":29,"h1":"103994526","h2":"1201929360","h3":"2403636727","h4":"3602647725"}`), want: true},
		{name: "valid ASC", in: []byte(`{"jc":3,"jmin":77,"jmax":266,"s1":18,"s2":29,"h1":"103994526","h2":"1201929360","h3":"2403636727","h4":"3602647725"}`), want: false},
	}
	for _, tc := range cases {
		if got := isEmptyASC(tc.in); got != tc.want {
			t.Fatalf("%s: isEmptyASC(%q)=%v want %v", tc.name, string(tc.in), got, tc.want)
		}
	}
}

// После переноса ASC за пиров мерж отдаёт "failed" с уже добавленными пирами:
// они реально легли в NDMS и стор, значит страница серверов протухла и SSE
// обязан прилететь.
func TestHasActionableMutation(t *testing.T) {
	cases := []struct {
		name string
		in   managed.RestoreOutcome
		want bool
	}{
		{name: "created", in: managed.RestoreOutcome{Action: "created"}, want: true},
		{name: "merged", in: managed.RestoreOutcome{Action: "merged"}, want: true},
		{name: "renamed", in: managed.RestoreOutcome{Action: "renamed"}, want: true},
		{name: "conflict", in: managed.RestoreOutcome{Action: "conflict"}, want: false},
		{name: "failed без пиров", in: managed.RestoreOutcome{Action: "failed"}, want: false},
		{name: "failed с пирами", in: managed.RestoreOutcome{Action: "failed", AddedPeers: 1}, want: true},
	}
	for _, tc := range cases {
		if got := hasActionableMutation([]managed.RestoreOutcome{tc.in}); got != tc.want {
			t.Fatalf("%s: hasActionableMutation(%+v)=%v want %v", tc.name, tc.in, got, tc.want)
		}
	}
}

// Файл несёт сервер целиком: новое поле записи обязано попасть и в экспорт, и в
// импорт — либо быть названо здесь.
func TestBackupDTO_CarriesEveryField(t *testing.T) {
	src := storage.ManagedServer{
		InterfaceName: "Wireguard7", Description: "дом", Address: "10.7.0.1", Mask: "255.255.255.0", ListenPort: 51827,
		Endpoint: "vpn.example.com", DNS: "9.9.9.9", MTU: 1400, NATEnabled: true, NATMode: "internet-only",
		NATStaticWANs: []string{"PPPoE0", "Wireguard2"}, LANSegments: []string{"Bridge0"},
		PrivateKey: "PRIV=", Policy: "Policy0", ASC: json.RawMessage(`{"jc":3}`),
		Peers: []storage.ManagedPeer{{
			PublicKey: "P", PrivateKey: "PP", PresharedKey: "PSK", Description: "телефон", TunnelIP: "10.7.0.2/32", DNS: "1.1.1.1", Enabled: true,
			ClientAllowedIPs: "10.7.0.0/24", RemoteSubnets: []string{"192.168.77.0/24"},
			I1: "I1", I2: "I2", I3: "I3", I4: "I4", I5: "I5", SignatureProfile: "stun",
		}},
	}
	// Прежние поля записи: NATStaticWAN уходит списком, сигнатура — у пиров.
	legacy := []string{"NATStaticWAN", "LegacyI1", "LegacyI2", "LegacyI3", "LegacyI4", "LegacyI5"}
	for _, v := range []reflect.Value{reflect.ValueOf(src), reflect.ValueOf(src.Peers[0])} {
		for i := range v.NumField() {
			if name := v.Type().Field(i).Name; v.Field(i).IsZero() && !slices.Contains(legacy, name) {
				t.Errorf("%s.%s не проверяется", v.Type().Name(), name)
			}
		}
	}

	raw, err := json.Marshal(managedServerToBackupDTO(src))
	if err != nil {
		t.Fatal(err)
	}
	var dto ManagedServerBackupDTO
	if err := json.Unmarshal(raw, &dto); err != nil {
		t.Fatal(err)
	}
	if got := backupDTOToManagedServer(dto); !reflect.DeepEqual(got, src) {
		t.Errorf("после файла: %+v\nбыло: %+v", got, src)
	}

	src.NATStaticWAN, src.NATStaticWANs = "PPPoE0", nil
	if got := managedServerToBackupDTO(src).NATStaticWANs; !slices.Equal(got, []string{"PPPoE0"}) {
		t.Errorf("прежний одиночный выход: %v", got)
	}
}

// Файл без новых полей импортируется как раньше: режим NAT выводится из
// natEnabled при восстановлении.
func TestBackupDTO_OldFileWithoutNewFields(t *testing.T) {
	var dto ManagedServerBackupDTO
	if err := json.Unmarshal([]byte(`{"interfaceName":"Wireguard7","address":"10.7.0.1","mask":"255.255.255.0","listenPort":51827,"natEnabled":true,"policy":"none","peers":[{"publicKey":"P","tunnelIP":"10.7.0.2/32","enabled":true}]}`), &dto); err != nil {
		t.Fatal(err)
	}
	got := backupDTOToManagedServer(dto)
	if !got.NATEnabled || got.NATMode != "" || got.NATStaticWANs != nil || got.LANSegments != nil ||
		got.Peers[0].ClientAllowedIPs != "" || got.Peers[0].RemoteSubnets != nil {
		t.Errorf("%+v", got)
	}
}
