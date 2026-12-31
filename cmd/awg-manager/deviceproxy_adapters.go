package main

import (
	"context"
	"fmt"
	"sort"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/deviceproxy"
	"github.com/hoaxisr/awg-manager/internal/singbox/router"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
)

// deviceproxySubscriptionOutboundsAdapter adapts *subscription.Service to
// the deviceproxy.SubscriptionOutboundsCatalog interface, exposing enabled
// subscription selector/urltest outbounds and enabled aggregate groups as
// device-proxy targets without creating a direct dependency from the
// subscription package on deviceproxy.
type deviceproxySubscriptionOutboundsAdapter struct {
	src *subscription.Service
}

func (a *deviceproxySubscriptionOutboundsAdapter) ListDeviceProxyOutbounds() []deviceproxy.SubscriptionOutboundInfo {
	if a == nil || a.src == nil {
		return nil
	}
	subs := a.src.List()
	groups := a.src.ListGroups()
	out := make([]deviceproxy.SubscriptionOutboundInfo, 0, len(subs)+len(groups))

	for _, sub := range subs {
		if !sub.Enabled || sub.SelectorTag == "" || len(sub.MemberTags) == 0 {
			continue
		}
		active := sub.ActiveMember
		if active == "" && len(sub.MemberTags) > 0 {
			active = sub.MemberTags[0]
		}
		detail := active
		for _, m := range sub.Members {
			if m.Tag != active {
				continue
			}
			parts := []string{}
			if strings.TrimSpace(m.Label) != "" {
				parts = append(parts, strings.TrimSpace(m.Label))
			}
			if m.Protocol != "" {
				parts = append(parts, strings.ToUpper(m.Protocol))
			}
			if m.Server != "" {
				parts = append(parts, fmt.Sprintf("%s:%d", m.Server, m.Port))
			}
			if len(parts) > 0 {
				detail = strings.Join(parts, " · ")
			}
			break
		}
		out = append(out, deviceproxy.SubscriptionOutboundInfo{
			Tag:    sub.SelectorTag,
			Kind:   "subscription",
			Label:  labelOr(sub.Label, sub.ID),
			Detail: detail,
		})
	}

	for _, g := range groups {
		if !g.Enabled || g.Tag == "" {
			continue
		}
		// Группа попадает в 13-subscriptions.json только при непустом
		// разрешённом наборе членов; битый фильтр тоже не даёт outbound'а
		// (зеркалит stageGroupsExcept).
		members, err := a.src.ResolveGroupMembers(g)
		if err != nil || len(members) == 0 {
			continue
		}
		mode := g.EffectiveMode()
		detail := fmt.Sprintf("%s · %d", mode, len(members))
		if mode == subscription.ModeFallback && g.DirectFirst {
			detail += " (+direct)"
		}
		out = append(out, deviceproxy.SubscriptionOutboundInfo{
			Tag:    g.Tag,
			Kind:   "group",
			Label:  labelOr(g.Label, g.Tag),
			Detail: detail,
		})
	}

	sort.Slice(out, func(i, j int) bool {
		if out[i].Label != out[j].Label {
			return out[i].Label < out[j].Label
		}
		return out[i].Tag < out[j].Tag
	})
	return out
}

// OutboundLabel — название подписки или группы по тегу её outbound'а, в том
// числе выключенной или опустевшей; "" — тег не их.
func (a *deviceproxySubscriptionOutboundsAdapter) OutboundLabel(tag string) string {
	if a.src == nil || tag == "" {
		return ""
	}
	for _, g := range a.src.ListGroups() {
		if g.Tag == tag {
			return labelOr(g.Label, g.Tag)
		}
	}
	for _, sub := range a.src.List() {
		if sub.SelectorTag == tag {
			return labelOr(sub.Label, sub.ID)
		}
	}
	return ""
}

func labelOr(label, fallback string) string {
	if label = strings.TrimSpace(label); label != "" {
		return label
	}
	return fallback
}

// deviceproxyRouterOutboundsAdapter adapts *router.ServiceImpl to the
// deviceproxy.RouterOutboundsCatalog interface, exposing router-defined
// outbounds (20-router.json) as device-proxy targets. Only Source=="router"
// entries are returned (subscription composites are surfaced separately via
// SubscriptionOutboundsCatalog).
type deviceproxyRouterOutboundsAdapter struct {
	src compositeOutboundLister
}

// compositeOutboundLister — единственный метод *router.ServiceImpl, нужный
// адаптеру; шов для теста.
type compositeOutboundLister interface {
	ListCompositeOutbounds(ctx context.Context) ([]router.CompositeOutboundView, error)
}

func (a *deviceproxyRouterOutboundsAdapter) ListDeviceProxyRouterOutbounds() []deviceproxy.RouterOutboundInfo {
	if a == nil || a.src == nil {
		return nil
	}
	views, err := a.src.ListCompositeOutbounds(context.Background())
	if err != nil {
		return nil
	}
	out := make([]deviceproxy.RouterOutboundInfo, 0, len(views))
	for _, v := range views {
		if v.Source != "router" {
			continue
		}
		o := v.Outbound
		detail := ""
		if o.Type == "direct" {
			if o.BindInterface != "" {
				detail = "direct · " + o.BindInterface
			} else {
				detail = "direct"
			}
		} else {
			detail = fmt.Sprintf("%s · %d", o.Type, len(o.Outbounds))
		}
		out = append(out, deviceproxy.RouterOutboundInfo{
			Tag:    o.Tag,
			Label:  o.Tag,
			Detail: detail,
			// Определение композита нужно device-proxy для graceful-
			// деградации: когда слот 20 припаркован (движок выключен),
			// селектор слота 30 подставляет default-член композита
			// вместо висячей ссылки на его тег (issue #465).
			DefaultMember: o.Default,
			Members:       append([]string(nil), o.Outbounds...),
		})
	}
	sort.Slice(out, func(i, j int) bool {
		return out[i].Label < out[j].Label
	})
	return out
}
