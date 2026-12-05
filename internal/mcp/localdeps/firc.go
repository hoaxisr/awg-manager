package localdeps

import (
	"context"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	mcpsrv "github.com/hoaxisr/awg-manager/internal/mcp"
)

const maxFIRCGroups = 32

func (l *Local) FIRCStatus(ctx context.Context, offset int) (mcpsrv.FIRCStatus, error) {
	r := l.c.FIRC
	if r == nil {
		return mcpsrv.FIRCStatus{}, errUnavailable("AWGM Route")
	}

	out := mcpsrv.FIRCStatus{
		Runtime:      "unknown",
		GroupsSource: "unknown",
		Groups:       []mcpsrv.FIRCGroupStatus{},
	}
	if l.c.RoutingEngine != nil {
		if engine, known := l.c.RoutingEngine(); known {
			selected := strings.EqualFold(strings.TrimSpace(engine), "firc")
			out.Selected = &selected
		}
	}
	if out.Selected == nil || !*out.Selected {
		return out, nil
	}

	readCtx, cancel := context.WithTimeout(ctx, 2*time.Second)
	groups, err := r.Groups(readCtx)
	cancel()
	if err := ctx.Err(); err != nil {
		return mcpsrv.FIRCStatus{}, err
	}
	// Пакет не в ready, демон не отвечает или ответ без списка — состав
	// групп неизвестен.
	if err != nil || groups == nil {
		return out, nil
	}
	out.Runtime = "responding"
	out.GroupsSource = "runtime"

	total := len(groups)
	out.GroupsTotal = &total
	start := min(offset, total)
	end := min(start+maxFIRCGroups, total)
	out.GroupsComplete = start == 0 && end == total
	for _, g := range groups[start:end] {
		out.Groups = append(out.Groups, fircGroupStatus(g))
	}
	return out, nil
}

func fircGroupStatus(g fircpkg.GroupBrief) mcpsrv.FIRCGroupStatus {
	row := mcpsrv.FIRCGroupStatus{
		ID: sanitizeLabel(g.ID), Name: sanitizeLabel(g.Name), Enabled: g.Enable,
		ConfiguredOutbounds: make([]string, 0, len(g.Interface)),
	}
	for _, iface := range g.Interface {
		row.ConfiguredOutbounds = append(row.ConfiguredOutbounds, sanitizeLabel(iface))
	}
	// fircd supplies a reason for every non-live group. Older or partial
	// responses lacking both indicators leave liveness unknown.
	if !g.Live && g.LiveReason == "" {
		return row
	}
	row.Live = &g.Live
	// fircd can echo interface[0] as active on a non-live group. The dns,
	// block and blackhole targets are actions and have no egress interface.
	if g.Enable && g.Live && g.Active != "block" && g.Active != "blackhole" && g.Active != "dns" {
		row.ActiveOutbound = sanitizeLabel(g.Active)
	}
	return row
}
