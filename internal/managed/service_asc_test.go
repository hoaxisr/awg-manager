package managed

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"strings"
	"testing"
)

func TestSetASCParams_RejectsEmptyPayload(t *testing.T) {
	svc, _, _ := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.31.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52031,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}

	if err := svc.SetASCParams(context.Background(), server.InterfaceName, json.RawMessage(`{}`)); err == nil {
		t.Fatalf("expected validation error for empty ASC payload")
	}
}

func TestSetASCParams_RejectsEmptyRequiredFields(t *testing.T) {
	svc, _, _ := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.32.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52032,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}

	raw := json.RawMessage(`{
		"jc":3,"jmin":64,"jmax":256,"s1":15,"s2":16,
		"h1":"","h2":"","h3":"","h4":""
	}`)
	err = svc.SetASCParams(context.Background(), server.InterfaceName, raw)
	if err == nil {
		t.Fatalf("expected validation error for empty required ASC text field")
	}
	for _, k := range []string{"h1", "h2", "h3", "h4"} {
		if !strings.Contains(err.Error(), k) {
			t.Fatalf("expected aggregate error to mention %s, got: %v", k, err)
		}
	}
}

func TestSetASCParams_AllowsEmptySignatureFields(t *testing.T) {
	svc, _, _ := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.33.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52033,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}

	raw := json.RawMessage(`{
		"jc":3,"jmin":64,"jmax":256,"s1":15,"s2":16,
		"h1":"100000001","h2":"1200000002","h3":"2400000003","h4":"3600000004",
		"i1":"","i2":"","i3":"","i4":"","i5":""
	}`)
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, raw); err != nil {
		t.Fatalf("SetASCParams must accept empty i1..i5: %v", err)
	}
}

// Разбор ASC-снимка больше не молчит: и битый JSON, и нестроковое i-поле
// возвращают ошибку, а не пустую сигнатуру. null и "" остаются пустыми.
func TestExtractASCSignatures_ReportsParseErrors(t *testing.T) {
	if _, _, _, _, _, err := extractASCSignatures(json.RawMessage(`{"jc":3,`)); err == nil {
		t.Fatal("битый JSON обязан вернуть ошибку")
	}
	if _, _, _, _, _, err := extractASCSignatures(json.RawMessage(`{"i1":5}`)); err == nil ||
		!strings.Contains(err.Error(), "i1") {
		t.Fatalf("нестроковое i1 обязано вернуть ошибку с именем поля, got %v", err)
	}
	i1, i2, _, _, _, err := extractASCSignatures(json.RawMessage(`{"i1":"<b 0x0a>","i2":null}`))
	if err != nil || i1 != "<b 0x0a>" || i2 != "" {
		t.Fatalf("валидный снимок: i1=%q i2=%q err=%v", i1, i2, err)
	}
}

// F152: i1..i5 нестрокового типа молча проваливались в "" при разборе
// (extractASCSignatures глотает ошибку json.Unmarshal) — сигнатура тихо
// исчезала вместо отказа.
func TestSetASCParams_RejectsNonStringSignatureField(t *testing.T) {
	svc, _, _ := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.43.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52043,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}

	raw := json.RawMessage(`{
		"jc":3,"jmin":64,"jmax":256,"s1":15,"s2":16,
		"h1":"100000001","h2":"1200000002","h3":"2400000003","h4":"3600000004",
		"i1":5
	}`)
	err = svc.SetASCParams(context.Background(), server.InterfaceName, raw)
	if err == nil || !strings.Contains(err.Error(), "i1") {
		t.Fatalf("non-string i1 must be rejected with an i1-naming error, got %v", err)
	}
	// null остаётся допустимым: так NDMS отдаёт пустое поле.
	rawNull := json.RawMessage(`{
		"jc":3,"jmin":64,"jmax":256,"s1":15,"s2":16,
		"h1":"100000001","h2":"1200000002","h3":"2400000003","h4":"3600000004",
		"i1":null
	}`)
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, rawNull); err != nil {
		t.Fatalf("null i1 must pass: %v", err)
	}
}

func TestSetASCParams_ExtendedPairValidation(t *testing.T) {
	svc, _, _ := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.34.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52034,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}

	base := `"jc":3,"jmin":64,"jmax":256,"s1":15,"s2":16,"h1":"100000001","h2":"1200000002","h3":"2400000003","h4":"3600000004"`

	if err := svc.SetASCParams(context.Background(), server.InterfaceName, json.RawMessage(`{`+base+`,"s3":null,"s4":10}`)); err == nil {
		t.Fatalf("expected error when s3 is null in extended payload")
	}
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, json.RawMessage(`{`+base+`,"s3":8}`)); err == nil {
		t.Fatalf("expected error when s4 is missing in extended payload")
	}
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, json.RawMessage(`{`+base+`,"s3":8,"s4":10}`)); err != nil {
		t.Fatalf("expected valid extended payload to pass: %v", err)
	}
}

func TestSetASCParams_AllowsZeroDisabledState(t *testing.T) {
	svc, _, _ := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.35.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52035,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}

	raw := json.RawMessage(`{
		"jc":0,"jmin":0,"jmax":0,"s1":0,"s2":0,
		"h1":"","h2":"","h3":"","h4":""
	}`)
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, raw); err != nil {
		t.Fatalf("zero/default disabled ASC payload must be accepted: %v", err)
	}
}

func TestSetASCParams_AllowsExtendedDisabledStateWithEmptyS3S4(t *testing.T) {
	svc, _, _ := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.42.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52042,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}

	raw := json.RawMessage(`{
		"jc":0,"jmin":0,"jmax":0,"s1":0,"s2":0,
		"h1":"","h2":"","h3":"","h4":"",
		"s3":"","s4":"",
		"i1":"","i2":"","i3":"","i4":"","i5":""
	}`)
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, raw); err != nil {
		t.Fatalf("extended disabled ASC payload with empty s3/s4 must be accepted: %v", err)
	}
}

func TestSetASCParams_RejectsPartialDisabledState(t *testing.T) {
	svc, _, _ := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.37.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52037,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}

	raw := json.RawMessage(`{
		"jc":0,"jmin":0,"jmax":0,"s1":0,"s2":0,
		"h1":"100","h2":"","h3":"","h4":""
	}`)
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, raw); err == nil {
		t.Fatalf("expected validation error for partial disabled ASC state")
	}
}

func TestSetASCParams_RejectsMultipleInvalidNumericFields(t *testing.T) {
	svc, _, _ := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.38.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52038,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}

	raw := json.RawMessage(`{
		"jc":0,"jmin":0,"jmax":0,"s1":0,"s2":0,
		"h1":"100","h2":"","h3":"","h4":""
	}`)
	err = svc.SetASCParams(context.Background(), server.InterfaceName, raw)
	if err == nil {
		t.Fatalf("expected validation error")
	}
	for _, k := range []string{"jc", "jmin", "jmax", "s1", "s2"} {
		if !strings.Contains(err.Error(), k) {
			t.Fatalf("expected aggregate error to mention %s, got: %v", k, err)
		}
	}
}

func TestSetASCParams_RejectsJmaxNotGreaterThanJmin(t *testing.T) {
	svc, _, _ := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.36.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52036,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}

	raw := json.RawMessage(`{
		"jc":3,"jmin":128,"jmax":128,"s1":15,"s2":16,
		"h1":"100000001","h2":"1200000002","h3":"2400000003","h4":"3600000004"
	}`)
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, raw); err == nil {
		t.Fatalf("expected validation error when jmax <= jmin")
	}
}

func TestSetASCParams_AllowsZeroDisabledState_UsesClearPath(t *testing.T) {
	svc, _, _ := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.39.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52039,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}

	raw := json.RawMessage(`{"jc":0,"jmin":0,"jmax":0,"s1":0,"s2":0,"h1":"","h2":"","h3":"","h4":""}`)
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, raw); err != nil {
		t.Fatalf("SetASCParams: %v", err)
	}

	// Сброс — строковой формой (F527): структурную {"asc":{"no":true}}
	// 5.01.C.3 не принимал.
	poster := svc.transport.(*recordingPoster)
	want := "interface " + server.InterfaceName + " no wireguard asc"
	foundClear := false
	for _, post := range poster.posts {
		if post["parse"] == want {
			foundClear = true
		}
	}
	if !foundClear {
		t.Fatalf("expected ASC reset via parse %q", want)
	}
}

func TestSetASCParams_DisabledStateFailsWhenReadBackStillEnabled(t *testing.T) {
	svc, _, _ := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.43.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52043,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}

	poster := svc.transport.(*recordingPoster)
	originalOnPost := poster.onPost
	poster.onPost = func(_ map[string]interface{}) {
		// Simulate router ignoring ASC clear.
	}
	defer func() { poster.onPost = originalOnPost }()

	raw := json.RawMessage(`{
		"jc":0,"jmin":0,"jmax":0,"s1":0,"s2":0,
		"h1":"","h2":"","h3":"","h4":""
	}`)

	if err := svc.SetASCParams(context.Background(), server.InterfaceName, raw); err == nil {
		t.Fatalf("expected read-back mismatch error when disabled ASC clear is ignored")
	}
}

func TestSetASCParams_SetFailsWhenReadBackDiffers(t *testing.T) {
	svc, _, _ := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.40.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52040,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}

	poster := svc.transport.(*recordingPoster)
	originalOnPost := poster.onPost
	poster.onPost = func(_ map[string]interface{}) {
		// Simulate router ignoring ASC updates.
	}
	defer func() { poster.onPost = originalOnPost }()

	raw := json.RawMessage(`{
		"jc":3,"jmin":64,"jmax":256,"s1":15,"s2":16,
		"h1":"100000001","h2":"1200000002","h3":"2400000003","h4":"3600000004"
	}`)
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, raw); err == nil {
		t.Fatalf("expected read-back mismatch error")
	}
}

// Сигнатура принадлежит пиру: i1..i5 в теле сервера отбрасываются перед
// NDMS и больше нигде не сохраняются (замена теста про персист I1-I5).
func TestSetASCParams_StripsSignatureAndPersistsNothing(t *testing.T) {
	svc, store, _ := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.41.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52041,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}

	raw := json.RawMessage(`{
		"jc":3,"jmin":64,"jmax":256,"s1":15,"s2":16,
		"h1":"100000001","h2":"1200000002","h3":"2400000003","h4":"3600000004",
		"i1":"sig1","i2":"sig2","i3":"sig3","i4":"sig4","i5":"sig5"
	}`)
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, raw); err != nil {
		t.Fatalf("SetASCParams: %v", err)
	}

	poster := svc.transport.(*recordingPoster)
	for _, post := range poster.posts {
		iface, ok := post["interface"].(map[string]interface{})
		if !ok {
			continue
		}
		row, ok := iface[server.InterfaceName].(map[string]interface{})
		if !ok {
			continue
		}
		wg, ok := row["wireguard"].(map[string]interface{})
		if !ok {
			continue
		}
		asc, ok := wg["asc"].(map[string]interface{})
		if !ok {
			continue
		}
		if _, hasI1 := asc["i1"]; hasI1 {
			t.Fatalf("i1 must be stripped before NDMS ASC payload: %+v", asc)
		}
	}

	got, ok := store.GetManagedServerByID(server.InterfaceName)
	if !ok {
		t.Fatalf("server missing in store")
	}
	if got.LegacyI1 != "" || got.LegacyI2 != "" || got.LegacyI3 != "" || got.LegacyI4 != "" || got.LegacyI5 != "" {
		t.Fatalf("server must not store a signature, got: %+v", got)
	}
}

// Форма managed шлёт только поля 2.0, а запись без ключей 3.x снимает их с
// интерфейса (стенд 5.02.A.11): стоящие на интерфейсе 3.x обязаны уйти в
// запись как есть.
func TestSetASCParams_KeepsASC3OfInterface(t *testing.T) {
	svc, _, getter := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.43.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52043,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}
	getter.mu.Lock()
	getter.asc[server.InterfaceName] = map[string]string{
		"jc": "0", "jmin": "0", "jmax": "0", "s1": "0", "s2": "0",
		"h1": "", "h2": "", "h3": "", "h4": "", "s3": "0", "s4": "0",
		"header-protection-key": "K", "random-trailers": "1",
	}
	getter.mu.Unlock()

	raw := json.RawMessage(`{
		"jc":3,"jmin":64,"jmax":256,"s1":15,"s2":16,
		"h1":"100000001","h2":"1200000002","h3":"2400000003","h4":"3600000004"
	}`)
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, raw); err != nil {
		t.Fatalf("SetASCParams: %v", err)
	}
	getter.mu.Lock()
	got := getter.asc[server.InterfaceName]
	getter.mu.Unlock()
	if got["header-protection-key"] != "K" || got["random-trailers"] != "1" || got["jc"] != "3" {
		t.Fatalf("после записи на интерфейсе: %v", got)
	}
}

// F581/F600: правка ASC — одно свежее дерево rc до записи (ASC3Fields, Q6) и
// одно на сверку; несовпадение второго не читает.
func TestSetASCParams_RCTreeBudget(t *testing.T) {
	raw := json.RawMessage(`{
		"jc":3,"jmin":64,"jmax":256,"s1":15,"s2":16,
		"h1":"100000001","h2":"1200000002","h3":"2400000003","h4":"3600000004"
	}`)
	off := json.RawMessage(`{
		"jc":0,"jmin":0,"jmax":0,"s1":0,"s2":0,
		"h1":"","h2":"","h3":"","h4":""
	}`)
	for _, tc := range []struct {
		name    string
		params  json.RawMessage
		ignored bool // роутер молча не применил запись
		budget  int64
	}{
		{"set", raw, false, 2},
		{"set ignored", raw, true, 2}, // 1 до записи (Q6) + 1 сверка (F600)
		{"clear", off, false, 1},
		{"clear ignored", off, true, 1},
	} {
		t.Run(tc.name, func(t *testing.T) {
			svc, _, getter := newCreateTestService(t)
			server, err := svc.Create(context.Background(), CreateServerRequest{
				Address:    "10.44.0.1",
				Mask:       "255.255.255.0",
				ListenPort: 52044,
			})
			if err != nil {
				t.Fatalf("seed Create: %v", err)
			}
			if tc.ignored {
				// Выключенный ASC читается нулями: «не применил выключение» —
				// это включённый ASC на роутере.
				getter.mu.Lock()
				getter.asc[server.InterfaceName] = map[string]string{
					"jc": "5", "jmin": "10", "jmax": "50", "s1": "1", "s2": "2",
					"h1": "1", "h2": "2", "h3": "3", "h4": "4",
				}
				getter.mu.Unlock()
				poster := svc.transport.(*recordingPoster)
				poster.onPost = func(map[string]interface{}) {}
			}
			before := getter.rcReads.Load()
			err = svc.SetASCParams(context.Background(), server.InterfaceName, tc.params)
			if tc.ignored != (err != nil) {
				t.Fatalf("ignored=%v, err=%v", tc.ignored, err)
			}
			n := getter.rcReads.Load() - before
			t.Logf("деревьев rc: %d", n)
			if n > tc.budget {
				t.Fatalf("деревьев rc на действие: %d, бюджет %d", n, tc.budget)
			}
		})
	}
}

// F600: rc отражает запись сразу (стенд 01.10) — сверка, увидевшая старое,
// сразу «не применено», без второго дерева и без ErrASCUnverified.
func TestSetASCParams_MismatchNoRetry(t *testing.T) {
	svc, _, getter := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.45.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52045,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}
	poster := svc.transport.(*recordingPoster)
	var pending map[string]interface{}
	poster.onPost = func(p map[string]interface{}) { pending = p } // роутер применил бы позже
	var reads int
	getter.rcHook = func() error {
		reads++
		if reads == 3 && pending != nil { // 1 — ASC3Fields, 2 — сверка, 3 — повтора быть не должно
			getter.applyPost(pending)
		}
		return nil
	}
	raw := json.RawMessage(`{
		"jc":3,"jmin":64,"jmax":256,"s1":15,"s2":16,
		"h1":"100000001","h2":"1200000002","h3":"2400000003","h4":"3600000004"
	}`)
	err = svc.SetASCParams(context.Background(), server.InterfaceName, raw)
	if err == nil || errors.Is(err, ErrASCUnverified) || !strings.Contains(err.Error(), ErrASCNotApplied.Error()) {
		t.Fatalf("несовпадение сверки — «не применено», got %v", err)
	}
	if reads != 2 {
		t.Fatalf("деревьев rc: %d, want 2 (1 до записи + 1 сверка)", reads)
	}
}

// R44: сверка не прочиталась (2 ошибки чтения) — это не отказ записи: Create
// не откатывает созданный интерфейс, сервер сохранён; но и не успех — Create
// отдаёт сервер вместе с ErrASCUnverified (L4).
func TestCreate_ASCUnverifiedKeepsServer(t *testing.T) {
	svc, store, getter := newCreateTestService(t)
	poster := svc.transport.(*recordingPoster)
	failLeft := 0
	poster.onPost = func(p map[string]interface{}) {
		getter.applyPost(p)
		if strings.Contains(fmt.Sprint(p), "asc:") {
			failLeft = 2 // обе попытки сверки
		}
	}
	getter.rcHook = func() error {
		if failLeft > 0 {
			failLeft--
			return errors.New("rc read timeout")
		}
		return nil
	}
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.46.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52046,
	})
	if !errors.Is(err, ErrASCUnverified) || server == nil {
		t.Fatalf("Create с непрочитанной сверкой ASC: сервер %v, err %v; want сервер + ErrASCUnverified", server, err)
	}
	if !strings.Contains(err.Error(), server.InterfaceName+" создан") {
		t.Fatalf("ошибка не говорит, что сервер создан: %v", err)
	}
	stored, ok := store.GetManagedServerByID(server.InterfaceName)
	if !ok {
		t.Fatal("сервер не сохранён")
	}
	if len(stored.ASC) != 0 { // что встало на роутере, неизвестно — дочитает MigrateServerASC
		t.Fatalf("в записи непроверенный ASC: %s", stored.ASC)
	}
	for _, p := range poster.posts {
		if intf, ok := p["interface"].(map[string]interface{}); ok {
			if cfg, ok := intf[server.InterfaceName].(map[string]interface{}); ok {
				if no, _ := cfg["no"].(bool); no {
					t.Fatalf("интерфейс откатан: %v", p)
				}
			}
		}
	}
	if failLeft != 0 {
		t.Fatalf("сверка не дошла до обоих чтений: осталось %d", failLeft)
	}
}

// R44: обе попытки сверки упали — ErrASCUnverified, не «not applied».
func TestSetASCParams_ReadErrorIsUnverified(t *testing.T) {
	svc, _, getter := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address:    "10.47.0.1",
		Mask:       "255.255.255.0",
		ListenPort: 52047,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}
	var reads int
	getter.rcHook = func() error {
		reads++
		if reads > 1 { // ASC3Fields до записи читается, сверка — нет
			return errors.New("rc read timeout")
		}
		return nil
	}
	raw := json.RawMessage(`{
		"jc":3,"jmin":64,"jmax":256,"s1":15,"s2":16,
		"h1":"100000001","h2":"1200000002","h3":"2400000003","h4":"3600000004"
	}`)
	err = svc.SetASCParams(context.Background(), server.InterfaceName, raw)
	if !errors.Is(err, ErrASCUnverified) {
		t.Fatalf("want ErrASCUnverified, got %v", err)
	}
	if reads != 4 {
		t.Fatalf("деревьев rc: %d, want 4 (1 до записи + 2 сверки + 1 для записи сервера)", reads)
	}
}

// Запись ASC отправлена и отвергнута — ErrASCNotApplied: часть пакета могла
// примениться, ручка публикует изменение (F601). Отказ валидации — до записи,
// без этой метки.
func TestSetASCParams_WriteFailureIsNotApplied(t *testing.T) {
	svc, _, _ := newCreateTestService(t)
	server, err := svc.Create(context.Background(), CreateServerRequest{
		Address: "10.43.0.1", Mask: "255.255.255.0", ListenPort: 52043,
	})
	if err != nil {
		t.Fatalf("seed Create: %v", err)
	}
	svc.transport.(*recordingPoster).err = errors.New("rci timeout")
	raw := json.RawMessage(`{"jc":0,"jmin":0,"jmax":0,"s1":0,"s2":0,"h1":"","h2":"","h3":"","h4":""}`)
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, raw); !errors.Is(err, ErrASCNotApplied) {
		t.Fatalf("err = %v, want ErrASCNotApplied", err)
	}
	if err := svc.SetASCParams(context.Background(), server.InterfaceName, json.RawMessage(`{}`)); err == nil || errors.Is(err, ErrASCNotApplied) {
		t.Fatalf("отказ валидации помечен как запись: %v", err)
	}
}

// Текст отказа уходит на экран: у каждого поля своя причина.
func TestValidateASCParams_ReasonPerField(t *testing.T) {
	for raw, want := range map[string]string{
		`{}`:         "неверные параметры обфускации: набор пуст",
		`{"i1":[1]}`: "параметр обфускации i1 должен быть строкой",
		`{"jc":"x","jmin":64,"jmax":64,"s1":0,"h1":"1","h2":"2","h3":" ","s3":"x"}`: "неверные параметры обфускации: " +
			"jc должен быть числом; s1 должен быть больше нуля; s2 не задан; jmax должен быть больше jmin; " +
			"h3 не задан; h4 не задан; s3 должен быть числом; s4 не задан",
	} {
		if err := ValidateASCParams(json.RawMessage(raw)); err == nil || err.Error() != want {
			t.Errorf("%s:\n got %v\nwant %s", raw, err, want)
		}
	}
}
