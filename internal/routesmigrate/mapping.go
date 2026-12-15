package routesmigrate

import (
	"fmt"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/ipfamily"
)

const (
	maxLists   = 16 // предел подписок на группу firc
	maxTargets = 4  // предел выходов на группу firc
)

// Target — выход правила NDMS. NDMSName у статических списков пуст
// (выводится позже из TunnelID).
type Target struct {
	TunnelID string
	NDMSName string
	Reject   bool
}

// Plan — что получится из одного правила NDMS.
type Plan struct {
	Kind     string // "dns" | "static"
	SourceID string
	Name     string
	Enable   bool
	Rules    []fircpkg.NewRule
	Lists    []string
	Targets  []Target
	Losses   []string
	Stricter bool // есть выход без reject
}

func isGeoTag(s string) bool {
	return strings.HasPrefix(s, "geosite:") || strings.HasPrefix(s, "geoip:")
}

// PlanDNS строит план для DNS-списка.
func PlanDNS(l DNSList) Plan {
	p := Plan{Kind: "dns", SourceID: l.ID, Name: l.Name, Enable: l.Enabled}
	for _, d := range l.ManualDomains {
		if isGeoTag(d) {
			p.Losses = append(p.Losses, fmt.Sprintf("тег %s не переносится", d))
			continue
		}
		p.Rules = append(p.Rules, fircpkg.NewRule{Type: "namespace", Rule: d, Enable: true})
	}
	skip6 := l.SkipIPv6 != nil && *l.SkipIPv6
	skipped6 := 0
	for _, s := range l.Subnets {
		switch {
		case isGeoTag(s):
			p.Losses = append(p.Losses, fmt.Sprintf("тег %s не переносится", s))
		case ipfamily.IsIPv6(s):
			if skip6 {
				skipped6++
				continue
			}
			p.Rules = append(p.Rules, fircpkg.NewRule{Type: "subnet6", Rule: s, Enable: true})
		default:
			p.Rules = append(p.Rules, fircpkg.NewRule{Type: "subnet", Rule: s, Enable: true})
		}
	}
	if skipped6 > 0 {
		p.Losses = append(p.Losses, fmt.Sprintf("IPv6-записи не переносятся из-за «без IPv6»: %d", skipped6))
	}
	for i, sub := range l.Subscriptions {
		if i >= maxLists {
			p.Losses = append(p.Losses, fmt.Sprintf("подписка %s не помещается в %d", sub.URL, maxLists))
			continue
		}
		p.Lists = append(p.Lists, sub.URL)
	}
	if len(l.Excludes) > 0 {
		p.Losses = append(p.Losses, fmt.Sprintf("исключения доменов не переносятся: %s", strings.Join(l.Excludes, ", ")))
	}
	if len(l.ExcludeSubnets) > 0 {
		p.Losses = append(p.Losses, fmt.Sprintf("исключения подсетей не переносятся: %s", strings.Join(l.ExcludeSubnets, ", ")))
	}
	if l.IconURL != "" {
		p.Losses = append(p.Losses, "значок "+l.IconURL+" не переносится")
	}
	for i, r := range l.Routes {
		if i >= maxTargets {
			p.Losses = append(p.Losses, fmt.Sprintf("выход %s не помещается в %d", targetLabel(r), maxTargets))
			continue
		}
		reject := r.Fallback == "reject"
		p.Targets = append(p.Targets, Target{TunnelID: r.TunnelID, NDMSName: r.Interface, Reject: reject})
		if !reject {
			p.Stricter = true
		}
	}
	return p
}

func targetLabel(r RouteTarget) string {
	if r.Interface != "" {
		return r.Interface
	}
	return r.TunnelID
}

// PlanStatic строит план для статического списка (только IPv4).
func PlanStatic(l StaticList) Plan {
	p := Plan{Kind: "static", SourceID: l.ID, Name: l.Name, Enable: l.Enabled}
	for _, s := range l.Subnets {
		cidr, comment := parseSubnetComment(s)
		p.Rules = append(p.Rules, fircpkg.NewRule{Type: "subnet", Rule: cidr, Enable: true, Comment: comment})
	}
	if l.IconURL != "" {
		p.Losses = append(p.Losses, "значок "+l.IconURL+" не переносится")
	}
	reject := l.Fallback == "reject"
	p.Targets = []Target{{TunnelID: l.TunnelID, Reject: reject}}
	p.Stricter = !reject
	return p
}

// parseSubnetComment — копия staticroute.ParseSubnetComment: разбор
// "1.2.3.4/32 !comment". Пакет staticroute удаляется позже.
func parseSubnetComment(s string) (cidr, comment string) {
	s = strings.TrimSpace(s)
	idx := strings.Index(s, "!")
	if idx == -1 {
		return s, ""
	}
	cidr = strings.TrimSpace(s[:idx])
	comment = strings.TrimSpace(s[idx+1:])
	if cidr == "" && comment == "" {
		return s, ""
	}
	return cidr, comment
}
