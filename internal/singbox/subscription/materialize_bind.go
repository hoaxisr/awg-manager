package subscription

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
)

var sysClassNet = "/sys/class/net" //nolint:gochecknoglobals // overridden in tests

// materializeMemberOutbound patches tag and optional bind_interface onto a
// parsed member outbound before it is committed to 13-subscriptions.json.
// If bindInterface is specified but does not exist in the kernel, it is dropped
// (fail-open to avoid sing-box FATAL) and a warning is logged.
func materializeMemberOutbound(raw []byte, tag, bindInterface string, mlkemOff bool, logWarn func(action, target, msg string)) []byte {
	return materializeMemberOutboundWithEgress(raw, tag, bindInterface, "", false, mlkemOff, logWarn)
}

// materializeMemberOutboundWithEgress применяет к outbound'у подписки или
// сводной группы тег, либо detour (с очисткой dial-полей), либо bind_interface,
// а также флаг отключения X25519MLKEM768. clearDetour снимает унаследованный
// detour при переключении обратно на auto или bind_interface.
func materializeMemberOutboundWithEgress(raw []byte, tag, bindInterface, detour string, clearDetour, mlkemOff bool, logWarn func(action, target, msg string)) []byte {
	var ob map[string]any
	if json.Unmarshal(raw, &ob) != nil {
		return replaceTag(raw, tag)
	}
	ob["tag"] = tag
	if d := strings.TrimSpace(detour); d != "" {
		delete(ob, "bind_interface")
		delete(ob, "inet4_bind_address")
		delete(ob, "inet6_bind_address")
		delete(ob, "routing_mark")
		ob["detour"] = d
	} else {
		if clearDetour {
			delete(ob, "detour")
		}
		if bind := strings.TrimSpace(bindInterface); bind != "" {
			if !kernelInterfaceExists(bind) {
				// Drop missing interface to prevent FATAL crash in sing-box (#709)
				delete(ob, "bind_interface")
				if logWarn != nil {
					logWarn("subscription-bind", tag, fmt.Sprintf("bind_interface %q does not exist in kernel, dropped to prevent sing-box crash", bind))
				}
			} else {
				ob["bind_interface"] = bind
			}
		} else {
			delete(ob, "bind_interface")
		}
	}
	// Снятая опция флаг не трогает: явный отказ мог прислать сам провайдер.
	if mlkemOff {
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

func kernelInterfaceExists(name string) bool {
	if name == "" {
		return false
	}
	_, err := os.Stat(filepath.Join(sysClassNet, name))
	return err == nil
}
