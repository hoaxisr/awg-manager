package vlink

import (
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"net/url"
	"strconv"
	"strings"
)

var ErrEncodeUnsupported = errors.New("vlink: outbound type cannot be encoded as share-link")

// EncodeOutbound serializes a sing-box outbound JSON object into a share-link URI.
// label becomes the URI fragment (#name); when empty, the outbound "tag" is used.
func EncodeOutbound(raw json.RawMessage, label string) (string, error) {
	var ob map[string]any
	if err := json.Unmarshal(raw, &ob); err != nil {
		return "", fmt.Errorf("vlink: encode: %w", err)
	}
	if label == "" {
		if tag, _ := ob["tag"].(string); tag != "" {
			label = tag
		}
	}
	typ, _ := ob["type"].(string)
	switch typ {
	case "vless":
		return encodeVless(ob, label)
	case "vmess":
		return encodeVMess(ob, label)
	case "anytls":
		return encodeAnyTLS(ob, label)
	case "trojan":
		return encodeTrojan(ob, label)
	case "shadowsocks":
		return encodeShadowsocks(ob, label)
	case "hysteria2":
		return encodeHysteria2(ob, label)
	case "naive":
		return encodeNaive(ob, label)
	case "mieru":
		return encodeMieru(ob, label)
	default:
		return "", fmt.Errorf("%w: %q", ErrEncodeUnsupported, typ)
	}
}

func encodeVless(ob map[string]any, label string) (string, error) {
	uuid, _ := ob["uuid"].(string)
	if uuid == "" {
		return "", errors.New("vlink: vless: missing uuid")
	}
	host, _ := ob["server"].(string)
	if host == "" {
		return "", errors.New("vlink: vless: missing server")
	}
	port := intFromAny(ob["server_port"])
	if port <= 0 || port > 65535 {
		return "", errors.New("vlink: vless: invalid server_port")
	}

	u := &url.URL{
		Scheme: "vless",
		Host:   netJoinHostPort(host, port),
		User:   url.User(uuid),
	}
	q, err := streamQueryFromOutbound(ob)
	if err != nil {
		return "", err
	}
	if flow, _ := ob["flow"].(string); flow != "" {
		q.Set("flow", flow)
	}
	if enc, _ := ob["encryption"].(string); enc != "" {
		q.Set("encryption", enc)
	}
	u.RawQuery = q.Encode()
	if label != "" {
		u.Fragment = label
	}
	return u.String(), nil
}

func encodeTrojan(ob map[string]any, label string) (string, error) {
	password, _ := ob["password"].(string)
	if password == "" {
		return "", errors.New("vlink: trojan: missing password")
	}
	host, _ := ob["server"].(string)
	if host == "" {
		return "", errors.New("vlink: trojan: missing server")
	}
	port := intFromAny(ob["server_port"])
	if port <= 0 || port > 65535 {
		return "", errors.New("vlink: trojan: invalid server_port")
	}

	u := &url.URL{
		Scheme: "trojan",
		Host:   netJoinHostPort(host, port),
		User:   url.User(password),
	}
	q, err := streamQueryFromOutbound(ob)
	if err != nil {
		return "", err
	}
	if sec := q.Get("security"); sec == "" {
		q.Set("security", "tls")
	}
	u.RawQuery = q.Encode()
	if label != "" {
		u.Fragment = label
	}
	return u.String(), nil
}

func encodeShadowsocks(ob map[string]any, label string) (string, error) {
	method, _ := ob["method"].(string)
	password, _ := ob["password"].(string)
	if method == "" || password == "" {
		return "", errors.New("vlink: shadowsocks: missing method or password")
	}
	host, _ := ob["server"].(string)
	if host == "" {
		return "", errors.New("vlink: shadowsocks: missing server")
	}
	port := intFromAny(ob["server_port"])
	if port <= 0 || port > 65535 {
		return "", errors.New("vlink: shadowsocks: invalid server_port")
	}

	// SIP002: userinfo is base64url(method:password). Plain percent-encoded
	// userinfo (url.UserPassword) is not percent-decoded by standard SS clients
	// nor by this package's parser, so a password with reserved characters
	// (@ : / # %) would decode wrong. base64url is URL-safe → no extra escaping.
	userinfo := base64.RawURLEncoding.EncodeToString([]byte(method + ":" + password))
	q, err := streamQueryFromOutbound(ob)
	if err != nil {
		return "", err
	}
	u := &url.URL{
		Scheme: "ss",
		Host:   netJoinHostPort(host, port),
		User:   url.User(userinfo),
	}
	u.RawQuery = q.Encode()
	if label != "" {
		u.Fragment = label
	}
	return u.String(), nil
}

func encodeHysteria2(ob map[string]any, label string) (string, error) {
	password, _ := ob["password"].(string)
	if password == "" {
		return "", errors.New("vlink: hysteria2: missing password")
	}
	host, _ := ob["server"].(string)
	if host == "" {
		// У узла с реле адреса нет по построению, и схема ссылки hysteria2://
		// не умеет описать ни адрес реле, ни его STUN-серверы.
		if _, viaRealm := ob["realm"]; viaRealm {
			return "", errors.New("vlink: hysteria2: realm has no share-link form")
		}
		return "", errors.New("vlink: hysteria2: missing server")
	}
	port := intFromAny(ob["server_port"])
	if port <= 0 || port > 65535 {
		return "", errors.New("vlink: hysteria2: invalid server_port")
	}

	u := &url.URL{
		Scheme: "hysteria2",
		Host:   netJoinHostPort(host, port),
		User:   url.User(password),
	}
	q := url.Values{}

	if tls, _ := ob["tls"].(map[string]any); tls != nil {
		if sni, _ := tls["server_name"].(string); sni != "" {
			q.Set("sni", sni)
		}
		if alpn := stringSliceFromAny(tls["alpn"]); len(alpn) > 0 {
			q.Set("alpn", strings.Join(alpn, ","))
		}
		if tls["insecure"] == true {
			q.Set("insecure", "1")
		}
		if ech, _ := tls["ech"].(map[string]any); ech != nil && ech["enabled"] == true {
			q.Set("ech", "1")
		}
	}

	if ports := stringSliceFromAny(ob["server_ports"]); len(ports) > 0 {
		q.Set("mport", encodeMport(ports))
	}
	if hop, _ := ob["hop_interval"].(string); hop != "" {
		q.Set("hop_interval", hop)
	}
	// Ниже — ключи, имена которых совпадают с ключами аутбаунда: у схемы
	// hysteria2:// своих параметров под них нет, а терять настройки при
	// экспорте значит отдавать умолчания вместо описанного узла (F363).
	for _, key := range []string{"hop_interval_max", "bbr_profile", "idle_timeout", "keep_alive_period"} {
		if v, _ := ob[key].(string); v != "" {
			q.Set(key, v)
		}
	}
	for _, key := range []string{"stream_receive_window", "connection_receive_window", "max_concurrent_streams"} {
		if n := intFromAny(ob[key]); n > 0 {
			q.Set(key, strconv.Itoa(n))
		}
	}
	for _, key := range []string{"disable_path_mtu_discovery", "disable_chrome_parrot", "brutal_debug"} {
		if ob[key] == true {
			q.Set(key, "1")
		}
	}
	if obfs, _ := ob["obfs"].(map[string]any); obfs != nil {
		if t, _ := obfs["type"].(string); t != "" {
			q.Set("obfs", t)
		}
		if pw, _ := obfs["password"].(string); pw != "" {
			q.Set("obfs-password", pw)
		}
		if n := intFromAny(obfs["min_packet_size"]); n > 0 {
			q.Set("obfs-min-packet-size", strconv.Itoa(n))
		}
		if n := intFromAny(obfs["max_packet_size"]); n > 0 {
			q.Set("obfs-max-packet-size", strconv.Itoa(n))
		}
	}
	// brutal движок включает по ненулевому up_mbps (sing-quic: actualTx > 0 →
	// BrutalSender); down_mbps — объявленная серверу скорость приёма, она
	// работает и на BBR. Поэтому congestion=brutal пишется только под up_mbps,
	// а значения — каждое само по себе (F360, F363).
	up, down := intFromAny(ob["up_mbps"]), intFromAny(ob["down_mbps"])
	if up > 0 {
		q.Set("congestion", "brutal")
		q.Set("brutal_up", strconv.Itoa(up))
	}
	if down > 0 {
		q.Set("brutal_down", strconv.Itoa(down))
	}

	u.RawQuery = q.Encode()
	if label != "" {
		u.Fragment = label
	}
	return u.String(), nil
}

func encodeNaive(ob map[string]any, label string) (string, error) {
	username, _ := ob["username"].(string)
	password, _ := ob["password"].(string)
	if username == "" && password == "" {
		return "", errors.New("vlink: naive: missing credentials")
	}
	host, _ := ob["server"].(string)
	if host == "" {
		return "", errors.New("vlink: naive: missing server")
	}
	port := intFromAny(ob["server_port"])
	if port <= 0 || port > 65535 {
		return "", errors.New("vlink: naive: invalid server_port")
	}

	scheme := "http"
	var serverName string
	if tls, _ := ob["tls"].(map[string]any); tls != nil && tls["enabled"] == true {
		scheme = "https"
		serverName, _ = tls["server_name"].(string)
	}
	if quic, _ := ob["quic"].(bool); quic {
		scheme = "quic"
	}

	u := &url.URL{
		Scheme: scheme,
		Host:   netJoinHostPort(host, port),
		User:   url.UserPassword(username, password),
	}
	if serverName != "" && serverName != host {
		q := url.Values{}
		q.Set("sni", serverName)
		u.RawQuery = q.Encode()
	}
	if label != "" {
		u.Fragment = label
	}
	return "naive+" + u.String(), nil
}

func encodeMieru(ob map[string]any, label string) (string, error) {
	username, _ := ob["username"].(string)
	password, _ := ob["password"].(string)
	if username == "" {
		return "", errors.New("vlink: mieru: missing username")
	}
	if password == "" {
		return "", errors.New("vlink: mieru: missing password")
	}
	host, _ := ob["server"].(string)
	if host == "" {
		return "", errors.New("vlink: mieru: missing server")
	}
	transport, _ := ob["transport"].(string)
	if transport == "" {
		transport = "TCP"
	}

	q := url.Values{}
	profile := label
	if profile == "" {
		if tag, _ := ob["tag"].(string); tag != "" {
			profile = tag
		} else {
			profile = "default"
		}
	}
	q.Set("profile", profile)

	port := intFromAny(ob["server_port"])
	if port > 0 {
		q.Add("port", strconv.Itoa(port))
		q.Add("protocol", transport)
	}
	for _, spec := range stringSliceFromAny(ob["server_ports"]) {
		q.Add("port", decodeMieruPortSpec(spec))
		q.Add("protocol", transport)
	}
	if len(q["port"]) == 0 {
		return "", errors.New("vlink: mieru: missing server port")
	}
	if mux, _ := ob["multiplexing"].(string); mux != "" {
		q.Set("multiplexing", mux)
	}
	if tp, _ := ob["traffic_pattern"].(string); tp != "" {
		q.Set("traffic-pattern", tp)
	}

	u := &url.URL{
		Scheme:   "mierus",
		Host:     host,
		User:     url.UserPassword(username, password),
		RawQuery: q.Encode(),
	}
	return u.String(), nil
}

// outboundTLSEnabled — включён ли у аутбаунда TLS или Reality.
func outboundTLSEnabled(ob map[string]any) bool {
	tls, _ := ob["tls"].(map[string]any)
	if tls == nil {
		return false
	}
	if tls["enabled"] == true {
		return true
	}
	reality, _ := tls["reality"].(map[string]any)
	return reality != nil && reality["enabled"] == true
}

func streamQueryFromOutbound(ob map[string]any) (url.Values, error) {
	q := url.Values{}

	network := "tcp"
	if transport, _ := ob["transport"].(map[string]any); transport != nil {
		switch ttype := strings.ToLower(stringFromAny(transport["type"])); ttype {
		case "", "tcp":
			// no transport / explicit tcp — plain network, nothing to add
		case "ws":
			network = "ws"
			ed := intFromAny(transport["max_early_data"])
			if path, _ := transport["path"].(string); path != "" {
				if ed > 0 {
					path = path + "?ed=" + strconv.Itoa(ed)
				}
				q.Set("path", path)
			}
			// "?ed=" в пути подразумевает Sec-WebSocket-Protocol — так его
			// читают и mihomo, и мы. Любое другое имя (в том числе пустое,
			// то есть early data прямо в пути) круг иначе потеряет, поэтому
			// оно уезжает отдельным параметром.
			if header, _ := transport["early_data_header_name"].(string); ed > 0 && header != "Sec-WebSocket-Protocol" {
				q.Set("ed", strconv.Itoa(ed))
				q.Set("eh", header)
			}
			if headers, _ := transport["headers"].(map[string]any); headers != nil {
				if host, _ := headers["Host"].(string); host != "" {
					q.Set("host", host)
				}
			}
		case "grpc":
			network = "grpc"
			if svc, _ := transport["service_name"].(string); svc != "" {
				q.Set("serviceName", svc)
			}
		case "http":
			// Транспорт http БЕЗ TLS — это HTTP/1.1-обфускация заголовком, то
			// есть tcp+headerType=http у ссылки; h2 у чужих клиентов
			// подразумевает TLS, и ссылка с ним не заработает. Зеркало ветки
			// разбора в stream.go (#904, F322).
			if outboundTLSEnabled(ob) {
				network = "h2"
			} else {
				network = "tcp"
				q.Set("type", "tcp") // headerType без своего транспорта чужой парсер не поймёт
				q.Set("headerType", "http")
			}
			// Метод пишем всегда, когда транспорт без TLS: пустое поле у
			// sing-box означает PUT (client.go), а обратный разбор ссылки
			// подставляет GET — без явного значения метод мутировал бы на
			// круге экспорт→импорт.
			method, _ := transport["method"].(string)
			switch {
			case method != "":
				q.Set("method", method)
			case network == "tcp":
				q.Set("method", "PUT")
			}
			if path, _ := transport["path"].(string); path != "" {
				q.Set("path", path)
			}
			if hosts := stringSliceFromAny(transport["host"]); len(hosts) > 0 {
				q.Set("host", hosts[0])
			}
		case "httpupgrade":
			network = "httpupgrade"
			if path, _ := transport["path"].(string); path != "" {
				q.Set("path", path)
			}
			// httpupgrade host is a top-level string (not headers.Host like ws).
			if host, _ := transport["host"].(string); host != "" {
				q.Set("host", host)
			}
		case "xhttp":
			network = "xhttp"
			if path, _ := transport["path"].(string); path != "" {
				q.Set("path", path)
			}
			// xhttp host is a top-level string (not headers.Host like ws).
			if host, _ := transport["host"].(string); host != "" {
				q.Set("host", host)
			}
			if mode, _ := transport["mode"].(string); mode != "" {
				q.Set("mode", mode)
			}
			// Обратно в downloadSettings Xray загрузку не выразить без своего
			// конвертера TLS; ссылка без неё молча не заработала бы.
			if transport["download"] != nil {
				return nil, fmt.Errorf("vlink: xhttp download cannot be exported to a link")
			}
			// Everything else xhttp carries travels in Xray's extra= object,
			// x_padding_bytes included: since #797 it can come from the link
			// rather than from our default, so dropping it would lose it.
			if extra := xhttpExtraFromTransport(transport); extra != "" {
				q.Set("extra", extra)
			}
		default:
			// Unknown transport (e.g. quic) — fail closed rather than silently
			// emitting a plain-tcp link that misroutes.
			return nil, fmt.Errorf("vlink: unsupported transport type %q", ttype)
		}
	}
	if network != "tcp" {
		q.Set("type", network)
	}

	// finalmask уходит как fm= — тот же JSON, что читает parseFinalMask.
	if fm, ok := ob["finalmask"]; ok && fm != nil {
		raw, err := json.Marshal(fm)
		if err != nil {
			return nil, err
		}
		q.Set("fm", string(raw))
	}

	// bind_interface намеренно не эмитится: это привязка к интерфейсу
	// конкретного роутера, она меняется в рантайме и на чужом устройстве
	// в лучшем случае бессмысленна, в худшем — даёт конфиг с несуществующим
	// интерфейсом, от которого sing-box падает (#709).

	if tls, _ := ob["tls"].(map[string]any); tls != nil {
		reality, _ := tls["reality"].(map[string]any)
		hasReality := reality != nil && reality["enabled"] == true
		if outboundTLSEnabled(ob) {
			if hasReality {
				q.Set("security", "reality")
				if pk, _ := reality["public_key"].(string); pk != "" {
					q.Set("pbk", pk)
				}
				if sid, _ := reality["short_id"].(string); sid != "" {
					q.Set("sid", sid)
				}
				if reality["support_x25519mlkem768"] == false {
					q.Set("support-x25519mlkem768", "false")
				}
			} else {
				q.Set("security", "tls")
			}
			if sni, _ := tls["server_name"].(string); sni != "" {
				q.Set("sni", sni)
			}
			if alpn := stringSliceFromAny(tls["alpn"]); len(alpn) > 0 {
				q.Set("alpn", strings.Join(alpn, ","))
			}
			if tls["insecure"] == true {
				q.Set("insecure", "1")
			}
			if utls, _ := tls["utls"].(map[string]any); utls != nil {
				if fp, _ := utls["fingerprint"].(string); fp != "" {
					q.Set("fp", fp)
				}
			}
		}
	}

	return q, nil
}

func encodeMport(specs []string) string {
	parts := make([]string, 0, len(specs))
	for _, spec := range specs {
		spec = strings.TrimSpace(spec)
		if spec == "" {
			continue
		}
		if strings.Contains(spec, ":") {
			rng := strings.SplitN(spec, ":", 2)
			parts = append(parts, rng[0]+"-"+rng[1])
		} else {
			parts = append(parts, spec)
		}
	}
	return strings.Join(parts, ",")
}

func decodeMieruPortSpec(spec string) string {
	spec = strings.TrimSpace(spec)
	if strings.Contains(spec, ":") {
		rng := strings.SplitN(spec, ":", 2)
		return rng[0] + "-" + rng[1]
	}
	return spec
}

func netJoinHostPort(host string, port int) string {
	if strings.Contains(host, ":") {
		return fmt.Sprintf("[%s]:%d", host, port)
	}
	return fmt.Sprintf("%s:%d", host, port)
}

func intFromAny(v any) int {
	switch n := v.(type) {
	case float64:
		return int(n)
	case int:
		return n
	case int64:
		return int(n)
	case json.Number:
		i, _ := n.Int64()
		return int(i)
	default:
		return 0
	}
}

func stringFromAny(v any) string {
	s, _ := v.(string)
	return s
}

func stringSliceFromAny(v any) []string {
	switch arr := v.(type) {
	case []string:
		return arr
	case []any:
		out := make([]string, 0, len(arr))
		for _, item := range arr {
			if s, ok := item.(string); ok && s != "" {
				out = append(out, s)
			}
		}
		return out
	default:
		return nil
	}
}

func encodeVMess(ob map[string]any, label string) (string, error) {
	uuid, _ := ob["uuid"].(string)
	if uuid == "" {
		return "", errors.New("vlink: vmess: missing uuid")
	}
	host, _ := ob["server"].(string)
	if host == "" {
		return "", errors.New("vlink: vmess: missing server")
	}
	port := intFromAny(ob["server_port"])
	if port <= 0 || port > 65535 {
		return "", errors.New("vlink: vmess: invalid server_port")
	}
	var user *url.Userinfo
	sec, _ := ob["security"].(string)
	if sec != "" && sec != "auto" && sec != "aes-128-gcm" {
		user = url.UserPassword(sec, uuid)
	} else {
		user = url.User(uuid)
	}
	u := &url.URL{
		Scheme: "vmess",
		Host:   netJoinHostPort(host, port),
		User:   user,
	}
	q, err := streamQueryFromOutbound(ob)
	if err != nil {
		return "", err
	}
	u.RawQuery = q.Encode()
	if label != "" {
		u.Fragment = label
	}
	return u.String(), nil
}

func encodeAnyTLS(ob map[string]any, label string) (string, error) {
	password, _ := ob["password"].(string)
	if password == "" {
		return "", errors.New("vlink: anytls: missing password")
	}
	host, _ := ob["server"].(string)
	if host == "" {
		return "", errors.New("vlink: anytls: missing server")
	}
	port := intFromAny(ob["server_port"])
	if port <= 0 || port > 65535 {
		return "", errors.New("vlink: anytls: invalid server_port")
	}
	u := &url.URL{
		Scheme: "anytls",
		Host:   netJoinHostPort(host, port),
		User:   url.User(password),
	}
	q, err := streamQueryFromOutbound(ob)
	if err != nil {
		return "", err
	}
	if sec := q.Get("security"); sec == "" {
		q.Set("security", "tls")
	}
	u.RawQuery = q.Encode()
	if label != "" {
		u.Fragment = label
	}
	return u.String(), nil
}
