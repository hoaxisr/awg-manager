// Package routesmigrate переносит правила NDMS (DNS-маршруты и статические
// IP-маршруты) в группы firc.
package routesmigrate

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
)

// DNSList — запись dns-routes.json (зеркало dnsroute.DomainList; пакет не
// импортируем, он уходит вместе со старым рантаймом).
type DNSList struct {
	ID             string         `json:"id"`
	Name           string         `json:"name"`
	ManualDomains  []string       `json:"manualDomains"`
	Excludes       []string       `json:"excludes,omitempty"`
	ExcludeSubnets []string       `json:"excludeSubnets,omitempty"`
	Subnets        []string       `json:"subnets,omitempty"`
	Subscriptions  []Subscription `json:"subscriptions,omitempty"`
	Routes         []RouteTarget  `json:"routes"`
	Enabled        bool           `json:"enabled"`
	Backend        string         `json:"backend,omitempty"`
	IconURL        string         `json:"iconUrl,omitempty"`
	SkipIPv6       *bool          `json:"skipIPv6,omitempty"`
	GroupSlug      string         `json:"groupSlug,omitempty"`
}

// Subscription — подписка списка (dnsroute.Subscription).
type Subscription struct {
	URL  string `json:"url"`
	Name string `json:"name"`
}

// RouteTarget — выход списка (dnsroute.RouteTarget).
type RouteTarget struct {
	Interface string `json:"interface"`
	TunnelID  string `json:"tunnelId"`
	Fallback  string `json:"fallback,omitempty"`
}

// StaticList — запись static-routes.json (зеркало storage.StaticRouteList
// 2.22; тип удалён вместе со старым рантаймом).
type StaticList struct {
	ID       string   `json:"id"`
	Name     string   `json:"name"`
	TunnelID string   `json:"tunnelID"`
	Subnets  []string `json:"subnets"`
	Fallback string   `json:"fallback,omitempty"`
	IconURL  string   `json:"iconUrl,omitempty"`
	Enabled  bool     `json:"enabled"`
}

// LoadLegacy читает старые файлы из dataDir. Нет файла — пусто. Списки
// чужого бэкенда (не "" и не "ndms") пропускаются.
func LoadLegacy(dataDir string) (dns []DNSList, static []StaticList, err error) {
	var d struct {
		Lists []DNSList `json:"lists"`
	}
	if err := readJSON(filepath.Join(dataDir, "dns-routes.json"), &d); err != nil {
		return nil, nil, err
	}
	for _, l := range d.Lists {
		if l.Backend == "" || l.Backend == "ndms" {
			dns = append(dns, l)
		}
	}
	var s struct {
		RouteLists []StaticList `json:"routeLists"`
	}
	if err := readJSON(filepath.Join(dataDir, "static-routes.json"), &s); err != nil {
		return nil, nil, err
	}
	return dns, s.RouteLists, nil
}

func readJSON(path string, v any) error {
	raw, err := os.ReadFile(path)
	if os.IsNotExist(err) {
		return nil
	}
	if err != nil {
		return fmt.Errorf("read %s: %w", filepath.Base(path), err)
	}
	if err := json.Unmarshal(raw, v); err != nil {
		return fmt.Errorf("parse %s: %w", filepath.Base(path), err)
	}
	return nil
}
