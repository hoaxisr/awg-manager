package subscription

import (
	"errors"
	"strings"
)

// ErrDetourWithBind — у подписки заданы и каскад, и привязка к интерфейсу: до
// серверов ведёт что-то одно.
var ErrDetourWithBind = errors.New("subscription: detour and bind_interface are mutually exclusive")

// CascadeTargets проверяет цель каскада; реализация — *singbox.Operator, одна
// с одиночными туннелями.
type CascadeTargets interface {
	CheckDetour(self, detour string) error
	DetourDNS(detour string) (string, error)
}

// SetCascadeTargets подключает проверку цели каскада; без неё (тесты) проверки нет.
func (s *Service) SetCascadeTargets(c CascadeTargets) { s.cascade = c }

// checkDial проверяет итоговую пару «каскад и привязка»; цель — только новую
// (changed): пропавшую у сохранённого каскада назовёт проверка конфига, а
// остальные настройки она не запирает.
func (s *Service) checkDial(detour, bind string, changed bool) error {
	if detour == "" {
		return nil
	}
	if bind != "" {
		return ErrDetourWithBind
	}
	if !changed || s.cascade == nil {
		return nil
	}
	return s.cascade.CheckDetour("", detour)
}

// memberDial — чем настройки подписки правят тело сервера
// (materializeMemberOutbound).
type memberDial struct {
	bind string
	// prevDetour — каскад, который стоит в телах сейчас: в телах из источника
	// его нет, в телах из слота это прежний каскад подписки.
	prevDetour string
	detour     string
	detourDNS  string // DNS-сервер цели (singbox.Operator.DetourDNS)
	mlkemOff   bool
}

func (s *Service) memberDial(sub *Subscription, prevDetour string) (memberDial, error) {
	d := memberDial{
		bind:       strings.TrimSpace(sub.BindInterface),
		prevDetour: prevDetour,
		detour:     sub.Detour,
		mlkemOff:   sub.MLKEMOff,
	}
	if s.cascade == nil {
		return d, nil
	}
	var err error
	d.detourDNS, err = s.cascade.DetourDNS(sub.Detour)
	return d, err
}
