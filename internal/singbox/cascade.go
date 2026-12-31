package singbox

import (
	"encoding/json"
	"errors"
	"fmt"

	"github.com/hoaxisr/awg-manager/internal/singbox/awgoutbounds"
)

// Каскад — outbound ходит до своего сервера через другой outbound (detour).
// Цель — выход AWG (15-awg.json) или одиночный туннель (10-tunnels.json);
// подписки и группы целью не бывают.
var (
	// ErrDetourTarget — тег не выход AWG и не одиночный туннель.
	ErrDetourTarget = errors.New("detour target is neither an AWG outbound nor a standalone tunnel")
	// ErrDetourCycle — цепочка каскадов возвращается к самому туннелю.
	ErrDetourCycle = errors.New("detour chain loops back to the tunnel itself")
)

// directExits — типы outbound, которые отправляют соединение прямо с роутера, без
// своего сервера, и группы: у группы участником может оказаться direct. block и
// bridge чужих соединений не пропускают вовсе, остальные типы ходят через сервер.
var directExits = map[string]bool{
	"direct": true, "desync": true, "desync2": true,
	"selector": true, "urltest": true, "fallback": true,
}

// IsDirectExit — с таким телом туннель целью каскада быть не может: трафик тех,
// кто через него ходит, ушёл бы напрямую.
func IsDirectExit(outbound json.RawMessage) bool {
	var ob map[string]any
	return json.Unmarshal(outbound, &ob) == nil && directExits[strOr(ob["type"], "")]
}

// SetAWGOutbounds подключает выходы 15-awg.json: тег → тег его DNS-сервера
// (awgoutbounds.OutboundDNS).
func (o *Operator) SetAWGOutbounds(list func() (map[string]string, error)) { o.awgOutbounds = list }

func (o *Operator) listAWGOutbounds() (map[string]string, error) {
	if o.awgOutbounds == nil {
		return nil, errors.New("detour: AWG outbounds are not wired")
	}
	return o.awgOutbounds()
}

// CheckDetour проверяет цель каскада; self — тег самого туннеля, "" у подписки.
func (o *Operator) CheckDetour(self, detour string) error {
	exits, err := o.listAWGOutbounds()
	if err != nil {
		return err
	}
	if _, ok := exits[detour]; ok {
		return nil
	}
	cfg, err := o.loadOrInitConfig()
	if err != nil {
		return err
	}
	next := map[string]string{}
	for _, t := range cfg.Tunnels() {
		if !directExits[t.Protocol] {
			next[t.Tag] = t.Detour
		}
	}
	if _, ok := next[detour]; !ok {
		return fmt.Errorf("%w: %q", ErrDetourTarget, detour)
	}
	// Шагов не больше, чем туннелей: чужая петля в файле обход не зациклит.
	for cur, n := detour, 0; cur != "" && n <= len(next); cur, n = next[cur], n+1 {
		if cur == self {
			return fmt.Errorf("%w: %q", ErrDetourCycle, detour)
		}
	}
	return nil
}

// DetourDNS — тег DNS-сервера выхода AWG, если он резолвит домены через себя;
// "" — своего DNS у цели нет.
func (o *Operator) DetourDNS(detour string) (string, error) {
	if detour == "" {
		return "", nil
	}
	exits, err := o.listAWGOutbounds()
	return exits[detour], err
}

// SetDetour меняет каскад outbound'а с prev на detour ("" — каскада нет); dns —
// DetourDNS цели. detour, который ставили не мы (провайдер подписки), остаётся.
//
// Привязка к интерфейсу с каскадом не живёт: до сервера ведёт цель. Имя сервера
// sing-box отдаёт цели как есть, и выход AWG резолвит его своим DNS; naive
// резолвит сам, поэтому ему сервер указывается явно.
func SetDetour(ob map[string]any, prev, detour, dns string) {
	if prev != "" {
		if strOr(ob["detour"], "") == prev {
			delete(ob, "detour")
		}
		if r, ok := ob["domain_resolver"].(map[string]any); ok && strOr(r["server"], "") == awgoutbounds.DNSTag(prev) {
			delete(ob, "domain_resolver")
		}
	}
	if detour == "" || strOr(ob["detour"], "") != "" {
		return
	}
	ob["detour"] = detour
	for _, k := range []string{"bind_interface", "inet4_bind_address", "inet6_bind_address", "routing_mark"} {
		delete(ob, k)
	}
	// У отдельной загрузки xhttp свой detour: с ним она пошла бы мимо каскада.
	if transport, ok := ob["transport"].(map[string]any); ok {
		if download, ok := transport["download"].(map[string]any); ok {
			delete(download, "detour")
		}
	}
	if _, own := ob["domain_resolver"]; dns != "" && !own && strOr(ob["type"], "") == "naive" {
		ob["domain_resolver"] = map[string]any{"server": dns}
	}
}

// withTunnelDetour приводит новое тело туннеля tag к его каскаду. Цель
// проверяется, только когда она сменилась: прежний detour, вписанный руками на
// чужой тег, не запирает правку остальных полей.
func (o *Operator) withTunnelDetour(cfg *Config, tag string, outbound json.RawMessage) (json.RawMessage, error) {
	var ob map[string]any
	if json.Unmarshal(outbound, &ob) != nil {
		return outbound, nil // отказ с причиной даст Config.UpdateTunnel
	}
	prev := ""
	for _, t := range cfg.Tunnels() {
		if t.Tag == tag {
			prev = t.Detour
		}
	}
	detour := strOr(ob["detour"], "")
	if detour == "" && prev == "" {
		return outbound, nil
	}
	if detour != "" && detour != prev {
		if err := o.CheckDetour(tag, detour); err != nil {
			return nil, err
		}
	}
	dns, err := o.DetourDNS(detour)
	if err != nil {
		return nil, err
	}
	delete(ob, "detour")
	SetDetour(ob, prev, detour, dns)
	return json.Marshal(ob)
}
