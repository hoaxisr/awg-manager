// Package awgoutbounds владеет 15-awg.json — outbound'ами direct с
// bind_interface на интерфейс AWG-туннеля. Файл пишет только пользователь
// через CRUD (2.22: автогенерации по туннелям больше нет); потребители
// (маршрутизатор, FakeIP, прокси для устройств, загрузчик) ссылаются на теги.
package awgoutbounds

import (
	"context"
	"sync"

	"github.com/hoaxisr/awg-manager/internal/events"
)

// SlotFilename — файл слота в config.d.
const SlotFilename = "15-awg.json"

// TagInfo — outbound файла для потребителей тегов (пикеры, прокси для
// устройств, автолист).
type TagInfo struct {
	Tag   string `json:"tag"`
	Label string `json:"label"` // подпись туннеля за интерфейсом (+ тег, если на интерфейсе несколько outbound'ов)
	Kind  string `json:"kind"`  // "managed" | "system"
	Iface string `json:"iface"` // bind_interface
	// DNSViaInterface — домены outbound'а резолвит его DNS-сервер dns-<tag>
	// через сам outbound.
	DNSViaInterface bool `json:"dnsViaInterface"`
}

// Interface — интерфейс AWG-туннеля, к которому можно привязать outbound.
type Interface struct {
	Name  string `json:"name"`
	Label string `json:"label"`
	Kind  string `json:"kind"` // "managed" | "system"
	Up    bool   `json:"up"`   // интерфейс есть в /sys/class/net
}

// AWGEntry — туннель каталога интерфейсов.
type AWGEntry struct {
	Label string
	Kind  string
	Iface string
	// Resolver — IP DNS-сервера туннеля; пусто — своего нет (системные
	// NDMS-туннели), выше подставляется fallbackResolver.
	Resolver string
}

// ManagedServersQuery returns the InterfaceName of every awg-manager
// managed WireGuard server: клиенты подключаются К ним, выходом они не бывают.
type ManagedServersQuery interface {
	ManagedServerInterfaceNames(ctx context.Context) []string
}

// SlotFile — 15-awg.json через оркестратор config.d.
type SlotFile interface {
	// Load — текущие байты файла; nil — файла нет.
	Load() ([]byte, error)
	// Mutate — правка под локом оркестратора (запись + reload); мутатор
	// возвращает nil — «менять нечего».
	Mutate(mut func(cur []byte, exists bool) ([]byte, error)) error
	// Check — проверка merged-конфига, где слот заменён кандидатом, без
	// записи: текст проблемы, "" — конфиг валиден. Ошибка — проверка не
	// выполнилась.
	Check(candidate []byte) (string, error)
	// CheckAlone — то же для кандидата без остальных слотов (sing-box check
	// одного файла).
	CheckAlone(candidate []byte) (string, error)
}

// TakenTags — теги, объявленные другими слотами (все копии: активные,
// disabled/, pending/).
type TakenTags struct {
	Outbounds  map[string]bool // вместе с endpoints
	DNSServers map[string]bool
}

type Deps struct {
	AWGTunnels     AWGTunnelStore
	SystemTunnels  SystemTunnelQuery
	ManagedServers ManagedServersQuery // optional; nil = no filter applied
	Slot           SlotFile
	// Referenced — какие из тегов упомянуты потребителями вне 15-awg.json
	// (ключи-ссылки слотов config.d + настройки + прокси для устройств). nil —
	// проверок нет.
	Referenced func(tags []string) (map[string]bool, error)
	// TakenTags — теги других слотов во всех копиях. nil — не проверять.
	TakenTags func() (TakenTags, error)
	AppLog    AppLogger   // nil ok — degrades to silent
	Bus       *events.Bus // nil ok
}

// AppLogger is the narrow logging contract — matches the project's
// existing logging.ScopedLogger surface (Info/Warn/Error).
type AppLogger interface {
	Info(action, target, message string)
	Warn(action, target, message string)
	Error(action, target, message string)
}

// ServiceImpl is the concrete Service. Constructor is in service.go.
type ServiceImpl struct {
	deps Deps
	// mu сериализует CRUD: проверки ссылок и резолвер считаются до Mutate.
	mu sync.Mutex

	// sysClassNet allows tests to redirect kernel-iface presence checks
	// to a tempdir. Empty in production = "/sys/class/net".
	sysClassNet string
}
