package main

import (
	"errors"

	singboxorch "github.com/hoaxisr/awg-manager/internal/singbox/orchestrator"
	"github.com/hoaxisr/awg-manager/internal/singbox/subscription"
)

// cascadeRefs — tunnelservice.CascadeRefChecker: кто ходит через теги по файлам
// слотов и по настройкам подписок. subs nil — настройки не прочитаны.
type cascadeRefs struct {
	orch *singboxorch.Orchestrator
	subs *subscription.Service
}

func (a *app) cascade() cascadeRefs {
	if a.subStore == nil { // причина — в журнале загрузки
		return cascadeRefs{orch: a.sbOrch}
	}
	return cascadeRefs{orch: a.sbOrch, subs: a.subSvc}
}

func (c cascadeRefs) CascadeUsers(tags []string) (subscriptions, tunnels []string, err error) {
	if c.subs == nil {
		return nil, nil, errors.New("subscriptions.json was not read at startup: cannot tell which subscriptions connect through this outbound")
	}
	users, err := c.orch.DetourUsers(tags)
	if err != nil {
		return nil, nil, err
	}
	subscriptions, tunnels = c.subs.CascadeUsers(tags, users)
	return subscriptions, tunnels, nil
}
