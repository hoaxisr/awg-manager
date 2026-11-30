package warpscout

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"testing"
)

type wrongCipher struct{}

func (wrongCipher) Encrypt(s string) (string, error) { return "wrong:" + s, nil }
func (wrongCipher) Decrypt(s string) (string, error) { return "", errors.New("wrong key") }

func buildTestWGConf(priv, psk, addr, dns, peerPub, endpoint string, keepalive int) string {
	var b strings.Builder
	b.WriteString("[Interface]\n")
	b.WriteString("PrivateKey = " + priv + "\n")
	if addr != "" {
		b.WriteString("Address = " + addr + "\n")
	}
	if dns != "" {
		b.WriteString("DNS = " + dns + "\n")
	}
	b.WriteString("\n[Peer]\n")
	b.WriteString("PublicKey = " + peerPub + "\n")
	if psk != "" {
		b.WriteString("PresharedKey = " + psk + "\n")
	}
	b.WriteString("AllowedIPs = 0.0.0.0/0, ::/0\n")
	b.WriteString("Endpoint = " + endpoint + "\n")
	if keepalive > 0 {
		b.WriteString("PersistentKeepalive = 15\n")
	}
	return b.String()
}

func TestParseProtonCustomConf_ValidPSKSubnetAndFilenameCountry(t *testing.T) {
	priv1, pub1, _, err := GenerateProtonKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	peerPub := testProtonPubKey(9)
	psk := testProtonPubKey(15)
	conf := buildTestWGConf(priv1, psk, "10.9.0.2/32", "10.9.0.1", peerPub, "185.10.20.30:443", 15)

	cc, err := ParseProtonCustomConf(conf, "NL-FREE#12.conf", "", "")
	if err != nil {
		t.Fatalf("ParseProtonCustomConf valid: %v", err)
	}
	if cc.PublicKey != pub1 || cc.PrivateKey != priv1 || cc.PresharedKey != psk || !cc.HasPresharedKey {
		t.Fatalf("некорректные ключи после парсинга: %+v", cc)
	}
	if cc.ExitCountry != "NL" || cc.EntryIP != "185.10.20.30" || cc.Port != 443 || cc.AddressV4 != "10.9.0.2/32" || cc.DNSV4 != "10.9.0.1" {
		t.Fatalf("некорректные метаданные конфига: %+v", cc)
	}
	if cc.Keepalive != 15 {
		t.Fatalf("keepalive=%d, want 15", cc.Keepalive)
	}

	// JSON-сериализация не должна утекать приватные ключи.
	raw, err := json.Marshal(cc)
	if err != nil {
		t.Fatal(err)
	}
	js := string(raw)
	if strings.Contains(js, priv1) || strings.Contains(js, psk) {
		t.Fatalf("JSON не должен содержать PrivateKey/PresharedKey: %s", js)
	}

	// Префикс wg- не должен превращаться в страну "WG".
	priv2, _, _, _ := GenerateProtonKeyPair()
	ccWG, err := ParseProtonCustomConf(
		buildTestWGConf(priv2, "", "10.2.0.2/32", "", testProtonPubKey(3), "185.10.20.31:51820", 0),
		"wg-home.conf", "", "",
	)
	if err != nil {
		t.Fatalf("wg-home.conf: %v", err)
	}
	if ccWG.ExitCountry != "" {
		t.Fatalf("wg- не должен определяться как страна: %q", ccWG.ExitCountry)
	}

	// Невалидный PrivateKey должен отклоняться.
	if _, err := ParseProtonCustomConf("[Interface]\nPrivateKey = bad\n[Peer]\nPublicKey = "+peerPub+"\nEndpoint = 1.2.3.4:51820\n", "", "", ""); !errors.Is(err, ErrInvalidInput) {
		t.Fatalf("ожидали ErrInvalidInput для битого PrivateKey, got=%v", err)
	}
}

func TestProtonCustomStore_EncryptedRoundTripUpdateAndDelete(t *testing.T) {
	dir := t.TempDir()
	st, err := NewStore(dir, plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	svc := New(Deps{Store: st})
	t.Cleanup(svc.Stop)

	priv1, _, _, _ := GenerateProtonKeyPair()
	priv2, _, _, _ := GenerateProtonKeyPair()
	state, err := svc.ProtonImportCustomConfigs(ProtonCustomImportRequest{
		Items: []ProtonCustomImportItem{
			{
				Filename: "NL-PLUS#1.conf",
				Conf:     buildTestWGConf(priv1, testProtonPubKey(8), "10.2.0.2/32", "10.2.0.1", testProtonPubKey(11), "198.51.100.10:51820", 0),
			},
			{
				Name:        "Germany Plus",
				ExitCountry: "DE",
				Conf:        buildTestWGConf(priv2, "", "10.3.0.2/32", "10.3.0.1", testProtonPubKey(12), "198.51.100.20:443", 0),
			},
		},
	})
	if err != nil {
		t.Fatalf("ProtonImportCustomConfigs: %v", err)
	}
	if len(state.CustomConfigs) != 2 {
		t.Fatalf("ожидали 2 конфига, got=%d", len(state.CustomConfigs))
	}

	// Повторная загрузка с тем же ключом восстанавливает секреты; с другим ключом — ставит CustomUnreadable.
	reopened, err := NewStore(dir, plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	gotList := reopened.ProtonCustomConfigs()
	if len(gotList) != 2 || gotList[0].PrivateKey != priv1 || gotList[0].PresharedKey == "" {
		t.Fatalf("расшифровка при рестарте потеряла ключи: %+v", gotList)
	}
	wrongKeyStore, err := NewStore(dir, wrongCipher{})
	if err != nil {
		t.Fatal(err)
	}
	if !wrongKeyStore.ProtonCustomUnreadable() || len(wrongKeyStore.ProtonCustomConfigs()) != 0 {
		t.Fatalf("чужой ключ обязан помечать CustomUnreadable=true")
	}

	// Update имени без ExitCountry сохраняет страну, а явная передача ExitCountry обновляет/очищает.
	id0 := state.CustomConfigs[0].ID
	id1 := state.CustomConfigs[1].ID
	if _, err := svc.ProtonUpdateCustomConfig(ProtonCustomUpdateRequest{ID: id1, Name: "DE Only"}); err != nil {
		t.Fatalf("ProtonUpdateCustomConfig omit ExitCountry: %v", err)
	}
	cc1, _ := st.FindProtonCustomConfig(id1)
	if cc1.Name != "DE Only" || cc1.ExitCountry != "DE" {
		t.Fatalf("при отсутствии exitCountry в запросе страна должна сохраняться: %+v", cc1)
	}
	uk := "uk"
	updated, err := svc.ProtonUpdateCustomConfig(ProtonCustomUpdateRequest{ID: id0, Name: "Amsterdam Plus", ExitCountry: &uk})
	if err != nil {
		t.Fatalf("ProtonUpdateCustomConfig: %v", err)
	}
	cc0, ok := st.FindProtonCustomConfig(id0)
	if !ok || cc0.Name != "Amsterdam Plus" || cc0.ExitCountry != "GB" || len(updated.CustomConfigs) != 2 {
		t.Fatalf("некорректное обновление конфига: cc=%+v", cc0)
	}
	emptyCC := ""
	if _, err := svc.ProtonUpdateCustomConfig(ProtonCustomUpdateRequest{ID: id0, ExitCountry: &emptyCC}); err != nil {
		t.Fatalf("очистка ExitCountry: %v", err)
	}
	cc0Empty, _ := st.FindProtonCustomConfig(id0)
	if cc0Empty.ExitCountry != "" {
		t.Fatalf("явный пустой exitCountry должен очищать страну: %+v", cc0Empty)
	}
	if _, err := svc.ProtonUpdateCustomConfig(ProtonCustomUpdateRequest{ID: "missing", Name: "X"}); !errors.Is(err, ErrNotFound) {
		t.Fatalf("ожидали ErrNotFound для отсутствующего ID, got=%v", err)
	}
	if _, err := svc.ProtonDeleteCustomConfig(ProtonCustomDeleteRequest{ID: id0}); err != nil {
		t.Fatalf("ProtonDeleteCustomConfig: %v", err)
	}
	if len(st.ProtonCustomConfigs()) != 1 {
		t.Fatalf("после удаления должен остаться 1 конфиг")
	}

	// Повторный импорт нерасшифрованных конфигов и ClearUnreadable очищают ProtonCustomUnreadable.
	reBadSvc := New(Deps{Store: wrongKeyStore})
	t.Cleanup(reBadSvc.Stop)
	// Импортируем тот же endpoint DE (id1): wrongKeyStore заменит битую запись DE и снимет CustomUnreadable? Одной замены для DE мало, так как остался NL или только 1 в wrongKeyStore!
	// На диске dir остался только id1 (198.51.100.20:443). Открываем его заново с wrongCipher и переимпортируем 198.51.100.20:443 -> unreadable должен сброситься в false!
	badOnlyStore, err := NewStore(dir, wrongCipher{})
	if err != nil {
		t.Fatal(err)
	}
	if !badOnlyStore.ProtonCustomUnreadable() {
		t.Fatal("ожидали Unreadable=true после открытия с wrongCipher")
	}
	badSvc := New(Deps{Store: badOnlyStore})
	t.Cleanup(badSvc.Stop)
	privRe, _, _, _ := GenerateProtonKeyPair()
	reState, err := badSvc.ProtonImportCustomConfigs(ProtonCustomImportRequest{
		Items: []ProtonCustomImportItem{
			{Name: "DE Reimported", ExitCountry: "DE", Conf: buildTestWGConf(privRe, "", "10.3.0.2/32", "10.3.0.1", testProtonPubKey(12), "198.51.100.20:443", 0)},
		},
	})
	if err != nil {
		t.Fatalf("повторный импорт поверх unreadable: %v", err)
	}
	if reState.CustomUnreadable || len(reState.CustomConfigs) != 1 {
		t.Fatalf("после переимпорта единственного endpoint customUnreadable должен сброситься без дубля: %+v", reState)
	}
	// И для произвольного чужого конфига ClearUnreadable=true должен сбрасывать флаг unreadable.
	dir2 := t.TempDir()
	stClear, _ := NewStore(dir2, plainCipher{})
	svcClearSeed := New(Deps{Store: stClear})
	_, _ = svcClearSeed.ProtonImportCustomConfigs(ProtonCustomImportRequest{
		Items: []ProtonCustomImportItem{{Name: "Old", Conf: buildTestWGConf(priv2, "", "10.2.0.2/32", "10.2.0.1", testProtonPubKey(13), "198.51.100.99:51820", 0)}},
	})
	svcClearSeed.Stop()
	badClearStore, _ := NewStore(dir2, wrongCipher{})
	badClearSvc := New(Deps{Store: badClearStore})
	t.Cleanup(badClearSvc.Stop)
	clearedState, err := badClearSvc.ProtonDeleteCustomConfig(ProtonCustomDeleteRequest{ClearUnreadable: true})
	if err != nil || clearedState.CustomUnreadable {
		t.Fatalf("ClearUnreadable=true должен очищать повреждённые записи: err=%v state=%+v", err, clearedState)
	}
}

func TestProtonCustomExport_And_ApplyCreateCascadeAndSwap(t *testing.T) {
	s, _, tun, pr := newTestService(t)
	pr.mu.Lock()
	pr.def = TraceResult{IP: "185.10.2.2", Colo: "FRA", Loc: "DE", Warp: "off"}
	pr.mu.Unlock()
	priv1, pub1, _, _ := GenerateProtonKeyPair()
	priv2, pub2, _, _ := GenerateProtonKeyPair()
	psk1 := testProtonPubKey(21)
	psk2 := testProtonPubKey(22)
	peer1 := testProtonPubKey(31)
	peer2 := testProtonPubKey(32)

	st, err := s.ProtonImportCustomConfigs(ProtonCustomImportRequest{
		Items: []ProtonCustomImportItem{
			{
				Name:        "NL Plus",
				ExitCountry: "NL",
				Conf:        buildTestWGConf(priv1, psk1, "10.2.0.2/32", "10.2.0.1", peer1, "185.10.1.1:51820", 15),
			},
			{
				Name:        "DE Plus",
				ExitCountry: "DE",
				Conf:        buildTestWGConf(priv2, psk2, "10.4.0.2/32", "10.4.0.1", peer2, "185.10.2.2:443", 0),
			},
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	id1, id2 := st.CustomConfigs[0].ID, st.CustomConfigs[1].ID

	// Export custom конфига сохраняет PSK и каскадный MTU 1220.
	exp, err := s.ProtonExport(context.Background(), ProtonExportRequest{
		Source:         ProtonSourceCustom,
		CustomConfigID: id1,
		Port:           4500,
		Protocol:       ProtocolAWG,
		MTU:            NestedWarpMTU,
	})
	if err != nil {
		t.Fatalf("ProtonExport custom: %v", err)
	}
	for _, want := range []string{"MTU = 1220", "PrivateKey = " + priv1, "PresharedKey = " + psk1, "Endpoint = 185.10.1.1:4500"} {
		if !strings.Contains(exp.Content, want) {
			t.Fatalf("экспорт custom не содержит %q:\n%s", want, exp.Content)
		}
	}

	// Create поверх внешнего WARP (awg10 из newTestService) без Free-аккаунта.
	res, err := s.ProtonApply(context.Background(), ProtonApplyRequest{
		Action:          "create",
		Source:          ProtonSourceCustom,
		CustomConfigID:  id1,
		Mode:            TargetNative,
		Protocol:        ProtocolAWG,
		ViaMode:         TargetNative,
		ViaID:           "awg10",
		EnableAutopilot: true,
	})
	if err != nil {
		t.Fatalf("ProtonApply create custom: %v", err)
	}
	if res.Tunnel == nil || len(tun.created) == 0 {
		t.Fatalf("туннель не создан: %+v", res)
	}
	createdConf := tun.created[len(tun.created)-1]
	if !strings.Contains(createdConf, "MTU = 1220") || !strings.Contains(createdConf, "PresharedKey = "+psk1) {
		t.Fatalf("созданный каскадный custom-конфиг неверен:\n%s", createdConf)
	}
	recs := s.d.Store.ProtonTunnels()
	if len(recs) != 1 || recs[0].Source != ProtonSourceCustom || recs[0].CustomConfigID != id1 || recs[0].PublicKey != pub1 {
		t.Fatalf("запись ProtonTunnels неверна: %+v", recs)
	}
	cfg := s.d.Store.Config()
	if len(cfg.Profiles) != 1 || cfg.Profiles[0].ProtonSource != ProtonSourceCustom || len(cfg.Profiles[0].Filters.AllowedCountries) != 0 {
		t.Fatalf("при >=2 custom конфигах профиль должен иметь ProtonSourceCustom без жёсткой привязки к одной стране: %+v", cfg.Profiles)
	}

	// Подменим созданный туннель на конфиг #2 (DE) — обязаны передаться новые PrivateKey, AddressV4, DNSV4, PSK, PeerPublicKey.
	tun.mu.Lock()
	tun.refs[key(TargetNative, res.Tunnel.ID)].LocalPublicKey = pub1
	tun.refs[key(TargetNative, res.Tunnel.ID)].ViaIface = "nwg1"
	tun.mu.Unlock()

	_, err = s.ProtonApply(context.Background(), ProtonApplyRequest{
		Action:         "swap",
		Source:         ProtonSourceCustom,
		CustomConfigID: id2,
		Mode:           TargetNative,
		TargetID:       res.Tunnel.ID,
		Protocol:       ProtocolAWG,
	})
	if err != nil {
		t.Fatalf("ProtonApply swap custom: %v", err)
	}
	if len(tun.swapOpts) == 0 {
		t.Fatal("SwapOptions не зафиксированы")
	}
	lastSwap := tun.swapOpts[len(tun.swapOpts)-1]
	if lastSwap.PrivateKey != priv2 || lastSwap.AddressV4 != "10.4.0.2/32" || lastSwap.DNSV4 != "10.4.0.1" ||
		lastSwap.PresharedKey != psk2 || !lastSwap.SetPresharedKey || lastSwap.PeerPublicKey != peer2 {
		t.Fatalf("swap custom не передал клиентские ключи/адрес/DNS/PSK: %+v", lastSwap)
	}
	rec, ok := s.d.Store.FindProtonTunnel(TargetNative, res.Tunnel.ID)
	if !ok || rec.CustomConfigID != id2 || rec.PublicKey != pub2 || rec.ExitCountry != "DE" {
		t.Fatalf("после swap метаданные туннеля не обновились: %+v", rec)
	}
}

func TestWatchdog_ProtonCustomPoolRotationAndSingleConfigPortFallback(t *testing.T) {
	// 1. Авторотация по пулу из 2 личных конфигов без Free-аккаунта.
	s, _, tun, pr := newTestService(t)
	priv1, pub1, _, _ := GenerateProtonKeyPair()
	priv2, pub2, _, _ := GenerateProtonKeyPair()
	peer1 := testProtonPubKey(41)
	peer2 := testProtonPubKey(42)
	psk2 := testProtonPubKey(43)

	st, err := s.ProtonImportCustomConfigs(ProtonCustomImportRequest{
		Items: []ProtonCustomImportItem{
			{Name: "NL#1", ExitCountry: "NL", Conf: buildTestWGConf(priv1, "", "10.2.0.2/32", "10.2.0.1", peer1, "185.20.1.1:51820", 0)},
			{Name: "SE#2", ExitCountry: "SE", Conf: buildTestWGConf(priv2, psk2, "10.5.0.2/32", "10.5.0.1", peer2, "185.20.2.2:443", 0)},
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	id1, id2 := st.CustomConfigs[0].ID, st.CustomConfigs[1].ID

	tun.mu.Lock()
	tun.refs[key(TargetNative, "awg21")] = &TunnelRef{
		Mode: TargetNative, ID: "awg21", Name: "NL#1", Iface: "nwg2",
		Endpoint: "185.20.1.1:51820", PeerPublicKey: peer1, LocalPublicKey: pub1,
		ViaMode: TargetNative, ViaTunnelID: "awg10", ViaIface: "nwg1", ViaRunning: true,
		IsProton: true, Running: true,
	}
	tun.mu.Unlock()
	if err := s.d.Store.UpsertProtonTunnel(ProtonTunnelRecord{
		TunnelMode: TargetNative, TunnelID: "awg21", Source: ProtonSourceCustom, CustomConfigID: id1,
		PublicKey: pub1, ServerID: id1, ServerName: "NL#1", ExitCountry: "NL", Port: 51820,
	}); err != nil {
		t.Fatal(err)
	}
	pr.mu.Lock()
	pr.queue = []TraceResult{{Warp: "off"}}
	pr.fn = func(string) (TraceResult, error) {
		tun.mu.Lock()
		ep := tun.refs[key(TargetNative, "awg21")].Endpoint
		tun.mu.Unlock()
		if ep == "185.20.1.1:51820" {
			return TraceResult{}, errors.New("nl#1 down")
		}
		return TraceResult{IP: "185.20.2.2", Colo: "ARN", Loc: "SE", Warp: "off"}, nil
	}
	pr.mu.Unlock()

	p := normalizeProfile(Profile{
		ID: "p-custom", Name: "Proton Pool", Provider: ProviderProton, ProtonSource: ProtonSourceCustom,
		Enabled: true, TargetMode: TargetNative, TargetID: "awg21",
		CheckIntervalSec: 15, FailThreshold: 1, CooldownSec: 1,
		Filters: Filters{Protocol: ProtocolAWG},
	})
	cfg := s.d.Store.Config()
	cfg.ProfileMode = ProfileModeSingle
	cfg.ActiveProfileID = p.ID
	cfg.Profiles = []Profile{p}
	if err := s.d.Store.SetConfig(cfg); err != nil {
		t.Fatal(err)
	}

	s.checkOnce(context.Background(), p, &watcherState{})
	if len(tun.swapOpts) == 0 || tun.swaps[0] != "185.20.2.2:443" {
		t.Fatalf("ожидали переключение на SE#2 (185.20.2.2:443), swaps=%v", tun.swaps)
	}
	opts := tun.swapOpts[0]
	if opts.PrivateKey != priv2 || opts.PrevPrivateKey != priv1 || opts.PresharedKey != psk2 || opts.AddressV4 != "10.5.0.2/32" {
		t.Fatalf("watchdog swap custom должен передавать новые и прежние клиентские секреты: %+v", opts)
	}
	rec, _ := s.d.Store.FindProtonTunnel(TargetNative, "awg21")
	if rec.CustomConfigID != id2 || rec.PublicKey != pub2 {
		t.Fatalf("watchdog должен обновить активный CustomConfigID/PublicKey: %+v", rec)
	}

	// 2. Один конфиг через ProtonApply(EnableAutopilot: true, Port: 51820, Filters.Ports: nil) —
	// режим «Авто» НЕ должен закреплять 51820, и при сбое 51820 перебирает 443.
	s2, _, tun2, pr2 := newTestService(t)
	privSingle, pubSingle, _, _ := GenerateProtonKeyPair()
	peerSingle := testProtonPubKey(51)
	st2, err := s2.ProtonImportCustomConfigs(ProtonCustomImportRequest{
		Items: []ProtonCustomImportItem{
			{Name: "CH Single", ExitCountry: "CH", Conf: buildTestWGConf(privSingle, "", "10.2.0.2/32", "10.2.0.1", peerSingle, "185.30.1.1:51820", 15)},
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	pr2.mu.Lock()
	pr2.def = TraceResult{IP: "185.30.1.1", Colo: "ZRH", Loc: "CH", Warp: "off"}
	pr2.mu.Unlock()
	applySingle, err := s2.ProtonApply(context.Background(), ProtonApplyRequest{
		Action:          "create",
		Source:          ProtonSourceCustom,
		CustomConfigID:  st2.CustomConfigs[0].ID,
		Port:            51820,
		Mode:            TargetNative,
		Protocol:        ProtocolAWG,
		ViaMode:         TargetNative,
		ViaID:           "awg10",
		EnableAutopilot: true,
		Filters:         &Filters{Protocol: ProtocolAWG},
	})
	if err != nil {
		t.Fatalf("ProtonApply create single custom: %v", err)
	}
	tun2.mu.Lock()
	createdRef := tun2.refs[key(TargetNative, applySingle.Tunnel.ID)]
	createdRef.LocalPublicKey = pubSingle
	createdRef.Endpoint = "185.30.1.1:51820"
	createdRef.PeerPublicKey = peerSingle
	createdRef.ViaRunning = true
	tun2.mu.Unlock()
	cfg2 := s2.d.Store.Config()
	if len(cfg2.Profiles) != 1 || len(cfg2.Profiles[0].Filters.Ports) != 0 {
		t.Fatalf("ProtonApply без закрепления порта обязан оставлять Filters.Ports пустым для фолбэка портов: %+v", cfg2.Profiles)
	}
	pr2.mu.Lock()
	pr2.def = TraceResult{Warp: "off"}
	pr2.queue = nil
	pr2.fn = func(string) (TraceResult, error) {
		tun2.mu.Lock()
		ep := tun2.refs[key(TargetNative, applySingle.Tunnel.ID)].Endpoint
		tun2.mu.Unlock()
		if strings.HasSuffix(ep, ":51820") {
			return TraceResult{}, errors.New("udp 51820 blocked")
		}
		return TraceResult{IP: "185.30.1.1", Colo: "ZRH", Loc: "CH", Warp: "off"}, nil
	}
	pr2.mu.Unlock()
	ws2 := &watcherState{}
	for i := 0; i < cfg2.Profiles[0].FailThreshold; i++ {
		s2.checkOnce(context.Background(), cfg2.Profiles[0], ws2)
	}
	if len(tun2.swaps) == 0 || tun2.swaps[0] != "185.30.1.1:443" {
		t.Fatalf("для одного личного конфига через ProtonApply ожидали перебор порта 51820 -> 443, swaps=%v", tun2.swaps)
	}

	// 3. R5 [Medium]: >= 5 конфигов на порту 51820 в режиме «Авто» не должны съедать весь лимит
	// в 5 попыток только портом 51820 — перебор обязан дойти до 443.
	s3, _, tun3, pr3 := newTestService(t)
	var bulkItems []ProtonCustomImportItem
	for i := 1; i <= 6; i++ {
		pr, _, _, _ := GenerateProtonKeyPair()
		bulkItems = append(bulkItems, ProtonCustomImportItem{
			Name:        fmt.Sprintf("NL#%d", i),
			ExitCountry: "NL",
			Conf:        buildTestWGConf(pr, "", fmt.Sprintf("10.20.%d.2/32", i), fmt.Sprintf("10.20.%d.1", i), testProtonPubKey(60+byte(i)), fmt.Sprintf("185.40.%d.1:51820", i), 25),
		})
	}
	stBulk, err := s3.ProtonImportCustomConfigs(ProtonCustomImportRequest{Items: bulkItems})
	if err != nil {
		t.Fatal(err)
	}
	tun3.mu.Lock()
	tun3.refs[key(TargetNative, "awg22")] = &TunnelRef{
		Mode: TargetNative, ID: "awg22", Name: "NL#1", Iface: "nwg2",
		Endpoint: "185.40.1.1:51820", PeerPublicKey: testProtonPubKey(61), LocalPublicKey: stBulk.CustomConfigs[0].PublicKey,
		ViaMode: TargetNative, ViaTunnelID: "awg10", ViaIface: "nwg1", ViaRunning: true,
		IsProton: true, Running: true,
	}
	tun3.mu.Unlock()
	if err := s3.d.Store.UpsertProtonTunnel(ProtonTunnelRecord{
		TunnelMode: TargetNative, TunnelID: "awg22", Source: ProtonSourceCustom, CustomConfigID: stBulk.CustomConfigs[0].ID,
		PublicKey: stBulk.CustomConfigs[0].PublicKey, ServerID: stBulk.CustomConfigs[0].ID, ServerName: "NL#1", ExitCountry: "NL", Port: 51820,
	}); err != nil {
		t.Fatal(err)
	}
	pr3.mu.Lock()
	pr3.queue = []TraceResult{{Warp: "off"}}
	pr3.fn = func(string) (TraceResult, error) {
		tun3.mu.Lock()
		ep := tun3.swaps[len(tun3.swaps)-1]
		tun3.mu.Unlock()
		if strings.HasSuffix(ep, ":51820") {
			return TraceResult{}, errors.New("udp 51820 blocked across all 6 servers")
		}
		return TraceResult{IP: endpointHost(ep), Colo: "AMS", Loc: "NL", Warp: "off"}, nil
	}
	pr3.mu.Unlock()
	pBulk := normalizeProfile(Profile{
		ID: "p-bulk", Name: "Proton Bulk", Provider: ProviderProton, ProtonSource: ProtonSourceCustom,
		Enabled: true, TargetMode: TargetNative, TargetID: "awg22",
		CheckIntervalSec: 15, FailThreshold: 1, CooldownSec: 1,
		Filters: Filters{Protocol: ProtocolAWG},
	})
	cfg3 := s3.d.Store.Config()
	cfg3.ProfileMode = ProfileModeSingle
	cfg3.ActiveProfileID = pBulk.ID
	cfg3.Profiles = []Profile{pBulk}
	if err := s3.d.Store.SetConfig(cfg3); err != nil {
		t.Fatal(err)
	}
	s3.checkOnce(context.Background(), pBulk, &watcherState{})
	if len(tun3.swaps) == 0 || !strings.HasSuffix(tun3.swaps[len(tun3.swaps)-1], ":443") {
		t.Fatalf("при 6 конфигах на 51820 перебор Авто обязан дойти до :443 вместо исчерпания 5 попыток на :51820, swaps=%v", tun3.swaps)
	}
}

func TestApplyProtonCandidateSwapOpts_SharedLocalKeyUpdatesAddressDNSAndKeepalive(t *testing.T) {
	privShared, pubShared, _, err := GenerateProtonKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	peerNew := testProtonPubKey(77)
	cand := customConfigToCandidate(ProtonCustomConfig{
		ID:            "cc-shared",
		Name:          "Shared Key DE",
		ExitCountry:   "DE",
		PrivateKey:    privShared,
		PublicKey:     pubShared,
		PresharedKey:  testProtonPubKey(78),
		AddressV4:     "10.9.0.2/32",
		DNSV4:         "10.9.0.1",
		PeerPublicKey: peerNew,
		EntryIP:       "185.40.1.1",
		Port:          443,
		Keepalive:     15,
	}, 443, "185.40.1.1:443")

	cur := &TunnelRef{
		Mode:           TargetNative,
		ID:             "awg30",
		LocalPublicKey: pubShared,
		AddressV4:      "10.2.0.2",
	}
	prev := protonSecretsSnapshot{
		PrivateKey: privShared,
		AddressV4:  "10.2.0.2/32",
		DNSV4:      "10.2.0.1",
		Keepalive:  25,
	}
	opts, err := applyProtonCandidateSwapOpts(SwapOptions{Protocol: ProtocolAWG}, cand, cur, prev, TargetNative)
	if err != nil {
		t.Fatalf("applyProtonCandidateSwapOpts shared key: %v", err)
	}
	if opts.AddressV4 != "10.9.0.2/32" || opts.PrevAddressV4 != "10.2.0.2/32" ||
		opts.DNSV4 != "10.9.0.1" || !opts.SetDNS || opts.PrevDNSV4 != "10.2.0.1" ||
		opts.Keepalive != 15 || opts.PrevKeepalive != 25 || !opts.SetPresharedKey {
		t.Fatalf("при одинаковом клиентском ключе должны обновляться AddressV4/DNSV4/Keepalive/PSK и Prev*: %+v", opts)
	}
}

func TestLookupCurrentProtonSecrets_SharedLocalKeyMatchesPeerAndFailsClosedOnDeletedPeer(t *testing.T) {
	s, _, _, _ := newTestService(t)
	privShared, pubShared, _, err := GenerateProtonKeyPair()
	if err != nil {
		t.Fatal(err)
	}
	peerA, peerB, peerDeleted := testProtonPubKey(81), testProtonPubKey(82), testProtonPubKey(83)
	pskA, pskB := testProtonPubKey(84), testProtonPubKey(85)
	if _, err := s.ProtonImportCustomConfigs(ProtonCustomImportRequest{
		Items: []ProtonCustomImportItem{
			{Name: "A", ExitCountry: "NL", Conf: buildTestWGConf(privShared, pskA, "10.2.0.2/32", "10.2.0.1", peerA, "185.1.1.1:51820", 25)},
			{Name: "B", ExitCountry: "DE", Conf: buildTestWGConf(privShared, pskB, "10.9.0.2/32", "10.9.0.1", peerB, "185.2.2.2:443", 15)},
		},
	}); err != nil {
		t.Fatal(err)
	}

	// Без CustomConfigID (например системный туннель): должен найти именно конфиг B, а не первый A с тем же PublicKey.
	snapB := s.lookupCurrentProtonSecrets(&TunnelRef{
		Mode: TargetSystem, ID: "Wireguard7", LocalPublicKey: pubShared, PeerPublicKey: peerB, Endpoint: "185.2.2.2:443", AddressV4: "10.9.0.2",
	}, ProtonTunnelRecord{})
	if snapB.PrivateKey != privShared || snapB.PresharedKey != pskB || snapB.DNSV4 != "10.9.0.1" || snapB.AddressV4 != "10.9.0.2/32" || snapB.Keepalive != 15 {
		t.Fatalf("ожидали секреты конфига B, got=%+v", snapB)
	}

	// Если конфиг пира удалён (peerDeleted нет в пуле): берём только PrivateKey (он один на PublicKey), но НЕ секреты конфига A!
	snapDeleted := s.lookupCurrentProtonSecrets(&TunnelRef{
		Mode: TargetSystem, ID: "Wireguard7", LocalPublicKey: pubShared, PeerPublicKey: peerDeleted, Endpoint: "185.9.9.9:51820", AddressV4: "10.2.0.2",
	}, ProtonTunnelRecord{})
	if snapDeleted.PrivateKey != privShared || snapDeleted.PresharedKey != "" || snapDeleted.DNSV4 != "" || snapDeleted.AddressV4 != "" || snapDeleted.Keepalive != 0 {
		t.Fatalf("при неизвестном пире нельзя подставлять чужие PSK/DNS/Address/Keepalive, got=%+v", snapDeleted)
	}

	// R3 #2: IPv6 [Peer] Endpoint корректно извлекается без обрезки по первому ':'.
	if got := endpointHost("[2001:0db8::1]:51820"); got != "2001:db8::1" {
		t.Fatalf("endpointHost IPv6: want 2001:db8::1, got %q", got)
	}
	peerV6 := testProtonPubKey(89)
	stV6, err := s.ProtonImportCustomConfigs(ProtonCustomImportRequest{
		Items: []ProtonCustomImportItem{
			{Name: "IPv6 Node", ExitCountry: "CH", Conf: buildTestWGConf(privShared, pskB, "10.12.0.2/32", "10.12.0.1", peerV6, "[2001:0db8::1]:51820", 25)},
		},
	})
	if err != nil {
		t.Fatalf("ProtonImportCustomConfigs IPv6: %v", err)
	}
	filtered := filterProtonCustomConfigs(s.d.Store.ProtonCustomConfigs(), []string{"CH"}, []string{"[2001:db8::1]:51820"}, "")
	if len(filtered) != 0 {
		t.Fatalf("IPv6 endpoint обязан исключаться в filterProtonCustomConfigs, remained=%+v", filtered)
	}
	matchedV6, specificV6, okV6 := s.d.Store.MatchProtonCustomConfig(pubShared, peerV6, "[2001:db8::1]:51820", "10.12.0.2")
	if !okV6 || !specificV6 || matchedV6.ID != stV6.CustomConfigs[len(stV6.CustomConfigs)-1].ID {
		t.Fatalf("MatchProtonCustomConfig IPv6 обязан находить exact match: ok=%v spec=%v id=%q", okV6, specificV6, matchedV6.ID)
	}
}

func TestWatchdog_LegacyEmptyProviderCustomProtonWithoutFreeAccount(t *testing.T) {
	dir := t.TempDir()
	store, err := NewStore(dir, plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	tun := &fakeTunnels{refs: map[string]*TunnelRef{}}
	pr := &fakeProber{}
	s := New(Deps{
		Store:   store,
		Tunnels: tun,
		Prober:  pr,
		WAN:     func(context.Context) (string, bool) { return "eth3", true },
	})
	t.Cleanup(s.Stop)

	priv1, pub1, _, _ := GenerateProtonKeyPair()
	priv2, _, _, _ := GenerateProtonKeyPair()
	peer1 := testProtonPubKey(91)
	peer2 := testProtonPubKey(92)
	_, err = s.ProtonImportCustomConfigs(ProtonCustomImportRequest{
		Items: []ProtonCustomImportItem{
			{Name: "C1", ExitCountry: "NL", Conf: buildTestWGConf(priv1, "", "10.2.0.2/32", "10.2.0.1", peer1, "185.40.1.1:51820", 15)},
			{Name: "C2", ExitCountry: "DE", Conf: buildTestWGConf(priv2, "", "10.4.0.2/32", "10.4.0.1", peer2, "185.40.2.2:443", 25)},
		},
	})
	if err != nil {
		t.Fatal(err)
	}
	tun.mu.Lock()
	tun.refs[key(TargetNative, "p-legacy")] = &TunnelRef{
		Mode:           TargetNative,
		ID:             "p-legacy",
		Name:           "Legacy Proton",
		Iface:          "nwg7",
		Endpoint:       "185.40.1.1:51820",
		AddressV4:      "10.2.0.2/32",
		LocalPublicKey: pub1,
		PeerPublicKey:  peer1,
		IsProton:       true,
		Running:        true,
	}
	tun.mu.Unlock()
	_ = s.d.Store.UpsertProtonTunnel(ProtonTunnelRecord{
		TunnelMode: TargetNative,
		TunnelID:   "p-legacy",
		Source:     ProtonSourceCustom,
		PublicKey:  pub1,
	})
	p := Profile{
		ID:               "wp-legacy-custom",
		Name:             "Legacy Custom",
		Provider:         "", // legacy profile without Provider set
		Enabled:          true,
		TargetMode:       TargetNative,
		TargetID:         "p-legacy",
		Filters:          Filters{Protocol: ProtocolAWG},
		CheckIntervalSec: 30,
		FailThreshold:    1,
		CooldownSec:      0,
	}
	cfg := s.d.Store.Config()
	cfg.Profiles = []Profile{p}
	_ = s.d.Store.SetConfig(cfg)

	pr.mu.Lock()
	pr.def = TraceResult{IP: "185.40.2.2", Colo: "FRA", Loc: "DE", Warp: "off"}
	pr.queue = []TraceResult{}
	calls := 0
	pr.fn = func(string) (TraceResult, error) {
		calls++
		if calls == 1 {
			return TraceResult{}, errors.New("probe failed")
		}
		return TraceResult{IP: "185.40.2.2", Colo: "FRA", Loc: "DE", Warp: "off"}, nil
	}
	pr.mu.Unlock()

	ws := &watcherState{}
	s.checkOnce(context.Background(), p, ws)
	for _, info := range s.WatchedTunnels() {
		if info.ProfileID == p.ID && info.State == WatchNoAccount {
			t.Fatalf("legacy профиль custom-Proton без Free аккаунта не должен падать в WatchNoAccount: %+v", info)
		}
	}
	tun.mu.Lock()
	swaps := append([]string(nil), tun.swaps...)
	tun.mu.Unlock()
	if len(swaps) != 1 || swaps[0] != "185.40.2.2:443" {
		t.Fatalf("ожидали переключение на второй custom конфиг C2, got swaps=%v", swaps)
	}
}

func TestProtonApply_DeletedCustomPSKToFreeClearsPSK(t *testing.T) {
	privFree, pubFree, _, _ := GenerateProtonKeyPair()
	_, pubDeleted, _, _ := GenerateProtonKeyPair()
	peerDeleted := testProtonPubKey(93)
	peerFree := testProtonPubKey(94)

	opts, err := applyProtonCandidateSwapOpts(
		SwapOptions{Protocol: ProtocolAWG},
		protonAttemptCandidate{
			Source:         ProtonSourceFree,
			Server:         ProtonServer{ID: "free-1", Name: "NL-FREE#1", PublicKey: peerFree, EntryIP: "185.107.56.10", ExitCountry: "NL"},
			Endpoint:       "185.107.56.10:51820",
			Port:           51820,
			PrivateKey:     privFree,
			LocalPublicKey: pubFree,
			AddressV4:      "10.2.0.2/32",
			DNSV4:          "10.2.0.1",
			Keepalive:      25,
		},
		&TunnelRef{
			Mode:           TargetNative,
			ID:             "p-old",
			LocalPublicKey: pubDeleted,
			PeerPublicKey:  peerDeleted,
			AddressV4:      "10.2.0.2/32",
		},
		protonSecretsSnapshot{}, // old custom config already deleted
		TargetNative,
	)
	if err != nil {
		t.Fatalf("applyProtonCandidateSwapOpts: %v", err)
	}
	if !opts.SetPresharedKey || opts.PresharedKey != "" {
		t.Fatalf("переход с удалённого custom-туннеля на Free обязан принудительно очищать PSK: %+v", opts)
	}
}

func TestWatchdog_ProtonCustomRollbackPreservesCommittedAndPartialSystem(t *testing.T) {
	priv0, pub0, _, _ := GenerateProtonKeyPair()
	priv1, pub1, _, _ := GenerateProtonKeyPair()
	priv2, _, _, _ := GenerateProtonKeyPair()
	peer0 := testProtonPubKey(95)
	peer1 := testProtonPubKey(96)
	peer2 := testProtonPubKey(97)
	psk0 := testProtonPubKey(98)

	// Subcase A: Attempt #1 commits SwapEndpoint (DNS1, KA=15) then fails probe;
	// Attempt #2 fails inside SwapEndpoint (KA=30, DNS2). Rollback must use Attempt #1's PrevKeepalive=15
	// and clear DNS1 (not only DNS2).
	dir := t.TempDir()
	store, err := NewStore(dir, plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	curRef := TunnelRef{
		Mode:           TargetSystem,
		ID:             "Wireguard8",
		Name:           "Sys Proton",
		Iface:          "Wireguard8",
		Endpoint:       "185.50.0.1:51820",
		AddressV4:      "10.2.0.2/32",
		LocalPublicKey: pub0,
		PeerPublicKey:  peer0,
		IsProton:       true,
		Running:        true,
	}
	var swapCalls []SwapOptions
	swapCallIdx := 0
	ops := &fakeProtonTunnelOps{
		listFn: func() []TunnelRef { return []TunnelRef{curRef} },
		getFn:  func(TargetMode, string) (*TunnelRef, error) { cp := curRef; return &cp, nil },
		swapFn: func(_ TargetMode, _ string, ep string, opts SwapOptions) error {
			swapCalls = append(swapCalls, opts)
			swapCallIdx++
			if swapCallIdx == 1 {
				curRef.Endpoint = ep
				curRef.PeerPublicKey = opts.PeerPublicKey
				curRef.AddressV4 = opts.AddressV4
				if lp, err := PublicKeyOf(opts.PrivateKey); err == nil {
					curRef.LocalPublicKey = lp
				}
				return nil
			}
			if ep != "185.50.0.1:51820" {
				return errors.New("subsequent attempt failed before touching interface")
			}
			curRef.Endpoint = ep
			curRef.PeerPublicKey = opts.PeerPublicKey
			curRef.AddressV4 = opts.AddressV4
			curRef.LocalPublicKey = pub0
			return nil
		},
	}
	s := New(Deps{
		Store:   store,
		Tunnels: ops,
		Prober:  &fakeProtonProber{fn: func(string) (TraceResult, error) { return TraceResult{}, errors.New("probe down") }},
		WAN:     func(context.Context) (string, bool) { return "eth3", true },
	})
	t.Cleanup(s.Stop)

	if _, err := s.ProtonImportCustomConfigs(ProtonCustomImportRequest{
		Items: []ProtonCustomImportItem{
			{Name: "C0", ExitCountry: "NL", Conf: buildTestWGConf(priv0, psk0, "10.2.0.2/32", "10.2.0.1", peer0, "185.50.0.1:51820", 20)},
			{Name: "C1", ExitCountry: "DE", Conf: buildTestWGConf(priv1, "", "10.3.0.2/32", "10.3.0.1", peer1, "185.50.1.1:51820", 15)},
			{Name: "C2", ExitCountry: "CH", Conf: buildTestWGConf(priv2, "", "10.4.0.2/32", "10.4.0.1", peer2, "185.50.2.2:443", 30)},
		},
	}); err != nil {
		t.Fatal(err)
	}
	p := Profile{
		ID:               "wp-rb",
		Name:             "RB",
		Provider:         ProviderProton,
		ProtonSource:     ProtonSourceCustom,
		Enabled:          true,
		TargetMode:       TargetSystem,
		TargetID:         "Wireguard8",
		Filters:          Filters{Protocol: ProtocolWG},
		CheckIntervalSec: 30,
		FailThreshold:    1,
		CooldownSec:      0,
	}
	cfg := s.d.Store.Config()
	cfg.Profiles = []Profile{p}
	_ = s.d.Store.SetConfig(cfg)
	_ = s.d.Store.UpsertProtonTunnel(ProtonTunnelRecord{
		TunnelMode: TargetSystem, TunnelID: "Wireguard8", Source: ProtonSourceCustom, PublicKey: pub0,
	})

	ws := &watcherState{}
	s.checkOnce(context.Background(), p, ws)
	if len(swapCalls) < 3 {
		t.Fatalf("ожидали 2 попытки + откат, got %d calls: %+v", len(swapCalls), swapCalls)
	}
	rb := swapCalls[len(swapCalls)-1]
	if rb.PrevKeepalive != 15 || !strings.Contains(rb.PrevDNSV4, "10.3.0.1") || rb.PrivateKey != priv0 || rb.PresharedKey != psk0 {
		t.Fatalf("откат после ошибки 2-й попытки обязан использовать PrevKeepalive=15 и PrevDNSV4 10.3.0.1 от закоммиченной попытки: %+v", rb)
	}

	// Subcase B: candidate attempts partially mutate LocalPublicKey/AddressV4 (as in swapSystem applyClientIdentity)
	// and fail before changing Endpoint/PeerPublicKey — rollback must still fire via attemptedLocalKeys!
	curRef.Endpoint = "185.50.0.1:51820"
	curRef.PeerPublicKey = peer0
	curRef.LocalPublicKey = pub0
	curRef.AddressV4 = "10.2.0.2/32"
	swapCalls = nil
	rollbackCalls := 0
	ops.swapFn = func(_ TargetMode, _ string, ep string, opts SwapOptions) error {
		swapCalls = append(swapCalls, opts)
		if ep != "185.50.0.1:51820" {
			// Simulate partial applyClientIdentity mutation (Endpoint & PeerPublicKey unchanged)
			if lp, lerr := PublicKeyOf(opts.PrivateKey); lerr == nil {
				curRef.LocalPublicKey = lp
			} else {
				curRef.LocalPublicKey = pub1
			}
			curRef.AddressV4 = opts.AddressV4
			return errors.New("simulated applySystemPeer failure")
		}
		rollbackCalls++
		curRef.LocalPublicKey = pub0
		curRef.AddressV4 = opts.AddressV4
		curRef.Endpoint = ep
		curRef.PeerPublicKey = opts.PeerPublicKey
		return nil
	}
	wsB := &watcherState{}
	s.checkOnce(context.Background(), p, wsB)
	if rollbackCalls != 1 || len(swapCalls) < 3 || curRef.LocalPublicKey != pub0 || curRef.AddressV4 != "10.2.0.2/32" {
		t.Fatalf("частичная мутация LocalPublicKey/AddressV4 обязана триггерить ровно 1 откат: rollback=%d calls=%d ref=%+v", rollbackCalls, len(swapCalls), curRef)
	}
}

func TestWatchdog_ProtonCustomKeyReuseAndDeletedAddrPartialRollback(t *testing.T) {
	priv0, pub0, _, _ := GenerateProtonKeyPair()
	priv1, _, _, _ := GenerateProtonKeyPair()
	peer0 := testProtonPubKey(101)
	peer1 := testProtonPubKey(102)
	peer2 := testProtonPubKey(103)

	// Subcase A: C0(priv0, DNS0) -> C1(priv1, DNS1) commits then fails probe ->
	// C2 reuses priv0 with DNS2. C2 MUST receive PrivateKey=priv0 and PrevDNSV4=10.3.0.1!
	dir := t.TempDir()
	store, err := NewStore(dir, plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	curRef := TunnelRef{
		Mode:           TargetSystem,
		ID:             "Wireguard9",
		Name:           "Sys Reuse",
		Iface:          "Wireguard9",
		Endpoint:       "185.60.0.1:51820",
		AddressV4:      "10.2.0.2/32",
		LocalPublicKey: pub0,
		PeerPublicKey:  peer0,
		IsProton:       true,
		Running:        true,
	}
	var swapCalls []SwapOptions
	var swapEps []string
	ops := &fakeProtonTunnelOps{
		listFn: func() []TunnelRef { return []TunnelRef{curRef} },
		getFn:  func(TargetMode, string) (*TunnelRef, error) { cp := curRef; return &cp, nil },
		swapFn: func(_ TargetMode, _ string, ep string, opts SwapOptions) error {
			swapCalls = append(swapCalls, opts)
			swapEps = append(swapEps, ep)
			curRef.Endpoint = ep
			curRef.PeerPublicKey = opts.PeerPublicKey
			if opts.AddressV4 != "" {
				curRef.AddressV4 = opts.AddressV4
			}
			if lp, err := PublicKeyOf(opts.PrivateKey); err == nil {
				curRef.LocalPublicKey = lp
			}
			return nil
		},
	}
	pr := &fakeProtonProber{
		fn: func(string) (TraceResult, error) {
			if curRef.PeerPublicKey == peer2 {
				return TraceResult{IP: "185.60.2.2", Colo: "ZRH", Loc: "CH", Warp: "off"}, nil
			}
			return TraceResult{}, errors.New("c1 down")
		},
	}
	s := New(Deps{
		Store:   store,
		Tunnels: ops,
		Prober:  pr,
		WAN:     func(context.Context) (string, bool) { return "eth3", true },
	})
	t.Cleanup(s.Stop)

	if _, err := s.ProtonImportCustomConfigs(ProtonCustomImportRequest{
		Items: []ProtonCustomImportItem{
			{Name: "C0", ExitCountry: "NL", Conf: buildTestWGConf(priv0, "", "10.2.0.2/32", "10.2.0.1", peer0, "185.60.0.1:51820", 20)},
			{Name: "C1", ExitCountry: "DE", Conf: buildTestWGConf(priv1, "", "10.3.0.2/32", "10.3.0.1", peer1, "185.60.1.1:51820", 15)},
			{Name: "C2", ExitCountry: "CH", Conf: buildTestWGConf(priv0, "", "10.4.0.2/32", "10.4.0.1", peer2, "185.60.2.2:51820", 25)},
		},
	}); err != nil {
		t.Fatal(err)
	}
	p := Profile{
		ID:               "wp-reuse",
		Name:             "Reuse",
		Provider:         ProviderProton,
		ProtonSource:     ProtonSourceCustom,
		Enabled:          true,
		TargetMode:       TargetSystem,
		TargetID:         "Wireguard9",
		Filters:          Filters{Protocol: ProtocolWG},
		CheckIntervalSec: 30,
		FailThreshold:    1,
		CooldownSec:      0,
	}
	cfg := s.d.Store.Config()
	cfg.Profiles = []Profile{p}
	_ = s.d.Store.SetConfig(cfg)
	_ = s.d.Store.UpsertProtonTunnel(ProtonTunnelRecord{
		TunnelMode: TargetSystem, TunnelID: "Wireguard9", Source: ProtonSourceCustom, PublicKey: pub0,
	})

	s.checkOnce(context.Background(), p, &watcherState{})
	foundC2 := false
	for i, call := range swapCalls {
		if strings.HasPrefix(swapEps[i], "185.60.2.2:") {
			foundC2 = true
			if call.PrivateKey != priv0 || call.PrevDNSV4 != "10.3.0.1" || call.PrevAddressV4 != "10.3.0.2/32" {
				t.Fatalf("попытка C2 после C1 обязана видеть состояние C1 (PrivateKey=priv0, PrevDNSV4=10.3.0.1, PrevAddressV4=10.3.0.2/32): %+v", call)
			}
			break
		}
	}
	if !foundC2 {
		t.Fatalf("не дошли до попытки C2: eps=%v calls=%+v", swapEps, swapCalls)
	}

	// Subcase B: WITHOUT ProtonSecretReader and with C0 deleted (baselineKnown == false),
	// autopilot MUST refuse destructive identity/DNS/IP mutations instead of bricking the tunnel on rollback.
	dirB := t.TempDir()
	storeB, err := NewStore(dirB, plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	refB := TunnelRef{
		Mode:           TargetSystem,
		ID:             "Wireguard9b",
		Name:           "Deleted Src",
		Iface:          "Wireguard9b",
		Endpoint:       "185.61.0.1:51820",
		AddressV4:      "10.2.0.2/32",
		LocalPublicKey: pub0,
		PeerPublicKey:  peer0,
		IsProton:       true,
		Running:        true,
	}
	callsB := 0
	opsB := &fakeProtonTunnelOps{
		listFn: func() []TunnelRef { return []TunnelRef{refB} },
		getFn:  func(TargetMode, string) (*TunnelRef, error) { cp := refB; return &cp, nil },
		swapFn: func(_ TargetMode, _ string, ep string, opts SwapOptions) error {
			callsB++
			return nil
		},
	}
	sB := New(Deps{
		Store:   storeB,
		Tunnels: opsB,
		Prober:  &fakeProtonProber{fn: func(string) (TraceResult, error) { return TraceResult{}, errors.New("down") }},
		WAN:     func(context.Context) (string, bool) { return "eth3", true },
	})
	t.Cleanup(sB.Stop)
	if _, err := sB.ProtonImportCustomConfigs(ProtonCustomImportRequest{
		Items: []ProtonCustomImportItem{
			{Name: "C1Only", ExitCountry: "DE", Conf: buildTestWGConf(priv1, "", "10.9.0.2/32", "10.9.0.1", peer1, "185.61.1.1:51820", 15)},
		},
	}); err != nil {
		t.Fatal(err)
	}
	pB := Profile{
		ID:               "wp-del-addr",
		Name:             "DelAddr",
		Provider:         ProviderProton,
		ProtonSource:     ProtonSourceCustom,
		Enabled:          true,
		TargetMode:       TargetSystem,
		TargetID:         "Wireguard9b",
		Filters:          Filters{Protocol: ProtocolWG},
		CheckIntervalSec: 30,
		FailThreshold:    1,
		CooldownSec:      0,
	}
	cfgB := sB.d.Store.Config()
	cfgB.Profiles = []Profile{pB}
	_ = sB.d.Store.SetConfig(cfgB)
	_ = sB.d.Store.UpsertProtonTunnel(ProtonTunnelRecord{
		TunnelMode: TargetSystem, TunnelID: "Wireguard9b", Source: ProtonSourceCustom, PublicKey: pub0,
	})
	sB.checkOnce(context.Background(), pB, &watcherState{})
	if callsB != 0 || refB.AddressV4 != "10.2.0.2/32" || refB.LocalPublicKey != pub0 {
		t.Fatalf("без сохранённых секретов отката (baselineKnown=false) автопилот обязан пропустить мутацию ключа/IP/DNS: calls=%d ref=%+v", callsB, refB)
	}

	// Subcase C: With ProtonSecretReader (as on Native WG / Kernel in production), deleting C0
	// preserves PrivateKey/PSK/DNS/Keepalive from AWGTunnelStore, AND fallback ref.AddressV4 works if stored Address is blank.
	dirC := t.TempDir()
	storeC, err := NewStore(dirC, plainCipher{})
	if err != nil {
		t.Fatal(err)
	}
	pskC0 := testProtonPubKey(104)
	refC := TunnelRef{
		Mode:           TargetNative,
		ID:             "awg77",
		Name:           "Deleted Src Native",
		Iface:          "nwg77",
		Endpoint:       "185.62.0.1:51820",
		AddressV4:      "10.2.0.2/32",
		LocalPublicKey: pub0,
		PeerPublicKey:  peer0,
		IsProton:       true,
		Running:        true,
	}
	var swapsC []SwapOptions
	readerOpsC := &fakeSecretReaderOps{
		fakeProtonTunnelOps: fakeProtonTunnelOps{
			listFn: func() []TunnelRef { return []TunnelRef{refC} },
			getFn:  func(TargetMode, string) (*TunnelRef, error) { cp := refC; return &cp, nil },
			swapFn: func(_ TargetMode, _ string, ep string, opts SwapOptions) error {
				swapsC = append(swapsC, opts)
				if ep != "185.62.0.1:51820" {
					refC.Endpoint = ep
					refC.PeerPublicKey = opts.PeerPublicKey
					if opts.AddressV4 != "" {
						refC.AddressV4 = opts.AddressV4
					}
					if lp, lerr := PublicKeyOf(opts.PrivateKey); lerr == nil {
						refC.LocalPublicKey = lp
					}
					return errors.New("simulated native swap fail after partial mutation")
				}
				refC.Endpoint = ep
				refC.PeerPublicKey = opts.PeerPublicKey
				refC.AddressV4 = opts.AddressV4
				if lp, lerr := PublicKeyOf(opts.PrivateKey); lerr == nil {
					refC.LocalPublicKey = lp
				}
				return nil
			},
		},
		secrets: ProtonTunnelSecrets{
			PrivateKey:   priv0,
			PresharedKey: pskC0,
			AddressV4:    "", // verify refC.AddressV4 fallback even if stored AddressV4 is blank
			DNSV4:        "10.2.0.1",
			Keepalive:    20,
		},
	}
	sC := New(Deps{
		Store:   storeC,
		Tunnels: readerOpsC,
		Prober:  &fakeProtonProber{fn: func(string) (TraceResult, error) { return TraceResult{}, errors.New("down") }},
		WAN:     func(context.Context) (string, bool) { return "eth3", true },
	})
	t.Cleanup(sC.Stop)
	if _, err := sC.ProtonImportCustomConfigs(ProtonCustomImportRequest{
		Items: []ProtonCustomImportItem{
			{Name: "C1Replacement", ExitCountry: "DE", Conf: buildTestWGConf(priv1, "", "10.9.0.2/32", "10.9.0.1", peer1, "185.62.1.1:51820", 15)},
		},
	}); err != nil {
		t.Fatal(err)
	}
	pC := Profile{
		ID:               "wp-reader-rb",
		Name:             "ReaderRB",
		Provider:         ProviderProton,
		ProtonSource:     ProtonSourceCustom,
		Enabled:          true,
		TargetMode:       TargetNative,
		TargetID:         "awg77",
		Filters:          Filters{Protocol: ProtocolAWG},
		CheckIntervalSec: 30,
		FailThreshold:    1,
		CooldownSec:      0,
	}
	cfgC := sC.d.Store.Config()
	cfgC.Profiles = []Profile{pC}
	_ = sC.d.Store.SetConfig(cfgC)
	_ = sC.d.Store.UpsertProtonTunnel(ProtonTunnelRecord{
		TunnelMode: TargetNative, TunnelID: "awg77", Source: ProtonSourceCustom, PublicKey: pub0,
	})
	sC.checkOnce(context.Background(), pC, &watcherState{})
	if len(swapsC) < 2 || refC.LocalPublicKey != pub0 || refC.AddressV4 != "10.2.0.2/32" {
		t.Fatalf("ProtonSecretReader обязан позволить безопасный откат на удалённом исходном конфиге: swaps=%d ref=%+v", len(swapsC), refC)
	}
	rbC := swapsC[len(swapsC)-1]
	if rbC.PrivateKey != priv0 || rbC.PresharedKey != pskC0 || rbC.DNSV4 != "10.2.0.1" || rbC.Keepalive != 20 {
		t.Fatalf("откат обязан восстановить все секреты из ProtonSecretReader: %+v", rbC)
	}
}

type fakeSecretReaderOps struct {
	fakeProtonTunnelOps
	secrets ProtonTunnelSecrets
}

func (f *fakeSecretReaderOps) ReadProtonSecrets(context.Context, TargetMode, string) (ProtonTunnelSecrets, bool) {
	return f.secrets, true
}
