package routesmigrate

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
)

func hasLoss(p Plan, sub string) bool {
	for _, l := range p.Losses {
		if strings.Contains(l, sub) {
			return true
		}
	}
	return false
}

func TestPlanDNS_ManualDomainsAreNamespace(t *testing.T) {
	p := PlanDNS(DNSList{ManualDomains: []string{"a.com"}})
	want := fircpkg.NewRule{Type: "namespace", Rule: "a.com", Enable: true}
	if len(p.Rules) != 1 || p.Rules[0] != want {
		t.Fatalf("rules = %+v", p.Rules)
	}
}

func TestPlanDNS_SubnetsByFamily(t *testing.T) {
	l := DNSList{Subnets: []string{"1.2.3.0/24", "2001:db8::/32"}}
	p := PlanDNS(l)
	if len(p.Rules) != 2 || p.Rules[0].Type != "subnet" || p.Rules[1].Type != "subnet6" {
		t.Fatalf("rules = %+v", p.Rules)
	}
	skip := true
	l.SkipIPv6 = &skip
	p = PlanDNS(l)
	if len(p.Rules) != 1 || p.Rules[0].Type != "subnet" {
		t.Fatalf("rules = %+v", p.Rules)
	}
	if !hasLoss(p, "IPv6") {
		t.Fatalf("losses = %v", p.Losses)
	}
}

func TestPlanDNS_SubscriptionsToLists(t *testing.T) {
	var subs []Subscription
	for i := 1; i <= 17; i++ {
		subs = append(subs, Subscription{URL: fmt.Sprintf("http://x/%d", i)})
	}
	p := PlanDNS(DNSList{Subscriptions: subs})
	if len(p.Lists) != 16 || p.Lists[0] != "http://x/1" {
		t.Fatalf("lists = %v", p.Lists)
	}
	if len(p.Losses) != 1 || !strings.Contains(p.Losses[0], "http://x/17") {
		t.Fatalf("losses = %v", p.Losses)
	}
}

func TestPlanDNS_GeoTagsLost(t *testing.T) {
	p := PlanDNS(DNSList{
		ManualDomains: []string{"geosite:youtube", "a.com"},
		Subnets:       []string{"geoip:ru"},
	})
	if len(p.Rules) != 1 || p.Rules[0].Rule != "a.com" {
		t.Fatalf("rules = %+v", p.Rules)
	}
	if !hasLoss(p, "geosite:youtube") || !hasLoss(p, "geoip:ru") {
		t.Fatalf("losses = %v", p.Losses)
	}
}

func TestPlanDNS_LossesNamed(t *testing.T) {
	p := PlanDNS(DNSList{
		Excludes:       []string{"x.com"},
		ExcludeSubnets: []string{"10.0.0.0/8"},
		IconURL:        "http://icon/1.png",
	})
	if len(p.Losses) != 3 || !hasLoss(p, "http://icon/1.png") || !hasLoss(p, "x.com") || !hasLoss(p, "10.0.0.0/8") {
		t.Fatalf("losses = %v", p.Losses)
	}
}

func TestPlanDNS_AutoIsStricter(t *testing.T) {
	p := PlanDNS(DNSList{Routes: []RouteTarget{{Interface: "Wg0", Fallback: ""}}})
	if !p.Stricter || p.Targets[0].Reject {
		t.Fatalf("plan = %+v", p)
	}
	p = PlanDNS(DNSList{Routes: []RouteTarget{{Fallback: "reject"}, {Fallback: "reject"}}})
	if p.Stricter || !p.Targets[0].Reject {
		t.Fatalf("plan = %+v", p)
	}
}

func TestPlanDNS_TargetsOrderAndCap(t *testing.T) {
	var rs []RouteTarget
	for i := 1; i <= 5; i++ {
		rs = append(rs, RouteTarget{Interface: fmt.Sprintf("Wg%d", i), TunnelID: fmt.Sprintf("t%d", i)})
	}
	p := PlanDNS(DNSList{Routes: rs})
	if len(p.Targets) != 4 {
		t.Fatalf("targets = %+v", p.Targets)
	}
	for i, tg := range p.Targets {
		if tg.NDMSName != fmt.Sprintf("Wg%d", i+1) || tg.TunnelID != fmt.Sprintf("t%d", i+1) {
			t.Fatalf("order: %+v", p.Targets)
		}
	}
	if len(p.Losses) != 1 || !strings.Contains(p.Losses[0], "Wg5") {
		t.Fatalf("losses = %v", p.Losses)
	}
}

func TestPlanStatic_SubnetComment(t *testing.T) {
	p := PlanStatic(StaticList{TunnelID: "t1", Enabled: true, Subnets: []string{"10.0.0.0/8 !офис"}})
	want := fircpkg.NewRule{Type: "subnet", Rule: "10.0.0.0/8", Enable: true, Comment: "офис"}
	if len(p.Rules) != 1 || p.Rules[0] != want {
		t.Fatalf("rules = %+v", p.Rules)
	}
	if len(p.Targets) != 1 || p.Targets[0].TunnelID != "t1" || p.Targets[0].NDMSName != "" || !p.Stricter {
		t.Fatalf("plan = %+v", p)
	}
}

func TestPlanStatic_Disabled(t *testing.T) {
	p := PlanStatic(StaticList{Enabled: false, Subnets: []string{"10.0.0.0/8"}})
	if p.Enable || !p.Rules[0].Enable {
		t.Fatalf("plan = %+v", p)
	}
	d := PlanDNS(DNSList{Enabled: false, ManualDomains: []string{"a.com"}, Subnets: []string{"1.2.3.0/24"}})
	if d.Enable {
		t.Fatalf("dns plan enabled: %+v", d)
	}
	for _, r := range d.Rules {
		if !r.Enable {
			t.Fatalf("dns rule disabled: %+v", r)
		}
	}
}

func TestLoadLegacy_MissingFilesEmpty(t *testing.T) {
	dns, static, err := LoadLegacy(t.TempDir())
	if err != nil || len(dns) != 0 || len(static) != 0 {
		t.Fatalf("got %v %v %v", dns, static, err)
	}
}

func TestLoadLegacy_SkipsForeignBackend(t *testing.T) {
	dir := t.TempDir()
	body := `{"lists":[{"id":"a"},{"id":"b","backend":"hydraroute"},{"id":"c","backend":"ndms"}]}`
	if err := os.WriteFile(filepath.Join(dir, "dns-routes.json"), []byte(body), 0o600); err != nil {
		t.Fatal(err)
	}
	st := `{"routeLists":[{"id":"s","tunnelID":"t","subnets":["1.1.1.0/24"],"enabled":true}]}`
	if err := os.WriteFile(filepath.Join(dir, "static-routes.json"), []byte(st), 0o600); err != nil {
		t.Fatal(err)
	}
	dns, static, err := LoadLegacy(dir)
	if err != nil || len(dns) != 2 || dns[0].ID != "a" || dns[1].ID != "c" {
		t.Fatalf("dns = %+v err=%v", dns, err)
	}
	if len(static) != 1 || static[0].TunnelID != "t" || !static[0].Enabled {
		t.Fatalf("static = %+v", static)
	}
}
