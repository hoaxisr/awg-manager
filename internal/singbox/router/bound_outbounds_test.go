package router

import (
	"os"
	"path/filepath"
	"slices"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
)

// Защита удаления туннеля видит direct-outbound'ы, привязанные к его
// интерфейсу, во всех копиях 20/21: применённой, отключённой и черновике.
func TestOutboundsBoundTo_AllCopies(t *testing.T) {
	dir := t.TempDir()
	sb := newReadyTestSingbox(t)
	sb.dir = dir
	orch := orchestrator.NewWithAppliedPath(dir, sb, filepath.Join(t.TempDir(), "applied.json"))
	t.Cleanup(orch.Close)
	write := func(rel, body string) {
		t.Helper()
		p := filepath.Join(dir, rel)
		if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(p, []byte(body), 0o644); err != nil {
			t.Fatal(err)
		}
	}
	write("20-router.json", `{"outbounds":[{"type":"direct","tag":"my-nl","bind_interface":"nwg4"},{"type":"direct","tag":"wan","bind_interface":"eth3"}]}`)
	write("pending/21-fakeip.json", `{"outbounds":[{"type":"direct","tag":"nl2","bind_interface":"nwg4"}]}`)
	write("disabled/20-router.json", `{"outbounds":[{"type":"selector","tag":"g","outbounds":["my-nl"]}]}`)

	svc := &ServiceImpl{deps: Deps{Orch: orch}}
	got, err := svc.OutboundsBoundTo("nwg4")
	if err != nil || len(got) != 2 || !slices.Contains(got, `20-router.json: outbounds["my-nl"]`) ||
		!slices.Contains(got, `pending/21-fakeip.json: outbounds["nl2"]`) {
		t.Errorf("nwg4 = %v, %v", got, err)
	}
	if got, err := svc.OutboundsBoundTo("nwg9"); err != nil || len(got) != 0 {
		t.Errorf("nwg9 = %v, %v", got, err)
	}
	if got, err := svc.OutboundsBoundTo(""); err != nil || len(got) != 0 {
		t.Errorf("пустое имя = %v, %v", got, err)
	}
	// Битая копия — ошибка: защита удаления отказывает, а не пропускает.
	write("disabled/21-fakeip.json", `{"outbounds":[`)
	if _, err := svc.OutboundsBoundTo("nwg4"); err == nil {
		t.Error("битая копия — ждали ошибку")
	}
}
