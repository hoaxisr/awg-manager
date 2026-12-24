package managed

import (
	"context"
	"encoding/json"
	"fmt"
	"log/slog"
	"sync"
	"sync/atomic"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/ndms/command"
	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/ndms/transport"
	"github.com/hoaxisr/awg-manager/internal/peersubnet"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/ndmsinfo"
)

// ManagedServerService defines the interface for managed WireGuard server operations.
//
// Every per-server method takes the server id (InterfaceName, e.g. "Wireguard0")
// as the first argument after ctx. List() returns every configured server.
type ManagedServerService interface {
	// Server CRUD
	Create(ctx context.Context, req CreateServerRequest) (*storage.ManagedServer, error)
	List() []storage.ManagedServer
	Get(id string) (*storage.ManagedServer, error)
	Update(ctx context.Context, id string, req UpdateServerRequest) error
	Delete(ctx context.Context, id string) error

	// SuggestAddress returns a free private /24 (host .1) for the
	// "Create server" UI, scanning live router interfaces to avoid
	// any subnet that is already configured.
	SuggestAddress(ctx context.Context) (address string, mask string, err error)

	// Enable/disable
	SetEnabled(ctx context.Context, id string, enabled bool) error
	RestartOrStart(ctx context.Context, id string) error

	// NAT
	SetNATMode(ctx context.Context, id, mode string) error

	// LAN segments
	SetLANSegments(ctx context.Context, id string, segments []string) error
	ListLANSegments(ctx context.Context) ([]LANSegmentDTO, error)

	// Presets AllowedIPs клиента (#713)
	PeerPresets(ctx context.Context, id, dns string) (peersubnet.Presets, error)

	// Policy
	SetPolicy(ctx context.Context, id, policy string) error
	ListPolicies(ctx context.Context) ([]PolicyOption, error)

	// Peer management
	AddPeer(ctx context.Context, id string, req AddPeerRequest) (*storage.ManagedPeer, error)
	UpdatePeer(ctx context.Context, id, pubkey string, req UpdatePeerRequest) error
	DeletePeer(ctx context.Context, id, pubkey string) error
	TogglePeer(ctx context.Context, id, pubkey string, enabled bool) error
	// ResetPeerTraffic обнуляет накопленный в памяти итог трафика пира.
	ResetPeerTraffic(ctx context.Context, id, pubkey string) error

	// Config generation
	GenerateConf(ctx context.Context, id, pubkey, endpointHost string) (string, error)
	// KeenDNSName — имя KeenDNS и годится ли оно в .conf (прямой доступ).
	KeenDNSName(ctx context.Context) (name string, direct bool)

	// Runtime stats
	GetStats(ctx context.Context, id string) (*ManagedServerStats, error)

	// ASC params
	GetASCParams(ctx context.Context, id string) (json.RawMessage, error)
	SetASCParams(ctx context.Context, id string, params json.RawMessage) error

	// InvalidateCache invalidates the per-interface WGServerStore cache
	// entry. Called by API mutation handlers immediately after a
	// successful write so the next read (typically the SSE-driven
	// frontend re-fetch) sees fresh NDMS state instead of cached
	// pre-mutation values.
	InvalidateCache(id string)

	// ForeignAccessGroups returns access-group names bound to the interface
	// via `ip access-group … in`, excluding our own AWGM_<iface>.
	ForeignAccessGroups(ctx context.Context, iface string) ([]string, error)
}

// rciPoster is the minimal POST surface managed needs from the NDMS transport.
// *transport.Client satisfies it.
type rciPoster interface {
	Post(ctx context.Context, payload any) (json.RawMessage, error)
}

var _ rciPoster = (*transport.Client)(nil)

// Service manages the user-created WireGuard server.
type Service struct {
	transport rciPoster
	saveCoord *command.SaveCoordinator
	queries   *query.Queries
	commands  *command.Commands
	settings  *storage.SettingsStore
	log       *slog.Logger
	appLog    *logging.ScopedLogger
	// wgRun is the wg-tools execution seam. Production uses realWgRunner;
	// tests inject a stub to avoid forking real binaries.
	wgRun wgRunner
	// keyGen is the peer key-generation seam. Production uses realKeyGen
	// (execs /opt/bin/wg); tests inject deterministic keys.
	keyGen keyGenerator
	// peerSubnetsMu — см. LockPeerSubnets.
	peerSubnetsMu sync.Mutex
	// natMu — см. LockNATMode.
	natMu sync.Mutex
	// natWaiting — пересчёт static NAT уже ждёт natMu; natSkipped — сервер →
	// причина последнего отказа, под natMu (см. ReconcileStaticNAT).
	natWaiting atomic.Bool
	// ascWaiting — сверка ASC уже ждёт peerSubnetsMu (см. SyncServerASC).
	ascWaiting atomic.Bool
	natSkipped map[string]string
	// serverSubnetMu — см. reserveServerSubnet; inflight/inflightPorts —
	// подсети и порты серверов в создании или правке (до записи в
	// хранилище), под serverSubnetMu (F554).
	serverSubnetMu sync.Mutex
	inflight       map[*usedSubnet]struct{}
	inflightPorts  map[*usedPort]struct{}
	// supportsASC3 — ASC прошивки знает параметры 3.x (сервер 3.1, #688);
	// продакшен — ndmsinfo.SupportsWireguardASC3, тесты подменяют.
	supportsASC3 func() bool
	// traffic — накопленный трафик пиров (см. peerTraffic).
	traffic peerTraffic
}

// keyGenerator produces WireGuard key material for a new peer.
type keyGenerator interface {
	GenerateKeyPair(ctx context.Context) (privateKey, publicKey string, err error)
	GeneratePresharedKey(ctx context.Context) (string, error)
}

// realKeyGen is the production keyGenerator over keys.go (wg genkey/pubkey/genpsk).
type realKeyGen struct{}

func (realKeyGen) GenerateKeyPair(ctx context.Context) (string, string, error) {
	return GenerateKeyPair(ctx)
}

func (realKeyGen) GeneratePresharedKey(ctx context.Context) (string, error) {
	return GeneratePresharedKey(ctx)
}

// New creates a new managed server service.
func New(
	transport rciPoster,
	saveCoord *command.SaveCoordinator,
	queries *query.Queries,
	commands *command.Commands,
	settings *storage.SettingsStore,
	log *slog.Logger,
	appLogger logging.AppLogger,
) *Service {
	return &Service{
		transport:    transport,
		saveCoord:    saveCoord,
		queries:      queries,
		commands:     commands,
		settings:     settings,
		log:          log,
		appLog:       logging.NewScopedLogger(appLogger, logging.GroupServer, logging.SubManaged),
		wgRun:        realWgRunner,
		keyGen:       realKeyGen{},
		supportsASC3: ndmsinfo.SupportsWireguardASC3,
	}
}

// InvalidateCache flushes the cached NDMS state for the given server id
// (interface name). Safe to call concurrently. No-op when WGServers is
// nil (test fakes) — see rci.go for the same defensive check used by
// InvalidateAll.
func (s *Service) InvalidateCache(id string) {
	if s.queries == nil || s.queries.WGServers == nil {
		return
	}
	s.queries.WGServers.Invalidate(id)
}

// resolveKernelName maps an NDMS interface name (e.g. "Wireguard0") to its
// kernel-side device name (e.g. "nwg0") via the interface store cache.
// Returns "" if the queries layer is unavailable or the name cannot be
// resolved — callers treat empty as "skip the wg-tools call".
func (s *Service) resolveKernelName(ctx context.Context, ndmsName string) string {
	if s.queries == nil || s.queries.Interfaces == nil {
		return ""
	}
	return s.queries.Interfaces.ResolveSystemName(ctx, ndmsName)
}

// confirmServer — интерфейс сервера по свежему полному списку: одно чтение в
// начале потока, дальше все команды идут по этому доказательству. Команда
// `interface X …` по отсутствующему X создаёт X (фантом), ссылка из другого
// раздела пишет E в журнал ndm (F546). Список не прочитан — ошибка.
func (s *Service) confirmServer(ctx context.Context, ifaceName string) (query.Confirmed, bool, error) {
	if s.queries == nil || s.queries.Interfaces == nil {
		return query.Confirmed{}, false, fmt.Errorf("interface store not wired")
	}
	c, _, ok, err := s.queries.Interfaces.Confirm(ctx, ifaceName)
	return c, ok, err
}

// requireServer — confirmServer для действий, которым интерфейс нужен:
// интерфейса нет — ошибка для человека, ни одной команды.
func (s *Service) requireServer(ctx context.Context, ifaceName string) (query.Confirmed, error) {
	c, ok, err := s.confirmServer(ctx, ifaceName)
	if err != nil {
		return query.Confirmed{}, err
	}
	if !ok {
		return query.Confirmed{}, errServerGone(ifaceName)
	}
	return c, nil
}

func errServerGone(ifaceName string) error {
	return fmt.Errorf("интерфейс %s снят в NDMS — удалите сервер и создайте заново", ifaceName)
}
