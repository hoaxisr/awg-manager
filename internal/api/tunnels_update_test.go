package api

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/tunnel"
	"github.com/hoaxisr/awg-manager/internal/tunnel/service"
	"github.com/hoaxisr/awg-manager/internal/tunnel/wan"
)

// TestMergeInterfaceWhitelist_AppliesAWGParamsFromRequest covers issue #131:
// the full edit form sends new AWG obfuscation parameters (Jc, Jmin, S1-S4,
// H1-H4, I1-I5, Qlen) and the user expects them to land in storage. Earlier
// the whitelist always preserved AWG params from existing, silently
// discarding every UI edit; the regression manifested as "save" being a
// no-op for a tunnel where the user wanted to clear or regenerate the I1
// signature packet.
func TestMergeInterfaceWhitelist_AppliesAWGParamsFromRequest(t *testing.T) {
	existing := &storage.AWGTunnel{
		Interface: storage.AWGInterface{
			Address:    "10.0.0.1",
			MTU:        1420,
			DNS:        "1.1.1.1",
			PrivateKey: "secret",
			AWGObfuscation: storage.AWGObfuscation{
				Qlen: 1000,
				Jc:   5, Jmin: 50, Jmax: 1000,
				S1: 100, S2: 200, S3: 300, S4: 400,
				H1: "h1val", H2: "h2val", H3: "h3val", H4: "h4val",
				I1: "i1val", I2: "i2val", I3: "i3val", I4: "i4val", I5: "i5val",
			},
		},
	}
	req := &storage.AWGTunnel{
		Interface: storage.AWGInterface{
			Address: "10.0.0.1",
			MTU:     1420,
			DNS:     "1.1.1.1",
			AWGObfuscation: storage.AWGObfuscation{
				Qlen: 2000,
				Jc:   7, Jmin: 60, Jmax: 1100,
				S1: 110, S2: 210, S3: 310, S4: 410,
				H1: "new-h1", H2: "new-h2", H3: "new-h3", H4: "new-h4",
				I1: "new-i1", I2: "new-i2", I3: "new-i3", I4: "new-i4", I5: "new-i5",
			},
		},
	}
	req.Interface = mergedInterface(existing.Interface, req.Interface)

	if req.Interface.Qlen != 2000 || req.Interface.Jc != 7 || req.Interface.Jmin != 60 ||
		req.Interface.Jmax != 1100 || req.Interface.S1 != 110 || req.Interface.S2 != 210 ||
		req.Interface.S3 != 310 || req.Interface.S4 != 410 {
		t.Fatalf("numeric AWG params not applied from req: %+v", req.Interface)
	}
	if req.Interface.H1 != "new-h1" || req.Interface.H2 != "new-h2" ||
		req.Interface.H3 != "new-h3" || req.Interface.H4 != "new-h4" {
		t.Fatalf("H1-H4 not applied from req: %+v", req.Interface)
	}
	if req.Interface.I1 != "new-i1" || req.Interface.I2 != "new-i2" ||
		req.Interface.I3 != "new-i3" || req.Interface.I4 != "new-i4" || req.Interface.I5 != "new-i5" {
		t.Fatalf("I1-I5 not applied from req: %+v", req.Interface)
	}
	// PrivateKey still preserves on empty (separate whitelist rule).
	if req.Interface.PrivateKey != "secret" {
		t.Fatalf("PrivateKey lost: got %q", req.Interface.PrivateKey)
	}
}

// TestMergeInterfaceWhitelist_AppliesAWG3ParamsFromRequest guards that the
// AWG 3.0 device params are part of the editable obfuscation block, so an edit
// applies them from the request. They ride along because the whitelist copies
// AWGObfuscation wholesale — this test locks that so a future field-by-field
// refactor can't silently drop them. Read (BuildTunnelResponse) returns the raw
// storage.Interface за вычетом PrivateKey (F56), так что персиста достаточно,
// чтобы поля доехали до UI.
func TestMergeInterfaceWhitelist_AppliesAWG3ParamsFromRequest(t *testing.T) {
	existing := &storage.AWGTunnel{
		Interface: storage.AWGInterface{
			Address: "10.0.0.1", MTU: 1420, PrivateKey: "secret",
			AWGObfuscation: storage.AWGObfuscation{
				H1: "1", H2: "2", H3: "3", H4: "4",
				HeaderProtectionKey: "oldkey", RekeyAfterTime: "60",
			},
		},
	}
	req := &storage.AWGTunnel{
		Interface: storage.AWGInterface{
			Address: "10.0.0.1", MTU: 1420,
			AWGObfuscation: storage.AWGObfuscation{
				H1: "1", H2: "2", H3: "3", H4: "4",
				HeaderProtectionKey:    "cGxhY2Vob2xkZXJrZXlwbGFjZWhvbGRlcmtleTEyMzQ=",
				ContentPaddingAddition: "16",
				RekeyAfterTime:         "120-150",
				RekeyTimeout:           "5",
				RejectAfterTime:        "180",
				KeepaliveTimeout:       "25",
				MaxHandshakeAttempts:   "5",
			},
		},
	}
	req.Interface = mergedInterface(existing.Interface, req.Interface)

	got := req.Interface.AWGObfuscation
	if got.HeaderProtectionKey != "cGxhY2Vob2xkZXJrZXlwbGFjZWhvbGRlcmtleTEyMzQ=" ||
		got.ContentPaddingAddition != "16" || got.RekeyAfterTime != "120-150" ||
		got.RekeyTimeout != "5" || got.RejectAfterTime != "180" ||
		got.KeepaliveTimeout != "25" || got.MaxHandshakeAttempts != "5" {
		t.Fatalf("awg3 params not applied from req: %+v", got)
	}
}

// TestMergeInterfaceWhitelist_ClearsAWGParamsFromRequest covers the
// "просто удалить i1" case from issue #131: the user explicitly empties
// signature packet fields in the edit form. The frontend sends i1=""
// (omitted via i1: undefined in buildUpdatePayload); the backend must
// honour that and persist the cleared value, not silently restore the
// previous one from existing.
func TestMergeInterfaceWhitelist_ClearsAWGParamsFromRequest(t *testing.T) {
	existing := &storage.AWGTunnel{
		Interface: storage.AWGInterface{
			Address: "10.0.0.1", MTU: 1420,
			AWGObfuscation: storage.AWGObfuscation{
				I1: "<r 2><b 0x8580...>", I2: "old-i2", I3: "old-i3",
			},
		},
	}
	req := &storage.AWGTunnel{
		Interface: storage.AWGInterface{
			Address: "10.0.0.1", MTU: 1420,
			// All I1-I5 omitted — JSON unmarshal leaves them empty.
		},
	}
	req.Interface = mergedInterface(existing.Interface, req.Interface)

	if req.Interface.I1 != "" || req.Interface.I2 != "" || req.Interface.I3 != "" {
		t.Fatalf("I1-I3 should be cleared, got %+v", req.Interface)
	}
}

// TestMergeInterfaceWhitelist_PartialNoAddress preserves the entire
// Interface when Address is empty (routing-page partial update).
func TestMergeInterfaceWhitelist_PartialNoAddress(t *testing.T) {
	existing := &storage.AWGTunnel{
		Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420, DNS: "1.1.1.1", AWGObfuscation: storage.AWGObfuscation{Qlen: 1000}},
	}
	req := &storage.AWGTunnel{
		Interface: storage.AWGInterface{}, // empty — partial update
	}
	req.Interface = mergedInterface(existing.Interface, req.Interface)

	if req.Interface.Address != "10.0.0.1" || req.Interface.MTU != 1420 || req.Interface.Qlen != 1000 {
		t.Fatalf("Interface not fully preserved: %+v", req.Interface)
	}
}

// TestMergeInterfaceWhitelist_NewPrivateKey allows replacing the
// PrivateKey when frontend explicitly sends a non-empty one (re-import
// or .conf replace flow).
func TestMergeInterfaceWhitelist_NewPrivateKey(t *testing.T) {
	existing := &storage.AWGTunnel{
		Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420, PrivateKey: "old"},
	}
	req := &storage.AWGTunnel{
		Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420, PrivateKey: "new"},
	}
	req.Interface = mergedInterface(existing.Interface, req.Interface)

	if req.Interface.PrivateKey != "new" {
		t.Fatalf("PrivateKey not replaced: got %q", req.Interface.PrivateKey)
	}
}

// TestMergeInterfaceWhitelist_DNSCleared accepts an explicit empty DNS
// (user wants to remove DNS servers from the .conf).
func TestMergeInterfaceWhitelist_DNSCleared(t *testing.T) {
	existing := &storage.AWGTunnel{
		Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420, DNS: "1.1.1.1"},
	}
	req := &storage.AWGTunnel{
		Interface: storage.AWGInterface{Address: "10.0.0.1", MTU: 1420, DNS: ""},
	}
	req.Interface = mergedInterface(existing.Interface, req.Interface)

	if req.Interface.DNS != "" {
		t.Fatalf("DNS not cleared: got %q", req.Interface.DNS)
	}
}

// TestMergePeerWhitelist_PreservesAllowedIPsOnPartial — when PublicKey
// is empty, the entire Peer preserves from existing.
func TestMergePeerWhitelist_PreservesAllowedIPsOnPartial(t *testing.T) {
	existing := &storage.AWGTunnel{
		Peer: storage.AWGPeer{
			PublicKey:           "pubkey",
			PresharedKey:        "psk",
			Endpoint:            "1.2.3.4:51820",
			AllowedIPs:          []string{"0.0.0.0/0", "::/0"},
			PersistentKeepalive: "25",
		},
	}
	req := &storage.AWGTunnel{
		Peer: storage.AWGPeer{}, // empty — partial update
	}
	req.Peer = mergedPeer(existing.Peer, req.Peer)

	if req.Peer.PublicKey != "pubkey" || req.Peer.PresharedKey != "psk" ||
		req.Peer.Endpoint != "1.2.3.4:51820" || req.Peer.PersistentKeepalive != "25" ||
		len(req.Peer.AllowedIPs) != 2 {
		t.Fatalf("Peer not fully preserved: %+v", req.Peer)
	}
}

// TestMergePeerWhitelist_AppliesAllFiveFields — when PublicKey is
// non-empty, all five whitelist fields apply from req.
func TestMergePeerWhitelist_AppliesAllFiveFields(t *testing.T) {
	existing := &storage.AWGTunnel{
		Peer: storage.AWGPeer{
			PublicKey:           "oldkey",
			PresharedKey:        "oldpsk",
			Endpoint:            "1.1.1.1:51820",
			AllowedIPs:          []string{"10.0.0.0/8"},
			PersistentKeepalive: "25",
		},
	}
	req := &storage.AWGTunnel{
		Peer: storage.AWGPeer{
			PublicKey:           "newkey",
			PresharedKey:        "newpsk",
			Endpoint:            "2.2.2.2:51820",
			AllowedIPs:          []string{"0.0.0.0/0"},
			PersistentKeepalive: "60",
		},
	}
	req.Peer = mergedPeer(existing.Peer, req.Peer)

	if req.Peer.PublicKey != "newkey" || req.Peer.PresharedKey != "newpsk" ||
		req.Peer.Endpoint != "2.2.2.2:51820" || req.Peer.PersistentKeepalive != "60" ||
		len(req.Peer.AllowedIPs) != 1 || req.Peer.AllowedIPs[0] != "0.0.0.0/0" {
		t.Fatalf("Peer fields not applied: %+v", req.Peer)
	}
}

// F70 ИНВЕРТИРОВАЛ этот тест. Раньше пустой PSK при непустом PublicKey ОЧИЩАЛ
// ключ, и это было намеренно («lets the user remove the preshared key»). Но с
// тех пор GET перестал отдавать PSK наружу, а три модалки эхом шлют весь
// объект туннеля обратно — то есть пустой PSK в теле теперь означает «модалка
// его просто не видела», а не «пользователь просит стереть».
//
// ОСОЗНАННАЯ ПОТЕРЯ (решение владельца): очистить PSK через API больше нельзя.
// Через UI её и не было никогда — редактор поля PSK не имеет, анализатор
// применяет optionalStrOrCurrent. Понадобится очистка — нужен явный контракт
// (компаньон-флаг по образцу DefaultRouteSet либо отдельная ручка).
func TestMergePeerWhitelist_EmptyPSKKeepsExisting(t *testing.T) {
	existing := &storage.AWGTunnel{
		Peer: storage.AWGPeer{PublicKey: "k", PresharedKey: "psk"},
	}
	req := &storage.AWGTunnel{
		Peer: storage.AWGPeer{PublicKey: "k", PresharedKey: ""},
	}
	req.Peer = mergedPeer(existing.Peer, req.Peer)

	if req.Peer.PresharedKey != "psk" {
		t.Fatalf("PSK = %q, want прежний: пустое эхо модалки не должно стирать ключ", req.Peer.PresharedKey)
	}
}

// stubTunnelSvc — минимальный TunnelService для тестов Update-хэндлера.
// Get возвращает ошибку: BuildTunnelResponse тогда отдаёт UPDATE_FAILED,
// но это ПОСЛЕ записи в стор — ассерты идут по стору, код ответа не важен.
// toggleCall — зафиксированный аргумент вызова SetEnabled/SetDefaultRoute:
// id туннеля и значение, с которым его позвали.
type toggleCall struct {
	id string
	v  bool
}

type stubTunnelSvc struct {
	updateFn func(ctx context.Context, oldStored, newStored *storage.AWGTunnel) error
	deleteFn func(ctx context.Context, tunnelID string) error
	stopFn   func(ctx context.Context, tunnelID string) error
	stateFn  func(tunnelID string) tunnel.StateInfo
	getFn    func(ctx context.Context, id string) (*service.TunnelWithStatus, error)
	importFn func(ctx context.Context, content, name, backend string) (*service.TunnelWithStatus, error)

	replaceCalls   int
	replaceErr     error
	replaceNames   []string
	startCalls     int
	startCtxErrs   []error
	unbounded      bool // Start или Restart пришёл без срока
	startErr       error
	restartCalls   int
	restartCtxErrs []error
	restartErr     error

	setEnabledCalls      []toggleCall
	setDefaultRouteCalls []toggleCall
	setEnabledErr        error
	setDefaultRouteErr   error
}

func (s *stubTunnelSvc) List(context.Context) ([]service.TunnelWithStatus, error) { return nil, nil }
func (s *stubTunnelSvc) Get(ctx context.Context, id string) (*service.TunnelWithStatus, error) {
	if s.getFn != nil {
		return s.getFn(ctx, id)
	}
	return nil, fmt.Errorf("stub")
}
func (s *stubTunnelSvc) Update(ctx context.Context, oldStored, newStored *storage.AWGTunnel) error {
	if s.updateFn != nil {
		return s.updateFn(ctx, oldStored, newStored)
	}
	return nil
}
func (s *stubTunnelSvc) Delete(ctx context.Context, tunnelID string) error {
	if s.deleteFn != nil {
		return s.deleteFn(ctx, tunnelID)
	}
	return nil
}
func (s *stubTunnelSvc) Start(ctx context.Context, _ string) error {
	s.startCalls++
	s.startCtxErrs = append(s.startCtxErrs, ctx.Err())
	s.noteLimit(ctx)
	return s.startErr
}
func (s *stubTunnelSvc) Stop(ctx context.Context, tunnelID string) error {
	if s.stopFn != nil {
		return s.stopFn(ctx, tunnelID)
	}
	return nil
}
func (s *stubTunnelSvc) Restart(ctx context.Context, _ string) error {
	s.restartCalls++
	s.restartCtxErrs = append(s.restartCtxErrs, ctx.Err())
	s.noteLimit(ctx)
	return s.restartErr
}
func (s *stubTunnelSvc) noteLimit(ctx context.Context) {
	if _, ok := ctx.Deadline(); !ok {
		s.unbounded = true
	}
}
func (s *stubTunnelSvc) CheckAddressConflicts(context.Context, string) []string { return nil }
func (s *stubTunnelSvc) GetState(_ context.Context, tunnelID string) tunnel.StateInfo {
	if s.stateFn != nil {
		return s.stateFn(tunnelID)
	}
	return tunnel.StateInfo{}
}
func (s *stubTunnelSvc) SetEnabled(ctx context.Context, id string, v bool) error {
	if err := ctx.Err(); err != nil {
		return err
	}
	s.setEnabledCalls = append(s.setEnabledCalls, toggleCall{id, v})
	return s.setEnabledErr
}
func (s *stubTunnelSvc) SetDefaultRoute(_ context.Context, id string, v bool) error {
	s.setDefaultRouteCalls = append(s.setDefaultRouteCalls, toggleCall{id, v})
	return s.setDefaultRouteErr
}
func (s *stubTunnelSvc) Import(ctx context.Context, content, name, backend string, _ service.ImportLink) (*service.TunnelWithStatus, error) {
	if s.importFn != nil {
		return s.importFn(ctx, content, name, backend)
	}
	return nil, fmt.Errorf("stub")
}
func (s *stubTunnelSvc) ReplaceConfig(_ context.Context, _, _, newName string) error {
	s.replaceCalls++
	s.replaceNames = append(s.replaceNames, newName)
	return s.replaceErr
}
func (s *stubTunnelSvc) SyncDescription(context.Context, string, string, string, string) {}

func (s *stubTunnelSvc) WANModel() *wan.Model         { return nil }
func (s *stubTunnelSvc) GetResolvedISP(string) string { return "" }

func newTunnelsUpdateHarness(t *testing.T, stub *stubTunnelSvc) (*TunnelsHandler, *storage.AWGTunnelStore) {
	t.Helper()
	dir := t.TempDir()
	store := storage.NewAWGTunnelStoreWithLockDir(dir, filepath.Join(dir, "locks"))
	// nil AppLogger безопасен — см. комментарий в settings_test.go.
	return NewTunnelsHandler(stub, store, nil), store
}

// RT12: частичный PATCH не имеет права выключить туннель.
//
// Фронт шлёт `Partial<AWGTunnel>` — тело без ключа `enabled`. В Go его
// отсутствие неотличимо от `false`, поэтому присваивание `t.Enabled =
// req.Enabled` в applyTunnelUpdate выключало бы туннель на КАЖДОМ
// переименовании. Инвентарь полей такое не ловит по построению: он краснеет
// на УДАЛЕНИИ присваивания, а здесь беда в его ПОЯВЛЕНИИ.
func TestTunnelUpdate_PartialPatchKeepsEnabled(t *testing.T) {
	h, store := newTunnelsUpdateHarness(t, &stubTunnelSvc{})
	if err := store.Create(&storage.AWGTunnel{
		ID: "awg10", Name: "прежнее", Enabled: true,
		Interface: storage.AWGInterface{Address: "10.0.0.2/32"},
		Peer:      storage.AWGPeer{Endpoint: "1.2.3.4:51820"},
	}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	// Тело без ключа enabled — ровно то, что шлёт карточка при переименовании.
	h.Update(httptest.NewRecorder(), httptest.NewRequest(http.MethodPost,
		"/tunnels/update?id=awg10", strings.NewReader(`{"name":"новое"}`)))

	saved, err := store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if !saved.Enabled {
		t.Fatal("частичный PATCH выключил туннель: ключа enabled в теле не было")
	}
	if saved.Name != "новое" {
		t.Fatalf("имя не сохранено: %q", saved.Name)
	}
}

// RT1: fail-closed на пути правки. Инвариант из CLAUDE.md и комментария в
// tunnels_crud.go: если служба не смогла применить правку к ЖИВОМУ
// интерфейсу, на диск её класть нельзя — иначе запись разойдётся с тем, что
// реально работает на роутере, и разойдётся МОЛЧА.
//
// У Create такой пин есть (`TestCreate_HandlerDoesNotPersistOnServiceError`),
// у Update не было: мутация «проглотить отказ и персистить всегда» оставляла
// весь пакет зелёным.
func TestTunnelUpdate_DoesNotPersistOnServiceError(t *testing.T) {
	stub := &stubTunnelSvc{updateFn: func(context.Context, *storage.AWGTunnel, *storage.AWGTunnel) error {
		return errors.New("RCI отказал")
	}}
	h, store := newTunnelsUpdateHarness(t, stub)
	if err := store.Create(&storage.AWGTunnel{
		ID: "awg10", Name: "прежнее", Enabled: true,
		Interface: storage.AWGInterface{Address: "10.0.0.2/32"},
		Peer:      storage.AWGPeer{Endpoint: "1.2.3.4:51820"},
	}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	rr := httptest.NewRecorder()
	h.Update(rr, httptest.NewRequest(http.MethodPost, "/tunnels/update?id=awg10",
		strings.NewReader(`{"name":"новое"}`)))

	if rr.Code == http.StatusOK {
		t.Fatalf("отказ службы обязан быть отказом ручки, код %d", rr.Code)
	}
	if body := rr.Body.String(); !strings.Contains(body, "RCI отказал") {
		t.Errorf("причина отказа не дошла до клиента: %s", body)
	}
	// Главное: диск не тронут. Иначе запись говорит «новое», а на роутере
	// живёт «прежнее», и узнать об этом неоткуда.
	saved, err := store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if saved.Name != "прежнее" {
		t.Fatalf("правка сохранена вопреки отказу службы: имя %q", saved.Name)
	}
}

// F151/Q32: негабаритная сигнатура отличается от прочих отказов AWG3
// отдельным кодом — карточка показывает её на поле I1-I5, а не общей ошибкой.
func TestTunnelUpdate_OversizedSignatureIsSignatureTooLarge(t *testing.T) {
	h, store := newTunnelsUpdateHarness(t, &stubTunnelSvc{})
	if err := store.Create(&storage.AWGTunnel{
		ID: "awg10", Name: "t1", Enabled: true,
		Interface: storage.AWGInterface{Address: "10.0.0.2/32"},
		Peer:      storage.AWGPeer{Endpoint: "1.2.3.4:51820"},
	}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	body := `{"interface":{"address":"10.0.0.2/32","i1":"` + strings.Repeat("y", 9000) + `"}}`
	rr := httptest.NewRecorder()
	h.Update(rr, httptest.NewRequest(http.MethodPost, "/tunnels/update?id=awg10", strings.NewReader(body)))

	if !strings.Contains(rr.Body.String(), "SIGNATURE_TOO_LARGE") {
		t.Fatalf("нет кода SIGNATURE_TOO_LARGE в теле: %.200s", rr.Body.String())
	}
}

func TestTunnelUpdate_PreservesStartedAt(t *testing.T) {
	h, store := newTunnelsUpdateHarness(t, &stubTunnelSvc{})
	if err := store.Create(&storage.AWGTunnel{
		ID: "awg10", Name: "t1", Enabled: true,
		StartedAt: "2026-08-18T10:00:00Z", ActiveWAN: "ISP",
		Interface: storage.AWGInterface{Address: "10.0.0.2/32"},
		Peer:      storage.AWGPeer{Endpoint: "1.2.3.4:51820"},
	}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	// Частичное тело — как шлёт фронт (Partial<AWGTunnel>): без StartedAt.
	req := httptest.NewRequest(http.MethodPost, "/tunnels/update?id=awg10",
		strings.NewReader(`{"name":"t1"}`))
	h.Update(httptest.NewRecorder(), req)

	saved, err := store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if saved.StartedAt != "2026-08-18T10:00:00Z" {
		t.Fatalf("StartedAt затёрт: %q", saved.StartedAt)
	}
}

// Красный до фикса: пока svc.Update «ходит в RCI», оркестратор записал
// новые runtime-поля; хэндлер сохраняет затем снапшот existing и затирает их.
func TestTunnelUpdate_KeepsConcurrentRuntimeWrites(t *testing.T) {
	stub := &stubTunnelSvc{}
	h, store := newTunnelsUpdateHarness(t, stub)
	if err := store.Create(&storage.AWGTunnel{
		ID: "awg10", Name: "t1", Enabled: true,
		StartedAt: "2026-08-18T10:00:00Z", ActiveWAN: "ISP",
		Interface: storage.AWGInterface{Address: "10.0.0.2/32"},
		Peer:      storage.AWGPeer{Endpoint: "1.2.3.4:51820"},
	}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	stub.updateFn = func(ctx context.Context, oldStored, newStored *storage.AWGTunnel) error {
		return store.Update("awg10", func(fresh *storage.AWGTunnel) error {
			fresh.ActiveWAN = "Wireguard2"           // WAN-failover в окне
			fresh.StartedAt = "2026-08-18T11:00:00Z" // рестарт pingcheck'ом
			fresh.Enabled = false                    // suspend оркестратором
			return nil
		})
	}

	req := httptest.NewRequest(http.MethodPost, "/tunnels/update?id=awg10",
		strings.NewReader(`{"name":"t1"}`))
	h.Update(httptest.NewRecorder(), req)

	saved, err := store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if saved.ActiveWAN != "Wireguard2" || saved.StartedAt != "2026-08-18T11:00:00Z" || saved.Enabled {
		t.Fatalf("runtime-поля затёрты снапшотом existing: ActiveWAN=%q StartedAt=%q Enabled=%v",
			saved.ActiveWAN, saved.StartedAt, saved.Enabled)
	}
}

// Отказ смены пути у неподключённого NativeWG — 409 со своим кодом: карточка
// цела, повтор после подключения пройдёт; запись не тронута (F658).
func TestTunnelUpdate_PathSwitchNotRunningIs409(t *testing.T) {
	stub := &stubTunnelSvc{updateFn: func(context.Context, *storage.AWGTunnel, *storage.AWGTunnel) error {
		return tunnel.ErrPathSwitchNotRunning
	}}
	h, store := newTunnelsUpdateHarness(t, stub)
	if err := store.Create(&storage.AWGTunnel{ID: "awg10", Name: "прежнее"}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	rr := httptest.NewRecorder()
	h.Update(rr, httptest.NewRequest(http.MethodPost, "/tunnels/update?id=awg10",
		strings.NewReader(`{"name":"новое"}`)))
	if rr.Code != http.StatusConflict || !strings.Contains(rr.Body.String(), "PATH_SWITCH_NOT_RUNNING") {
		t.Fatalf("код %d, тело: %s", rr.Code, rr.Body.String())
	}
	if got, _ := store.Get("awg10"); got.Name != "прежнее" {
		t.Fatalf("запись изменена при отказе: %q", got.Name)
	}
}

// Issue #795: занятый пер-туннельный замок — ретраибельный конфликт, а не
// провал удаления. 500 фронт показывает как фатальную «Ошибка удаления
// (500)», хотя повтор через несколько секунд проходит. start/stop/restart
// в control.go уже отдают 409 — delete должен вести себя так же.
func TestTunnelDelete_OperationInProgressIs409(t *testing.T) {
	stub := &stubTunnelSvc{deleteFn: func(context.Context, string) error {
		return fmt.Errorf("%w (awg11)", tunnel.ErrOperationInProgress)
	}}
	h, store := newTunnelsUpdateHarness(t, stub)
	if err := store.Create(&storage.AWGTunnel{ID: "awg11", Name: "NL_CHIS"}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	rec := httptest.NewRecorder()
	h.Delete(rec, httptest.NewRequest(http.MethodPost, "/tunnels/delete?id=awg11", nil))

	if rec.Code != http.StatusConflict {
		t.Fatalf("код ответа = %d, ожидался 409; тело: %s", rec.Code, rec.Body.String())
	}
	if !strings.Contains(rec.Body.String(), "OPERATION_IN_PROGRESS") {
		t.Fatalf("нет кода OPERATION_IN_PROGRESS в теле: %s", rec.Body.String())
	}
	// Форма 409 для «туннель используется» другая — фронт различает их по
	// полю error, поэтому этот ответ не должен на неё походить.
	if strings.Contains(rec.Body.String(), "tunnel_referenced") {
		t.Fatalf("ответ спутан с tunnel_referenced: %s", rec.Body.String())
	}
}

// Issue #795, шаг 5 из репорта: «нажал заменить конфиг → та же ошибка».
// ReplaceConf останавливает running-туннель перед заменой, и занятый замок
// прилетал сюда как 500 — фронт показывал фатальную ошибку там, где повтор
// через несколько секунд проходит.
func TestTunnelReplaceConf_OperationInProgressIs409(t *testing.T) {
	stub := &stubTunnelSvc{
		stateFn: func(string) tunnel.StateInfo {
			return tunnel.StateInfo{State: tunnel.StateRunning}
		},
		stopFn: func(context.Context, string) error {
			return fmt.Errorf("%w (awg11)", tunnel.ErrOperationInProgress)
		},
	}
	h, store := newTunnelsUpdateHarness(t, stub)
	if err := store.Create(&storage.AWGTunnel{ID: "awg11", Name: "NL_CHIS"}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	rec := httptest.NewRecorder()
	h.ReplaceConf(rec, httptest.NewRequest(http.MethodPost, "/tunnels/replace?id=awg11",
		strings.NewReader(`{"content":"[Interface]\nAddress = 10.0.0.2/32\n"}`)))

	if rec.Code != http.StatusConflict {
		t.Fatalf("код ответа = %d, ожидался 409; тело: %s", rec.Code, rec.Body.String())
	}
	if !strings.Contains(rec.Body.String(), "OPERATION_IN_PROGRESS") {
		t.Fatalf("нет кода OPERATION_IN_PROGRESS в теле: %s", rec.Body.String())
	}
	// Без этого ассерта тест зелёный и когда хэндлер после ErrorWithStatus
	// не выходит: первый WriteHeader выигрывает, код остаётся 409, а конфиг
	// работающего туннеля молча заменяется под чужой операцией.
	if stub.replaceCalls != 0 {
		t.Fatalf("конфиг заменён вопреки занятому замку: вызовов ReplaceConfig = %d", stub.replaceCalls)
	}
	// Подъём под чужой операцией (например, пользовательским Stop) отменил
	// бы её — на 409 ни старта, ни рестарта (F649).
	if stub.startCalls != 0 || stub.restartCalls != 0 {
		t.Fatalf("на 409 туннель поднят: start=%d restart=%d", stub.startCalls, stub.restartCalls)
	}
}

// ReplaceConfig оборачивает tunnel.ErrValidateConf, когда
// config.ValidateObfuscation отвергает конфиг. Хендлер обязан вернуть 400
// INVALID_AWG3, а не 500 InternalError.
func TestTunnelReplaceConf_ValidateConfIs400InvalidAWG3(t *testing.T) {
	stub := &stubTunnelSvc{
		replaceErr: fmt.Errorf("%w: %s", tunnel.ErrValidateConf, "H1 и H2 пересекаются"),
	}
	h, store := newTunnelsUpdateHarness(t, stub)
	if err := store.Create(&storage.AWGTunnel{ID: "awg11", Name: "NL_CHIS"}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	rec := httptest.NewRecorder()
	h.ReplaceConf(rec, httptest.NewRequest(http.MethodPost, "/tunnels/replace?id=awg11",
		strings.NewReader(`{"content":"[Interface]\nAddress = 10.0.0.2/32\n"}`)))

	if rec.Code != http.StatusBadRequest {
		t.Fatalf("код ответа = %d, ожидался 400; тело: %s", rec.Code, rec.Body.String())
	}
	if !strings.Contains(rec.Body.String(), "INVALID_AWG3") {
		t.Fatalf("нет кода INVALID_AWG3 в теле: %s", rec.Body.String())
	}
}

// F52: за время RCI-обмена в svc.Update чужие подсистемы пишут свои поля
// (оркестратор — ActiveWAN, endpoint-sync — Peer.Endpoint). Тело правки их
// не присылало, значит запись обязана их сохранить.
func TestTunnelUpdate_KeepsConcurrentForeignWrites(t *testing.T) {
	stub := &stubTunnelSvc{}
	h, store := newTunnelsUpdateHarness(t, stub)
	if err := store.Create(&storage.AWGTunnel{
		ID: "awg10", Name: "t1",
		Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420},
		Peer:      storage.AWGPeer{PublicKey: "pk", Endpoint: "1.2.3.4:51820"},
	}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	stub.updateFn = func(ctx context.Context, oldStored, newStored *storage.AWGTunnel) error {
		return store.Update("awg10", func(fresh *storage.AWGTunnel) error {
			fresh.ActiveWAN = "ppp0"              // оркестратор
			fresh.Peer.Endpoint = "5.6.7.8:51820" // endpoint-sync
			return nil
		})
	}

	req := httptest.NewRequest(http.MethodPost, "/tunnels/update?id=awg10",
		strings.NewReader(`{"name":"t2"}`))
	h.Update(httptest.NewRecorder(), req)

	saved, err := store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if saved.ActiveWAN != "ppp0" {
		t.Fatalf("конкурентная запись оркестратора затёрта: ActiveWAN=%q", saved.ActiveWAN)
	}
	if saved.Peer.Endpoint != "5.6.7.8:51820" {
		t.Fatalf("конкурентный endpoint затёрт: %q", saved.Peer.Endpoint)
	}
	if saved.Name != "t2" {
		t.Fatalf("правка не применена: Name=%q", saved.Name)
	}
}

// Пин семантики 1: "auto" со страницы маршрутизации — это способ прислать
// очистку, а не «поле не прислали». Оба поля обязаны обнулиться.
func TestTunnelUpdate_ISPAutoClearsOverride(t *testing.T) {
	h, store := newTunnelsUpdateHarness(t, &stubTunnelSvc{})
	if err := store.Create(&storage.AWGTunnel{
		ID: "awg10", Name: "t1", ISPInterface: "ISP", ISPInterfaceLabel: "X",
		Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420},
	}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	h.Update(httptest.NewRecorder(), httptest.NewRequest(http.MethodPost,
		"/tunnels/update?id=awg10", strings.NewReader(`{"ispInterface":"auto"}`)))

	saved, err := store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if saved.ISPInterface != "" || saved.ISPInterfaceLabel != "" {
		t.Fatalf("override не очищен: ISPInterface=%q ISPInterfaceLabel=%q",
			saved.ISPInterface, saved.ISPInterfaceLabel)
	}
}

// Пин семантики 2: пустое имя (и опущенный ключ, и явная "") значит
// «имя не менять» — иначе частичный PATCH обезличил бы туннель.
func TestTunnelUpdate_EmptyNameKeepsExisting(t *testing.T) {
	h, store := newTunnelsUpdateHarness(t, &stubTunnelSvc{})
	if err := store.Create(&storage.AWGTunnel{
		ID: "awg10", Name: "t1",
		Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420},
	}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	h.Update(httptest.NewRecorder(), httptest.NewRequest(http.MethodPost,
		"/tunnels/update?id=awg10", strings.NewReader(`{"name":"","ispInterface":"ISP"}`)))

	saved, err := store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if saved.Name != "t1" {
		t.Fatalf("имя затёрто пустым: %q", saved.Name)
	}
	if saved.ISPInterface != "ISP" {
		t.Fatalf("правка не применена: ISPInterface=%q", saved.ISPInterface)
	}
}

// Пин семантики 3: DefaultRouteSet — компаньон «поле прислали». Модалки
// эхо-шлют defaultRoute из GET-ответа, где компаньона нет; без гарда
// протухшее эхо перебивало бы тумблер /control/toggle-default-route.
func TestTunnelUpdate_StaleDefaultRouteEchoIgnored(t *testing.T) {
	h, store := newTunnelsUpdateHarness(t, &stubTunnelSvc{})
	if err := store.Create(&storage.AWGTunnel{
		ID: "awg10", Name: "t1", DefaultRoute: true, DefaultRouteSet: true,
		Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420},
	}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	h.Update(httptest.NewRecorder(), httptest.NewRequest(http.MethodPost,
		"/tunnels/update?id=awg10", strings.NewReader(`{"defaultRoute":false}`)))

	saved, err := store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if !saved.DefaultRoute {
		t.Fatalf("эхо без компаньона применено: DefaultRoute=%v", saved.DefaultRoute)
	}

	// Позитив: с компаньоном правка применяется.
	h.Update(httptest.NewRecorder(), httptest.NewRequest(http.MethodPost,
		"/tunnels/update?id=awg10",
		strings.NewReader(`{"defaultRoute":false,"defaultRouteSet":true}`)))

	saved, err = store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if saved.DefaultRoute {
		t.Fatalf("правка с компаньоном не применена: DefaultRoute=%v", saved.DefaultRoute)
	}
}

// Пин семантики 4: кэш резолва валиден только для своего endpoint'а —
// смена endpoint'а обязана его сбросить, иначе DNS-фолбэки получат адрес
// ПРЕЖНЕГО имени.
func TestTunnelUpdate_EndpointChangeInvalidatesResolvedIP(t *testing.T) {
	seed := func(t *testing.T) (*TunnelsHandler, *storage.AWGTunnelStore) {
		t.Helper()
		h, store := newTunnelsUpdateHarness(t, &stubTunnelSvc{})
		if err := store.Create(&storage.AWGTunnel{
			ID: "awg10", Name: "t1", ResolvedEndpointIP: "1.2.3.4",
			Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420},
			Peer:      storage.AWGPeer{PublicKey: "pk", Endpoint: "1.2.3.4:51820"},
		}); err != nil {
			t.Fatalf("seed: %v", err)
		}
		return h, store
	}

	h, store := seed(t)
	h.Update(httptest.NewRecorder(), httptest.NewRequest(http.MethodPost,
		"/tunnels/update?id=awg10",
		strings.NewReader(`{"peer":{"publicKey":"pk","endpoint":"5.6.7.8:51820"}}`)))
	saved, err := store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if saved.ResolvedEndpointIP != "" {
		t.Fatalf("кэш пережил смену endpoint'а: %q", saved.ResolvedEndpointIP)
	}

	h, store = seed(t)
	h.Update(httptest.NewRecorder(), httptest.NewRequest(http.MethodPost,
		"/tunnels/update?id=awg10",
		strings.NewReader(`{"peer":{"publicKey":"pk","endpoint":"1.2.3.4:51820"}}`)))
	saved, err = store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if saved.ResolvedEndpointIP != "1.2.3.4" {
		t.Fatalf("кэш сброшен без смены endpoint'а: %q", saved.ResolvedEndpointIP)
	}
}

// TestTunnelUpdate_FieldInventoryComplete — принуждение к классификации.
// applyTunnelUpdate определяет правимость поля отсутствием присваивания, а
// «отсутствие» компилятор не проверяет: новое поле AWGTunnel молча окажется
// неправимым, и автор узнает об этом от пользователя. Тест требует, чтобы
// каждое поле было сознательно отнесено к одному из двух множеств.
func TestTunnelUpdate_FieldInventoryComplete(t *testing.T) {
	// Правимые: у каждого есть присваивание в applyTunnelUpdate.
	editable := map[string]bool{
		"Name":              true,
		"Interface":         true,
		"Peer":              true,
		"PingCheck":         true,
		"ConnectivityCheck": true,
		"DefaultRoute":      true,
		"DefaultRouteSet":   true,
		"ISPInterface":      true,
		"ISPInterfaceLabel": true,
		"Obfuscator":        true,
	}
	// Неправимые через этот handler: владелец поля — другая подсистема
	// (оркестратор, import) либо оно неизменяемо.
	// ResolvedEndpointIP только инвалидируется при смене endpoint'а.
	protected := map[string]bool{
		"ID":                 true,
		"CreatedAt":          true,
		"Type":               true,
		"Backend":            true,
		"NWGIndex":           true,
		"Enabled":            true,
		"ActiveWAN":          true,
		"StartedAt":          true,
		"PolicyHolds":        true,
		"ResolvedEndpointIP": true,
		"Locked":             true,
		// Только сбрасывается любым сохранением карточки (clusterM, 2.22).
		"ObfuscatorRemoved": true,
		// Пишет только AWGTunnelStore.Update на смене Name (F535).
		"PrevName": true,
	}

	rt := reflect.TypeOf(storage.AWGTunnel{})
	for i := 0; i < rt.NumField(); i++ {
		name := rt.Field(i).Name
		switch {
		case editable[name] && protected[name]:
			t.Fatalf("поле %s числится и правимым, и защищённым — выберите одно", name)
		case !editable[name] && !protected[name]:
			t.Fatalf("поле AWGTunnel.%s не классифицировано.\n"+
				"Решите, правится ли оно через POST /api/tunnels/update:\n"+
				"  правимое   — добавьте присваивание в applyTunnelUpdate "+
				"(internal/api/tunnels_crud.go) И имя в набор editable этого теста;\n"+
				"  неправимое — добавьте имя в набор protected этого теста, "+
				"присваивания в applyTunnelUpdate быть не должно.\n"+
				"Молча поле не бывает ни тем, ни другим: без присваивания правка "+
				"через API тихо не сохранится, с присваиванием — тело запроса "+
				"сможет затереть чужое поле.", name)
		}
	}
	for name := range editable {
		if _, ok := rt.FieldByName(name); !ok {
			t.Fatalf("editable содержит несуществующее поле %s — уберите его", name)
		}
	}
	for name := range protected {
		if _, ok := rt.FieldByName(name); !ok {
			t.Fatalf("protected содержит несуществующее поле %s — уберите его", name)
		}
	}
}

// F55: настраивая маршрут до НОВОГО endpoint'а, svc.Update попутно резолвит
// его адрес и кладёт в merged. Это результат сервиса, а не поле запроса,
// поэтому applyTunnelUpdate его не переносит — но потерять его нельзя:
// ближайшему Delete пришлось бы резолвить заново, а на мёртвом DNS он бы
// упал. Регресс был внесён инверсией merge и пойман до мержа.
//
// Краснеет на мутации «убрать перенос merged.ResolvedEndpointIP в мутаторе».
func TestTunnelUpdate_KeepsServiceResolvedEndpointIP(t *testing.T) {
	svc := &stubTunnelSvc{updateFn: func(_ context.Context, _, newStored *storage.AWGTunnel) error {
		// Сервис поднял маршрут и вернул резолв нового endpoint'а.
		newStored.ResolvedEndpointIP = "203.0.113.7"
		return nil
	}}
	h, store := newTunnelsUpdateHarness(t, svc)
	if err := store.Create(&storage.AWGTunnel{
		ID: "awg10", Name: "t1",
		Interface:          storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420},
		Peer:               storage.AWGPeer{PublicKey: "pk", Endpoint: "1.2.3.4:51820"},
		ResolvedEndpointIP: "1.2.3.4",
	}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	req := httptest.NewRequest(http.MethodPost, "/tunnels/update?id=awg10",
		strings.NewReader(`{"peer":{"publicKey":"pk","endpoint":"5.6.7.8:51820"}}`))
	h.Update(httptest.NewRecorder(), req)

	saved, err := store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if saved.ResolvedEndpointIP != "203.0.113.7" {
		t.Fatalf("резолв сервиса не доехал до записи: ResolvedEndpointIP=%q", saved.ResolvedEndpointIP)
	}
}

// F186: диапазон keepalive (AWG 3.0) на nativewg больше не отвергается —
// в NDMS уходит его нижняя граница, а в записи диапазон остаётся целиком.
// Краснеет, если хендлер снова начнёт отвергать диапазон на nativewg —
// неважно, какой именно проверкой.
func TestTunnelUpdate_NativeWGAcceptsKeepaliveRange(t *testing.T) {
	h, store := newTunnelsUpdateHarness(t, &stubTunnelSvc{})
	if err := store.Create(&storage.AWGTunnel{
		ID: "awg10", Name: "t1", Backend: "nativewg",
		Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420},
		Peer:      storage.AWGPeer{PublicKey: "pk", Endpoint: "1.2.3.4:51820", PersistentKeepalive: "25"},
	}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	rr := httptest.NewRecorder()
	h.Update(rr, httptest.NewRequest(http.MethodPost, "/tunnels/update?id=awg10",
		strings.NewReader(`{"peer":{"publicKey":"pk","endpoint":"1.2.3.4:51820","persistentKeepalive":"25-35"}}`)))

	// stubTunnelSvc.Get отвечает ошибкой, поэтому даже принятая правка
	// заканчивается 400 с UPDATE_FAILED из BuildTunnelResponse — уже ПОСЛЕ
	// записи в стор. Код проверяем явно: «в теле нет INVALID_KEEPALIVE»
	// читалось бы как «запрос прошёл», хотя тело в любом случае ошибка.
	if got := decodeJSONBody(t, rr)["code"]; got != "UPDATE_FAILED" {
		t.Fatalf("code = %v, ждали UPDATE_FAILED (диапазон отвергнут валидацией?): %.200s", got, rr.Body.String())
	}
	saved, err := store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if saved.Peer.PersistentKeepalive != "25-35" {
		t.Fatalf("диапазон не сохранён: %q", saved.Peer.PersistentKeepalive)
	}
}

// Запрет нулевой нижней границы не запирает уже сохранённый туннель. В записи
// "0-80" оказаться могло: до запрета его принимала валидация, а импорт
// keepalive не проверяет вовсе. Правка, которая keepalive не присылает, обязана
// проходить — иначе такой туннель нельзя ни переименовать, ни починить, потому
// что чинят его той же правкой карточки. Тот же довод у валидаторов настроек
// (internal/api/settings_derive.go): они трогают только присланное.
func TestTunnelUpdate_StoredZeroRangeKeepaliveDoesNotBlockOtherEdits(t *testing.T) {
	h, store := newTunnelsUpdateHarness(t, &stubTunnelSvc{})
	if err := store.Create(&storage.AWGTunnel{
		ID: "awg10", Name: "прежнее", Backend: "kernel",
		Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420},
		Peer:      storage.AWGPeer{PublicKey: "pk", Endpoint: "1.2.3.4:51820", PersistentKeepalive: "0-80"},
	}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	// Тело без блока пира — ровно то, что шлёт переименование.
	rr := httptest.NewRecorder()
	h.Update(rr, httptest.NewRequest(http.MethodPost, "/tunnels/update?id=awg10",
		strings.NewReader(`{"name":"новое"}`)))

	if got := decodeJSONBody(t, rr)["code"]; got == "INVALID_KEEPALIVE" {
		t.Fatalf("сохранённый \"0-80\" запер правку туннеля: %.200s", rr.Body.String())
	}
	saved, err := store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if saved.Name != "новое" {
		t.Fatalf("имя не сохранено: %q", saved.Name)
	}
	if saved.Peer.PersistentKeepalive != "0-80" {
		t.Fatalf("keepalive изменён правкой имени: %q", saved.Peer.PersistentKeepalive)
	}
}

// А присланное значение отвергается всегда — в том числе когда в записи лежит
// такое же: критерий здесь «поле прислали», а не «значение изменилось».
func TestTunnelUpdate_RejectsSubmittedZeroRangeKeepalive(t *testing.T) {
	h, store := newTunnelsUpdateHarness(t, &stubTunnelSvc{})
	if err := store.Create(&storage.AWGTunnel{
		ID: "awg10", Name: "t1", Backend: "kernel",
		Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420},
		Peer:      storage.AWGPeer{PublicKey: "pk", Endpoint: "1.2.3.4:51820", PersistentKeepalive: "0-80"},
	}); err != nil {
		t.Fatalf("seed: %v", err)
	}

	rr := httptest.NewRecorder()
	h.Update(rr, httptest.NewRequest(http.MethodPost, "/tunnels/update?id=awg10",
		strings.NewReader(`{"name":"новое","peer":{"publicKey":"pk","endpoint":"1.2.3.4:51820","persistentKeepalive":"0-80"}}`)))

	if got := decodeJSONBody(t, rr)["code"]; got != "INVALID_KEEPALIVE" {
		t.Fatalf("code = %v, ждали INVALID_KEEPALIVE: %.200s", got, rr.Body.String())
	}
	saved, err := store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if saved.Name != "t1" {
		t.Fatalf("правка применена вопреки отказу: имя %q", saved.Name)
	}
}

// Формат по-прежнему проверяется: мусор в записи означает keepalive, который
// не применится нигде, и молча уехать на диск он не должен. "0-80" в этом же
// списке: нулевая нижняя граница означает выключенный keepalive, диапазон —
// случайное значение из отрезка, вместе они противоречат друг другу.
func TestTunnelUpdate_RejectsMalformedKeepalive(t *testing.T) {
	for _, bad := range []string{"30-22", "70000", "abc", "22-", "0-80"} {
		t.Run(bad, func(t *testing.T) {
			h, store := newTunnelsUpdateHarness(t, &stubTunnelSvc{})
			if err := store.Create(&storage.AWGTunnel{
				ID: "awg10", Name: "t1", Backend: "nativewg",
				Interface: storage.AWGInterface{Address: "10.0.0.2/32", MTU: 1420},
				Peer:      storage.AWGPeer{PublicKey: "pk", Endpoint: "1.2.3.4:51820", PersistentKeepalive: "25"},
			}); err != nil {
				t.Fatalf("seed: %v", err)
			}

			rr := httptest.NewRecorder()
			h.Update(rr, httptest.NewRequest(http.MethodPost, "/tunnels/update?id=awg10",
				strings.NewReader(`{"peer":{"publicKey":"pk","endpoint":"1.2.3.4:51820","persistentKeepalive":"`+bad+`"}}`)))

			if !strings.Contains(rr.Body.String(), "INVALID_KEEPALIVE") {
				t.Fatalf("%q принят: %.200s", bad, rr.Body.String())
			}
			saved, err := store.Get("awg10")
			if err != nil {
				t.Fatalf("get: %v", err)
			}
			if saved.Peer.PersistentKeepalive != "25" {
				t.Fatalf("%q сохранён вопреки отказу: %q", bad, saved.Peer.PersistentKeepalive)
			}
		})
	}
}

// Занятый per-tunnel замок — ретраибельный конфликт, а не отказ правки:
// карточка цела, туннель просто занят своим действием (WAN-up, рестарт по
// ping-check). Контракт тот же, что у delete и у start/stop/restart: 409 и
// код OPERATION_IN_PROGRESS, по которому фронт покажет «попробуйте ещё раз»,
// а не «сохранение не удалось».
func TestUpdate_BusyTunnelAnswersConflict(t *testing.T) {
	stub := &stubTunnelSvc{updateFn: func(context.Context, *storage.AWGTunnel, *storage.AWGTunnel) error {
		return tunnel.ErrOperationInProgress
	}}
	h, store := newTunnelsUpdateHarness(t, stub)
	seedTunnel(t, store, &storage.AWGTunnel{ID: "awg10", Name: "t", Enabled: true})

	rr := httptest.NewRecorder()
	h.Update(rr, httptest.NewRequest(http.MethodPost, "/tunnels/update?id=awg10",
		strings.NewReader(`{"name":"новое"}`)))

	if rr.Code != http.StatusConflict {
		t.Fatalf("код %d, ждали 409; тело %s", rr.Code, rr.Body.String())
	}
	if !strings.Contains(rr.Body.String(), "OPERATION_IN_PROGRESS") {
		t.Fatalf("в ответе нет кода OPERATION_IN_PROGRESS: %s", rr.Body.String())
	}
	// Fail-closed остаётся в силе: на отказе службы запись не переписывается.
	saved, err := store.Get("awg10")
	if err != nil {
		t.Fatalf("get: %v", err)
	}
	if saved.Name != "t" {
		t.Fatalf("карточка переписана вопреки отказу: %q", saved.Name)
	}
}

// Имя длиннее предела описания NDMS (256 байт) отвергается ДО Stop: отказ
// сервиса после остановки оставил бы работающий туннель выключенным.
func TestTunnelReplaceConf_NameOverByteLimitRefusedBeforeStop(t *testing.T) {
	stopped := 0
	stub := &stubTunnelSvc{
		stateFn: func(string) tunnel.StateInfo { return tunnel.StateInfo{State: tunnel.StateRunning} },
		stopFn:  func(context.Context, string) error { stopped++; return nil },
	}
	h, store := newTunnelsUpdateHarness(t, stub)
	if err := store.Create(&storage.AWGTunnel{ID: "awg11", Name: "NL_CHIS"}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	body, _ := json.Marshal(map[string]string{"content": "[Interface]\nAddress = 10.0.0.2/32\n",
		"name": strings.Repeat("ж", 128) + "a"})

	rec := httptest.NewRecorder()
	h.ReplaceConf(rec, httptest.NewRequest(http.MethodPost, "/tunnels/replace?id=awg11", bytes.NewReader(body)))

	if rec.Code != http.StatusBadRequest || !strings.Contains(rec.Body.String(), "длиннее 256 байт") {
		t.Fatalf("код = %d, тело: %s", rec.Code, rec.Body.String())
	}
	if stopped != 0 || stub.replaceCalls != 0 {
		t.Fatalf("туннель тронут: stop=%d replace=%d", stopped, stub.replaceCalls)
	}
}

// Предел — только при смене имени: прислали прежнее (заведённое до предела)
// имя — замена конфигурации идёт.
func TestTunnelReplaceConf_SameLongNameNotRefused(t *testing.T) {
	long := strings.Repeat("ж", 128) + "a"
	stub := &stubTunnelSvc{}
	h, store := newTunnelsUpdateHarness(t, stub)
	if err := store.Create(&storage.AWGTunnel{ID: "awg11", Name: long}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	body, _ := json.Marshal(map[string]string{"content": "[Interface]\nAddress = 10.0.0.2/32\n", "name": long})

	rec := httptest.NewRecorder()
	h.ReplaceConf(rec, httptest.NewRequest(http.MethodPost, "/tunnels/replace?id=awg11", bytes.NewReader(body)))

	if stub.replaceCalls != 1 || strings.Contains(rec.Body.String(), "длиннее 256 байт") {
		t.Fatalf("замена с прежним именем отвергнута: replace=%d, тело: %s", stub.replaceCalls, rec.Body.String())
	}
}

// Код ответа ReplaceConf решают сентинелы службы, а не текст обёрток: их
// переформулировка молча превращала 400 в 500 (F666).
func TestTunnelReplaceConf_ErrorStatusBySentinel(t *testing.T) {
	for _, tc := range []struct {
		name     string
		err      error
		wantCode int
		wantBody string
	}{
		{"not found", fmt.Errorf("lookup: %w", tunnel.ErrNotFound), http.StatusNotFound, "NOT_FOUND"},
		{"parse", fmt.Errorf("%w: другая формулировка", tunnel.ErrParseConf), http.StatusBadRequest, ""},
		{"validate", fmt.Errorf("%w: H1 и H2", tunnel.ErrValidateConf), http.StatusBadRequest, "INVALID_AWG3"},
		{"прочее", errors.New("parse conf и validate conf, но не сентинел"), http.StatusInternalServerError, ""},
	} {
		t.Run(tc.name, func(t *testing.T) {
			stub := &stubTunnelSvc{
				stateFn:    func(string) tunnel.StateInfo { return tunnel.StateInfo{State: tunnel.StateStopped} },
				replaceErr: tc.err,
			}
			h, store := newTunnelsUpdateHarness(t, stub)
			if err := store.Create(&storage.AWGTunnel{ID: "awg11", Name: "NL"}); err != nil {
				t.Fatalf("seed: %v", err)
			}
			body, _ := json.Marshal(map[string]string{"content": "[Interface]\n"})
			rec := httptest.NewRecorder()
			h.ReplaceConf(rec, httptest.NewRequest(http.MethodPost, "/tunnels/replace?id=awg11", bytes.NewReader(body)))
			if rec.Code != tc.wantCode || !strings.Contains(rec.Body.String(), tc.wantBody) {
				t.Fatalf("код = %d, тело: %s", rec.Code, rec.Body.String())
			}
		})
	}
}

// F520: замена упала после Stop — работавший туннель поднимается обратно, а
// не остаётся выключенным; невключённый так и остаётся невключённым.
func TestTunnelReplaceConf_FailedReplaceRestartsRunningTunnel(t *testing.T) {
	for _, tc := range []struct {
		name       string
		state      tunnel.State
		wantStarts int
	}{
		{"running", tunnel.StateRunning, 1},
		{"stopped", tunnel.StateStopped, 0},
	} {
		t.Run(tc.name, func(t *testing.T) {
			stub := &stubTunnelSvc{
				stateFn:    func(string) tunnel.StateInfo { return tunnel.StateInfo{State: tc.state} },
				replaceErr: fmt.Errorf("%w: bad key", tunnel.ErrParseConf),
			}
			h, store := newTunnelsUpdateHarness(t, stub)
			if err := store.Create(&storage.AWGTunnel{ID: "awg11", Name: "NL"}); err != nil {
				t.Fatalf("seed: %v", err)
			}
			body, _ := json.Marshal(map[string]string{"content": "[Interface]\n"})
			rec := httptest.NewRecorder()
			h.ReplaceConf(rec, httptest.NewRequest(http.MethodPost, "/tunnels/replace?id=awg11", bytes.NewReader(body)))

			if rec.Code != http.StatusBadRequest {
				t.Fatalf("код = %d, тело: %s", rec.Code, rec.Body.String())
			}
			if stub.startCalls != tc.wantStarts {
				t.Fatalf("Start вызван %d раз, ждали %d", stub.startCalls, tc.wantStarts)
			}
		})
	}
}

// F520: клиент закрыл вкладку посреди замены — повторный старт всё равно
// исполняется: оркестратор на отменённом контексте не делает ничего, а Stop
// уже снял Enabled.
func TestTunnelReplaceConf_RestartIgnoresClientCancel(t *testing.T) {
	for _, tc := range []struct {
		name       string
		replaceErr error
	}{
		{"replace failed", fmt.Errorf("%w: bad key", tunnel.ErrParseConf)},
		{"replace ok", nil},
	} {
		t.Run(tc.name, func(t *testing.T) {
			stub := &stubTunnelSvc{
				stateFn:    func(string) tunnel.StateInfo { return tunnel.StateInfo{State: tunnel.StateRunning} },
				replaceErr: tc.replaceErr,
			}
			h, store := newTunnelsUpdateHarness(t, stub)
			if err := store.Create(&storage.AWGTunnel{ID: "awg11", Name: "NL"}); err != nil {
				t.Fatalf("seed: %v", err)
			}
			ctx, cancel := context.WithCancel(context.Background())
			cancel()
			body, _ := json.Marshal(map[string]string{"content": "[Interface]\n"})
			req := httptest.NewRequest(http.MethodPost, "/tunnels/replace?id=awg11", bytes.NewReader(body)).WithContext(ctx)
			h.ReplaceConf(httptest.NewRecorder(), req)

			if len(stub.startCtxErrs) != 1 || stub.startCtxErrs[0] != nil || stub.unbounded {
				t.Fatalf("Start получил контекст с ошибкой %v, без срока: %v; ждали живой и со сроком", stub.startCtxErrs, stub.unbounded)
			}
		})
	}
}

// F649: Stop перед заменой упал после того, как оркестратор записал
// Enabled=false (сбой одного из действий остановки) — работавший туннель
// поднимается обратно, иначе он лежал бы и после ребута.
func TestTunnelReplaceConf_FailedStopRestartsTunnel(t *testing.T) {
	stub := &stubTunnelSvc{
		stateFn: func(string) tunnel.StateInfo { return tunnel.StateInfo{State: tunnel.StateRunning} },
		stopFn:  func(context.Context, string) error { return errors.New("remove static routes: rci down") },
	}
	h, store := newTunnelsUpdateHarness(t, stub)
	if err := store.Create(&storage.AWGTunnel{ID: "awg11", Name: "NL"}); err != nil {
		t.Fatalf("seed: %v", err)
	}
	// Клиент уже ушёл: подъём обязан пройти и на отменённом запросе.
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	body, _ := json.Marshal(map[string]string{"content": "[Interface]\n"})
	rec := httptest.NewRecorder()
	h.ReplaceConf(rec, httptest.NewRequest(http.MethodPost, "/tunnels/replace?id=awg11", bytes.NewReader(body)).WithContext(ctx))

	if rec.Code != http.StatusInternalServerError {
		t.Fatalf("код = %d, тело: %s", rec.Code, rec.Body.String())
	}
	if stub.replaceCalls != 0 {
		t.Fatal("замена пошла после отказа Stop")
	}
	if stub.restartCalls != 1 || stub.restartCtxErrs[0] != nil || stub.startCalls != 0 || stub.unbounded {
		t.Fatalf("ждали один Restart на живом контексте: restart=%d ctx=%v start=%d",
			stub.restartCalls, stub.restartCtxErrs, stub.startCalls)
	}
}

// Туннель не запустился после нашего Stop — автозапуск возвращается, даже
// если клиент ушёл; выключенный пользователем и удачный запуск не трогаем.
// Мутации: без keepEnabled в любой из трёх веток, без проверки stored.Enabled,
// с контекстом запроса — красный.
func TestTunnelReplaceConf_FailedStartKeepsAutostart(t *testing.T) {
	boom := errors.New("boom")
	for name, stub := range map[string]*stubTunnelSvc{
		"запуск после замены": {startErr: boom},
		"замена отказала":     {startErr: boom, replaceErr: boom},
		"остановка отказала":  {restartErr: boom, stopFn: func(context.Context, string) error { return boom }},
		"запустился":          {},
	} {
		for _, enabled := range []bool{true, false} {
			s := *stub
			s.stateFn = func(string) tunnel.StateInfo { return tunnel.StateInfo{State: tunnel.StateRunning} }
			h, store := newTunnelsUpdateHarness(t, &s)
			if err := store.Create(&storage.AWGTunnel{ID: "awg11", Name: "NL", Enabled: enabled}); err != nil {
				t.Fatalf("seed: %v", err)
			}
			ctx, cancel := context.WithCancel(context.Background())
			cancel()
			body, _ := json.Marshal(map[string]string{"content": "[Interface]\n"})
			h.ReplaceConf(httptest.NewRecorder(), httptest.NewRequest(http.MethodPost, "/tunnels/replace?id=awg11", bytes.NewReader(body)).WithContext(ctx))
			var want []toggleCall
			if enabled && name != "запустился" {
				want = []toggleCall{{"awg11", true}}
			}
			if !reflect.DeepEqual(s.setEnabledCalls, want) {
				t.Errorf("%s, enabled=%v: SetEnabled %v, ждали %v", name, enabled, s.setEnabledCalls, want)
			}
		}
	}
}

// Замена отклонена, и прежний туннель не поднялся — в ответе и причина отказа, и
// причина, по которой туннель лежит. Поднялся — ответ прежний, без data.
func TestTunnelReplaceConf_RefusalTellsTunnelIsDown(t *testing.T) {
	down := errors.New("адрес занят")
	for name, tc := range map[string]struct {
		stub stubTunnelSvc
		code int
		text string
	}{
		"битый конфиг":         {stubTunnelSvc{replaceErr: fmt.Errorf("%w: строка 3", tunnel.ErrParseConf)}, http.StatusBadRequest, "BAD_REQUEST"},
		"параметры маскировки": {stubTunnelSvc{replaceErr: fmt.Errorf("%w: H1", tunnel.ErrValidateConf)}, http.StatusBadRequest, "INVALID_AWG3"},
		"роутер отказал":       {stubTunnelSvc{replaceErr: errors.New("rci down")}, http.StatusInternalServerError, "INTERNAL_ERROR"},
		"остановка отказала":   {stubTunnelSvc{stopFn: func(context.Context, string) error { return errors.New("rci down") }}, http.StatusInternalServerError, "INTERNAL_ERROR"},
	} {
		for _, fails := range []bool{true, false} {
			s := tc.stub
			s.stateFn = func(string) tunnel.StateInfo { return tunnel.StateInfo{State: tunnel.StateRunning} }
			if fails {
				s.startErr, s.restartErr = down, down
			}
			h, store := newTunnelsUpdateHarness(t, &s)
			if err := store.Create(&storage.AWGTunnel{ID: "awg11", Name: "NL"}); err != nil {
				t.Fatalf("seed: %v", err)
			}
			rec := httptest.NewRecorder()
			h.ReplaceConf(rec, httptest.NewRequest(http.MethodPost, "/tunnels/replace?id=awg11", strings.NewReader(`{"content":"[Interface]\n"}`)))

			var resp struct {
				Message, Code string
				Data          *struct{ StartError string }
			}
			if err := json.Unmarshal(rec.Body.Bytes(), &resp); err != nil {
				t.Fatal(err)
			}
			if rec.Code != tc.code || resp.Code != tc.text || resp.Message == "" {
				t.Errorf("%s: %d %s", name, rec.Code, rec.Body)
			}
			if fails != (resp.Data != nil && resp.Data.StartError == down.Error()) || (!fails && resp.Data != nil) {
				t.Errorf("%s, не поднялся=%v: data = %+v", name, fails, resp.Data)
			}
		}
	}
}

// Автозапуск, снятый нашим Stop, вернуть не удалось — это в предупреждениях и
// после замены, и при отказе в ней.
func TestTunnelReplaceConf_LostAutostartIsWarned(t *testing.T) {
	for name, replaceErr := range map[string]error{"заменена": nil, "отклонена": tunnel.ErrParseConf} {
		for _, enableErr := range []error{errors.New("диск полон"), nil} {
			h, store := newTunnelsUpdateHarness(t, &stubTunnelSvc{
				stateFn: func(string) tunnel.StateInfo { return tunnel.StateInfo{State: tunnel.StateRunning} },
				getFn: func(_ context.Context, id string) (*service.TunnelWithStatus, error) {
					return &service.TunnelWithStatus{ID: id}, nil
				},
				replaceErr: replaceErr, startErr: errors.New("адрес занят"), setEnabledErr: enableErr,
			})
			if err := store.Create(&storage.AWGTunnel{ID: "awg11", Name: "NL", Enabled: true}); err != nil {
				t.Fatalf("seed: %v", err)
			}
			rec := httptest.NewRecorder()
			h.ReplaceConf(rec, httptest.NewRequest(http.MethodPost, "/tunnels/replace?id=awg11", strings.NewReader(`{"content":"[Interface]\n"}`)))
			var resp struct {
				Data struct {
					StartError string
					Warnings   []string
				}
			}
			if err := json.Unmarshal(rec.Body.Bytes(), &resp); err != nil {
				t.Fatal(err)
			}
			got := strings.Join(resp.Data.Warnings, "\n")
			if resp.Data.StartError != "адрес занят" || (enableErr != nil) != strings.Contains(got, "диск полон") || (enableErr == nil && got != "") {
				t.Errorf("%s, автозапуск %v: %s", name, enableErr, rec.Body)
			}
		}
	}
}

// Туннель без связи (Starting, Broken) замена .conf перезапускает через
// оркестратор, и отказ запуска доходит до ответа (F1046); kernel — тоже (F799).
// Остановленный остаётся остановленным. Мутация: wasRunning только по Running →
// нет ни Start, ни предупреждения.
func TestTunnelReplaceConf_StalledRestarts(t *testing.T) {
	for _, tc := range []struct {
		backend string
		state   tunnel.State
		starts  int
	}{
		{"nativewg", tunnel.StateStarting, 1},
		{"nativewg", tunnel.StateBroken, 1},
		{"kernel", tunnel.StateStarting, 1},
		{"kernel", tunnel.StateStopped, 0},
	} {
		stub := &stubTunnelSvc{
			stateFn: func(string) tunnel.StateInfo { return tunnel.StateInfo{State: tc.state} },
			getFn: func(_ context.Context, id string) (*service.TunnelWithStatus, error) {
				return &service.TunnelWithStatus{ID: id}, nil
			},
			startErr: &tunnel.AddressInUseError{Address: "10.2.0.2/32", Iface: "Wireguard2", Name: "Proton"},
		}
		h, store := newTunnelsUpdateHarness(t, stub)
		if err := store.Create(&storage.AWGTunnel{ID: "awg11", Name: "NL", Backend: tc.backend}); err != nil {
			t.Fatalf("seed: %v", err)
		}
		body, _ := json.Marshal(map[string]string{"content": "[Interface]\n"})
		rec := httptest.NewRecorder()
		h.ReplaceConf(rec, httptest.NewRequest(http.MethodPost, "/tunnels/replace?id=awg11", bytes.NewReader(body)))
		if rec.Code != http.StatusOK || stub.startCalls != tc.starts {
			t.Fatalf("%s/%v: код %d, запусков %d, ждали %d; %s", tc.backend, tc.state, rec.Code, stub.startCalls, tc.starts, rec.Body)
		}
		var resp struct {
			Data struct {
				StartError string `json:"startError"`
			} `json:"data"`
		}
		if err := json.Unmarshal(rec.Body.Bytes(), &resp); err != nil {
			t.Fatal(err)
		}
		if got := strings.Contains(resp.Data.StartError, "«Proton» (Wireguard2)"); got != (tc.starts > 0) {
			t.Fatalf("%s/%v: причина в ответе = %v: %s", tc.backend, tc.state, got, rec.Body)
		}
	}
}
