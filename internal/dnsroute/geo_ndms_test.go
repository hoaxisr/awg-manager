package dnsroute

import (
	"bytes"
	"context"
	"os"
	"strings"
	"testing"
)

// F700: NDMS не принимает geo-теги в object-group fqdn ни в каком регистре
// (стенд KN-1810 5.02.B.1, 20.10: include geosite:GOOGLE / geosite:google /
// geoip:ru → status error 101582220 «invalid FQDN or IP address» и E в
// журнале ndm). NDMS-список с тегом отвергается на записи; записанные
// раньше теги снимает миграция store; строка-тег в подписке пропускается.

func TestNDMSList_GeoTagRejectedOnWrite(t *testing.T) {
	ctx := context.Background()
	text := "example.com\ngeosite:GOOGLE\n"
	cases := []struct {
		name string
		call func(svc *ServiceImpl, id string) error
	}{
		{"CreateManual", func(svc *ServiceImpl, _ string) error {
			_, err := svc.Create(ctx, DomainList{Name: "g", ManualDomains: []string{"a.example", "geosite:GOOGLE"}, Routes: routedOpkgTun0})
			return err
		}},
		{"CreateManualText", func(svc *ServiceImpl, _ string) error {
			_, err := svc.Create(ctx, DomainList{Name: "g", ManualText: &text, Routes: routedOpkgTun0})
			return err
		}},
		{"CreateExcludes", func(svc *ServiceImpl, _ string) error {
			_, err := svc.Create(ctx, DomainList{Name: "g", ManualDomains: []string{"a.example"}, Excludes: []string{"geoip:ru"}, Routes: routedOpkgTun0})
			return err
		}},
		{"CreateMixedCasePrefix", func(svc *ServiceImpl, _ string) error {
			_, err := svc.Create(ctx, DomainList{Name: "g", ManualDomains: []string{"a.example", "GeoSite:x"}, Routes: routedOpkgTun0})
			return err
		}},
		{"UpdateMixedCasePrefix", func(svc *ServiceImpl, id string) error {
			_, err := svc.Update(ctx, DomainList{ID: id, ManualDomains: []string{"seed.example", "GeoSite:x"}})
			return err
		}},
		{"UpdateManual", func(svc *ServiceImpl, id string) error {
			_, err := svc.Update(ctx, DomainList{ID: id, ManualDomains: []string{"seed.example", "geosite:google"}})
			return err
		}},
		{"UpdateExcludesText", func(svc *ServiceImpl, id string) error {
			ex := "geoip:RU\n"
			_, err := svc.Update(ctx, DomainList{ID: id, ExcludesText: &ex})
			return err
		}},
		{"CreateBatch", func(svc *ServiceImpl, _ string) error {
			_, err := svc.CreateBatch(ctx, []DomainList{
				{Name: "ok", ManualDomains: []string{"ok.example"}, Routes: routedOpkgTun0},
				{Name: "g", ManualDomains: []string{"geosite:GOOGLE"}, Routes: routedOpkgTun0},
			})
			return err
		}},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			svc, poster, before := newCreateSubsService(t, &urlDownloader{})
			id := svc.store.GetCached().Lists[0].ID
			cached := snapshot(t, svc.store)
			posts := len(poster.Payloads())

			err := tc.call(svc, id)
			if err == nil || !strings.Contains(err.Error(), "не поддерживается NDMS") {
				t.Fatalf("err = %v, want отказ geo-тега", err)
			}
			now, rerr := os.ReadFile(svc.store.path)
			if rerr != nil {
				t.Fatal(rerr)
			}
			if !bytes.Equal(now, before) {
				t.Error("файл store изменён")
			}
			if snapshot(t, svc.store) != cached {
				t.Error("кэш изменён")
			}
			if got := len(poster.Payloads()); got != posts {
				t.Errorf("ушли POST: %d → %d", posts, got)
			}
		})
	}
}

// Комментарий с geo-тегом — не тег: запись проходит, строка остаётся в
// сыром тексте редактора.
func TestNDMSList_GeoTagCommentAccepted(t *testing.T) {
	svc, _, _ := newCreateSubsService(t, &urlDownloader{})
	text := "example.com\n# geosite:x\n"
	created, err := svc.Create(context.Background(), DomainList{Name: "c", ManualText: &text, Routes: routedOpkgTun0})
	if err != nil {
		t.Fatal(err)
	}
	stored := storedList(t, svc, created.ID)
	if stored.ManualText == nil || *stored.ManualText != text {
		t.Errorf("ManualText = %q, want %q", deref(stored.ManualText), text)
	}
	if strings.Join(stored.ManualDomains, ",") != "example.com" {
		t.Errorf("ManualDomains = %v, want example.com", stored.ManualDomains)
	}
}

func TestParseDomainLine_GeoTagSkipped(t *testing.T) {
	for _, in := range []string{"geosite:google", "geoip:ru", "GEOSITE:Google", " geoip:RU "} {
		if got := parseDomainLine(in); got != "" {
			t.Errorf("parseDomainLine(%q) = %q, want \"\"", in, got)
		}
	}
}

func deref(p *string) string {
	if p == nil {
		return "<nil>"
	}
	return *p
}
