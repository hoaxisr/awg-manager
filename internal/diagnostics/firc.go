package diagnostics

import (
	"context"
	"time"

	"github.com/hoaxisr/awg-manager/internal/fircpkg"
)

// FircForDiag — чтение групп AWGM Route (firc) для отчёта.
type FircForDiag interface {
	Groups(ctx context.Context) ([]fircpkg.GroupBrief, error)
	GroupsWithRules(ctx context.Context) ([]fircpkg.GroupDetail, error)
}

// FircInfo — раздел AWGM Route в отчёте. Содержимое правил и адреса списков
// сюда намеренно не попадают: только живость и счётчики.
type FircInfo struct {
	State   string          `json:"state"`
	Version string          `json:"version,omitempty"`
	Error   string          `json:"error,omitempty"`
	Groups  []FircGroupInfo `json:"groups,omitempty"`
}

type FircGroupInfo struct {
	Name       string   `json:"name"`
	Enabled    bool     `json:"enabled"`
	Live       bool     `json:"live"`
	LiveReason string   `json:"liveReason,omitempty"`
	Interfaces []string `json:"interfaces,omitempty"`
	Rules      int      `json:"rules"`
	Lists      int      `json:"lists"`
}

const fircCollectTimeout = 5 * time.Second

func (r *Runner) collectFirc(ctx context.Context) *FircInfo {
	if r.deps.Firc == nil && r.deps.FircDetect == nil {
		return nil
	}
	info := &FircInfo{}
	if r.deps.FircDetect != nil {
		pkg, err := r.deps.FircDetect()
		if err != nil {
			info.Error = err.Error()
			return info
		}
		info.State, info.Version = string(pkg.State), pkg.Version
		if pkg.State != fircpkg.StateReady {
			return info
		}
	}
	if r.deps.Firc == nil {
		return info
	}

	ctx, cancel := context.WithTimeout(ctx, fircCollectTimeout)
	defer cancel()
	brief, err := r.deps.Firc.Groups(ctx)
	if err != nil {
		info.Error = err.Error()
		return info
	}
	// Счётчики — дополнение к живости: без них раздел всё равно полезен.
	counts := map[string][2]int{}
	if detail, err := r.deps.Firc.GroupsWithRules(ctx); err == nil {
		for _, d := range detail {
			counts[d.ID] = [2]int{len(d.Rules), len(d.Lists)}
		}
	}
	for _, g := range brief {
		c := counts[g.ID]
		info.Groups = append(info.Groups, FircGroupInfo{
			Name:       g.Name,
			Enabled:    g.Enable,
			Live:       g.Live,
			LiveReason: g.LiveReason,
			Interfaces: []string(g.Interface),
			Rules:      c[0],
			Lists:      c[1],
		})
	}
	return info
}
