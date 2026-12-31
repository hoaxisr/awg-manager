package subscription

import (
	"encoding/json"

	"github.com/hoaxisr/awg-manager/internal/singbox"
)

// materializeMemberOutbound patches tag, bind_interface and detour onto a
// parsed member outbound before it is committed to 13-subscriptions.json.
// Интерфейс может отсутствовать в ядре (модем не поднялся): привязка всё равно
// пишется — sing-box с ней стартует и подключается, когда интерфейс появится, а
// без неё серверы пошли бы через основное подключение (F1088).
func materializeMemberOutbound(raw []byte, tag string, d memberDial) []byte {
	var ob map[string]any
	if json.Unmarshal(raw, &ob) != nil {
		return replaceTag(raw, tag)
	}
	ob["tag"] = tag
	if d.bind != "" {
		ob["bind_interface"] = d.bind
	} else {
		delete(ob, "bind_interface")
	}
	singbox.SetDetour(ob, d.prevDetour, d.detour, d.detourDNS)
	// Снятая опция флаг не трогает: явный отказ мог прислать сам провайдер.
	if d.mlkemOff {
		disableRealityMLKEM(ob)
	}
	out, err := json.Marshal(ob)
	if err != nil {
		return replaceTag(raw, tag)
	}
	return out
}

// disableRealityMLKEM вырезает X25519MLKEM768 у outbound с включённым Reality:
// форк, как Xray, шлёт её по умолчанию, а ClientHello ~1,7 КБ на части сетей
// глушат (#944).
func disableRealityMLKEM(ob map[string]any) {
	for _, reality := range realityBlocks(ob) {
		if reality["enabled"] == true {
			reality["support_x25519mlkem768"] = false
		}
	}
}

// realityBlocks — reality самого outbound и отдельной загрузки xhttp
// (transport.download): у загрузки свой ClientHello.
func realityBlocks(ob map[string]any) []map[string]any {
	var out []map[string]any
	transport, _ := ob["transport"].(map[string]any)
	download, _ := transport["download"].(map[string]any)
	for _, holder := range []map[string]any{ob, download} {
		tls, _ := holder["tls"].(map[string]any)
		if reality, ok := tls["reality"].(map[string]any); ok {
			out = append(out, reality)
		}
	}
	return out
}

// clearRealityMLKEM снимает флаг с копии тела: тела из SubscriptionOutbounds
// общие с конфигом и снимком батча, менять их на месте нельзя.
func clearRealityMLKEM(raw []byte) []byte {
	var ob map[string]any
	if json.Unmarshal(raw, &ob) != nil {
		return raw
	}
	for _, reality := range realityBlocks(ob) {
		delete(reality, "support_x25519mlkem768")
	}
	out, err := json.Marshal(ob)
	if err != nil {
		return raw
	}
	return out
}
