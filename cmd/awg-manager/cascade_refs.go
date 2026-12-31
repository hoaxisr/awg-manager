package main

import (
	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
)

// cascadeRefs — tunnelservice.CascadeRefChecker: кто ходит через теги по файлам
// слотов и по настройкам подписок.
type cascadeRefs struct {
	orch *singboxorch.Orchestrator
	subs *subscription.Service
}

func (a *app) cascade() cascadeRefs { return cascadeRefs{orch: a.sbOrch, subs: a.subSvc} }

func (c cascadeRefs) CascadeUsers(tags []string) (subscriptions, tunnels []string, err error) {
	users, err := c.orch.DetourUsers(tags)
	if err != nil {
		return nil, nil, err
	}
	subscriptions, tunnels = c.subs.CascadeUsers(tags, users)
	return subscriptions, tunnels, nil
}
