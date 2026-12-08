package orchestrator

import (
	"os"
	"path/filepath"
	"testing"
)

func writeRel(t *testing.T, dir, rel, body string) {
	t.Helper()
	p := filepath.Join(dir, rel)
	if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
		t.Fatal(err)
	}
}

func registerAll(t *testing.T, o *Orchestrator) {
	t.Helper()
	for _, m := range KnownSlots() {
		if err := o.Register(m); err != nil {
			t.Fatal(err)
		}
	}
}

// Несколько исключённых слотов: 15-awg (сам владелец тегов) и 12-deviceproxy
// (его селектор перечисляет все AWG-теги) ссылкой не считаются.
func TestReferencedAmong_SeveralExcepts(t *testing.T) {
	o, dir := newTestOrch(t)
	registerAll(t, o)
	writeRel(t, dir, "15-awg.json", `{"outbounds":[{"tag":"nl"},{"tag":"de"}]}`)
	writeRel(t, dir, "12-deviceproxy.json", `{"outbounds":[{"type":"selector","tag":"dp","outbounds":["nl","de"]}]}`)
	writeRel(t, dir, "disabled/20-router.json", `{"anything":{"deep":["de"]}}`)
	got, err := o.ReferencedAmong([]string{"nl", "de"}, SlotAwg, SlotDeviceProxy)
	if err != nil {
		t.Fatal(err)
	}
	if got["nl"] || !got["de"] {
		t.Fatalf("got %v", got)
	}
}

// Объявленные теги outbound'ов (с endpoints) и DNS-серверов во всех копиях
// слотов, кроме исключённого.
func TestDeclaredTags_AllCopiesExceptSlot(t *testing.T) {
	o, dir := newTestOrch(t)
	registerAll(t, o)
	writeRel(t, dir, "15-awg.json", `{"outbounds":[{"tag":"own"}],"dns":{"servers":[{"tag":"dns-own"}]}}`)
	writeRel(t, dir, "20-router.json", `{"outbounds":[{"tag":"g"}],"dns":{"servers":[{"tag":"dns-r"}]}}`)
	writeRel(t, dir, "disabled/21-fakeip.json", `{"outbounds":[{"tag":"fk"}]}`)
	writeRel(t, dir, "pending/90-user.json", `{"endpoints":[{"tag":"ep"}],"dns":{"servers":[{"tag":"dns-u"}]}}`)
	writeRel(t, dir, "pending/13-subscriptions.json", `{broken`)
	got, err := o.DeclaredTags(SlotAwg)
	if err != nil {
		t.Fatal(err)
	}
	for _, tag := range []string{"g", "fk", "ep"} {
		if !got.Outbounds[tag] {
			t.Errorf("outbound %q не найден: %v", tag, got.Outbounds)
		}
	}
	for _, tag := range []string{"dns-r", "dns-u"} {
		if !got.DNSServers[tag] {
			t.Errorf("dns %q не найден: %v", tag, got.DNSServers)
		}
	}
	if got.Outbounds["own"] || got.DNSServers["dns-own"] {
		t.Errorf("исключённый слот попал: %+v", got)
	}
}

func TestDeclaredTags_UnreadableFails(t *testing.T) {
	o, dir := newTestOrch(t)
	registerAll(t, o)
	// Каталог на месте файла — чтение падает и под root.
	if err := os.MkdirAll(filepath.Join(dir, "20-router.json"), 0o755); err != nil {
		t.Fatal(err)
	}
	if _, err := o.DeclaredTags(SlotAwg); err == nil {
		t.Fatal("ждали ошибку чтения")
	}
}
