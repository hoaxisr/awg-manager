package managed

import (
	"context"
	"errors"
	"fmt"
	"net"
	"regexp"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/ndms/query"
)

// Хост подключения клиентов: проверка, выбор и запись в .conf — одни правила
// для серверов панели и системных (F1036).

// ErrInvalidEndpointHost — адрес для клиентов не хост. Порт в нём не
// указывается: генератор .conf дописывает порт сервера сам.
var ErrInvalidEndpointHost = errors.New("адрес для подключения клиентов — это IP-адрес или доменное имя без порта")

var errInvalidServerDNS = errors.New("DNS для клиентов — это IP-адреса через запятую")

// Последняя метка — буквы либо punycode (.рф = .xn--p1ai): из одних цифр она бы
// пропускала битые IPv4.
var endpointHostPattern = regexp.MustCompile(`^([a-zA-Z0-9]([a-zA-Z0-9-]*[a-zA-Z0-9])?\.)+([a-zA-Z]{2,}|(?i:xn--)[a-zA-Z0-9-]*[a-zA-Z0-9])$`)

// NormalizeEndpointHost проверяет хост без порта (IP или имя) и отдаёт его без
// крайних пробелов и без скобок вокруг IPv6 — их ставит FormatEndpointHost.
// Пустой годен: хост выберет ClientEndpointHost.
func NormalizeEndpointHost(val string) (string, error) {
	val = strings.TrimSpace(val)
	if inner, ok := strings.CutPrefix(val, "["); ok {
		if inner, ok = strings.CutSuffix(inner, "]"); ok && strings.Contains(inner, ":") {
			val = inner
		}
	}
	if val == "" || net.ParseIP(val) != nil || endpointHostPattern.MatchString(val) {
		return val, nil
	}
	return "", fmt.Errorf("%w: %q", ErrInvalidEndpointHost, val)
}

// FormatEndpointHost ставит IPv6 в скобки: иначе host:port в .conf не
// разобрать.
func FormatEndpointHost(host string) string {
	if ip := net.ParseIP(host); ip != nil && ip.To4() == nil {
		return "[" + host + "]"
	}
	return host
}

// ClientEndpointHost — хост для .conf клиента до запасного адреса WAN:
// заданный у сервера → имя KeenDNS → пусто.
//
// Имя KeenDNS годится ТОЛЬКО при прямом доступе: в остальных режимах оно ведёт
// на прокси NDMS, который проксирует HTTP, а не порт WireGuard-сервера.
// Конфигурация с таким Endpoint выглядит правильной и не подключается, а узнаёт
// об этом клиент, не владелец (F392).
func ClientEndpointHost(ctx context.Context, queries *query.Queries, stored string) string {
	if host := strings.TrimSpace(stored); host != "" {
		return host
	}
	if name, direct := KeenDNSName(ctx, queries); direct {
		return name
	}
	return ""
}

// KeenDNSName — имя KeenDNS роутера и годится ли оно в .conf (прямой доступ).
// Одно чтение на генератор и на ответы API: панель собирает .conf и сама
// (ConfGeneratorModal), и адреса в двух файлах одного сервера обязаны совпасть.
// Имя не прочиталось или его нет — пусто.
func KeenDNSName(ctx context.Context, queries *query.Queries) (name string, direct bool) {
	if queries == nil || queries.KeenDNS == nil {
		return "", false
	}
	info, err := queries.KeenDNS.Get(ctx)
	if err != nil || info == nil {
		return "", false
	}
	return strings.TrimSpace(info.Domain), info.DirectAccess()
}

// KeenDNSName — то же для ответов о серверах панели.
func (s *Service) KeenDNSName(ctx context.Context) (name string, direct bool) {
	return KeenDNSName(ctx, s.queries)
}

// normalizeServerDNS — DNS сервера: уходит в .conf дословно, поэтому только
// список IP (как у пира, ValidatePeerDNS).
func normalizeServerDNS(val string) (string, error) {
	dns, err := ValidatePeerDNS(val)
	if err != nil {
		return "", fmt.Errorf("%w: %q", errInvalidServerDNS, val)
	}
	return dns, nil
}
