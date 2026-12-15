// Package cleanup orchestrates complete removal of all awg-manager resources.
// Called by main.go --cleanup (opkg remove).
package cleanup

import (
	"context"
	"fmt"
	"os"
	"time"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// finalSaveTimeout — бюджет финального сохранения уборки: ожидание
// удержаний и паузы после сноса плюс POST. Событие конца записи Flush ждёт
// сверх него, не дольше SaveEventCap.
const (
	masqueCleanupTimeout = 30 * time.Second
	finalSaveTimeout     = 30 * time.Second
)

// TunnelDeleter deletes individual tunnels.
type TunnelDeleter interface {
	Delete(ctx context.Context, tunnelID string) error
}

// TunnelLister lists stored tunnels.
type TunnelLister interface {
	List() ([]storage.AWGTunnel, error)
}

// DnsRouteCleaner removes all DNS route NDMS objects.
type DnsRouteCleaner interface {
	CleanupAll(ctx context.Context) error
}

// ManagedServerCleaner removes the managed WG server.
type ManagedServerCleaner interface {
	DeleteIfExists(ctx context.Context) error
}

// PolicyCleaner removes all managed access policies.
type PolicyCleaner interface {
	CleanupAll(ctx context.Context) error
}

// ClientRouteCleaner removes all client VPN routing rules.
type ClientRouteCleaner interface {
	CleanupAll(ctx context.Context) error
}

// SingboxCleaner stops the sing-box daemon and removes its NDMS Proxy
// interfaces + on-disk config. Its shape follows singbox.Operator.Cleanup.
type SingboxCleaner interface {
	Cleanup(ctx context.Context) error
}

// ProbeHostCleaner removes the DNS-check probe record (ip host
// awgm-dnscheck.test) from NDMS. Shape follows dnscheck.Service.RemoveProbeHost.
type ProbeHostCleaner interface {
	RemoveProbeHost(ctx context.Context) error
}

// MasqueCleaner stops WARP MASQUE (usque) processes, removes their NDMS OpkgTun
// records (including unreadable entries), and deletes runtime configs and the
// on-demand installed usque binary.
type MasqueCleaner interface {
	Cleanup(ctx context.Context) error
}

// ConfigSaver persists NDMS configuration.
type ConfigSaver interface {
	Save(ctx context.Context) error
}

// Service orchestrates complete cleanup.
type Service struct {
	tunnelDeleter TunnelDeleter
	tunnelLister  TunnelLister
	dnsRoutes     DnsRouteCleaner
	managed       ManagedServerCleaner
	policies      PolicyCleaner
	clientRoutes  ClientRouteCleaner
	singbox       SingboxCleaner
	probeHost     ProbeHostCleaner
	masque        MasqueCleaner
	saver         ConfigSaver
}

// New creates a CleanupService. Any dependency can be nil — it will be skipped.
func New(
	deleter TunnelDeleter,
	lister TunnelLister,
	dnsRoutes DnsRouteCleaner,
	managed ManagedServerCleaner,
	policies PolicyCleaner,
	clientRoutes ClientRouteCleaner,
	singbox SingboxCleaner,
	probeHost ProbeHostCleaner,
	saver ConfigSaver,
) *Service {
	return &Service{
		tunnelDeleter: deleter,
		tunnelLister:  lister,
		dnsRoutes:     dnsRoutes,
		managed:       managed,
		policies:      policies,
		clientRoutes:  clientRoutes,
		singbox:       singbox,
		probeHost:     probeHost,
		saver:         saver,
	}
}

// SetMasqueCleaner wires the WARP MASQUE cleanup step (runs before final NDMS Save).
func (s *Service) SetMasqueCleaner(m MasqueCleaner) {
	s.masque = m
}

// CleanupAll removes all resources created by awg-manager.
// Order: sing-box daemon first (stop before touching anything else it owns),
// then tunnels (hooks notify dependent services), then auxiliary.
// Errors are logged but do not stop cleanup — best-effort removal.
func (s *Service) CleanupAll(ctx context.Context) error {
	// 0. Stop sing-box and remove its NDMS Proxy interfaces before anything
	// else — the daemon is detached (Setsid) and would otherwise keep
	// running and mutating NDMS state during the rest of the cleanup.
	if s.singbox != nil {
		fmt.Println("  Cleaning sing-box...")
		if err := s.singbox.Cleanup(ctx); err != nil {
			fmt.Fprintf(os.Stderr, "    Warning: sing-box: %v\n", err)
		}
	}

	// 1. Delete all tunnels
	if s.tunnelLister != nil && s.tunnelDeleter != nil {
		tunnels, err := s.tunnelLister.List()
		if err != nil {
			fmt.Fprintf(os.Stderr, "  Failed to list tunnels: %v\n", err)
		} else {
			var deleted, failed int
			for _, t := range tunnels {
				fmt.Printf("  Deleting tunnel %s (%s)...\n", t.ID, t.Name)
				if err := s.tunnelDeleter.Delete(ctx, t.ID); err != nil {
					fmt.Fprintf(os.Stderr, "    Error: %v\n", err)
					failed++
				} else {
					fmt.Printf("    Deleted\n")
					deleted++
				}
			}
			if len(tunnels) > 0 {
				fmt.Printf("  Tunnels: %d deleted, %d failed\n", deleted, failed)
			}
		}
	}

	// 1.5. Remove client VPN routing rules
	if s.clientRoutes != nil {
		fmt.Println("  Cleaning client VPN routes...")
		if err := s.clientRoutes.CleanupAll(ctx); err != nil {
			fmt.Fprintf(os.Stderr, "    Warning: client routes: %v\n", err)
		}
	}

	// 2. Remove DNS routes (AWG_* object-groups in NDMS)
	if s.dnsRoutes != nil {
		fmt.Println("  Cleaning DNS routes...")
		if err := s.dnsRoutes.CleanupAll(ctx); err != nil {
			fmt.Fprintf(os.Stderr, "    Warning: DNS routes: %v\n", err)
		}
	}

	// 3. Remove managed server (if exists)
	if s.managed != nil {
		if err := s.managed.DeleteIfExists(ctx); err != nil {
			fmt.Fprintf(os.Stderr, "    Warning: managed server: %v\n", err)
		}
	}

	// 4. Remove access policies created by awg-manager
	if s.policies != nil {
		fmt.Println("  Cleaning access policies...")
		if err := s.policies.CleanupAll(ctx); err != nil {
			fmt.Fprintf(os.Stderr, "    Warning: access policies: %v\n", err)
		}
	}

	// 4.5. Remove the DNS-check probe record. Normally it is already gone —
	// it only lives for the seconds a check runs — but a daemon killed inside
	// that window, or an upgrade from a version that kept it permanently,
	// leaves it behind. Runs BEFORE the save below: that save is the only one
	// that makes the removal outlive package removal (#942).
	if s.probeHost != nil {
		if err := s.probeHost.RemoveProbeHost(ctx); err != nil {
			fmt.Fprintf(os.Stderr, "    Warning: DNS check probe record: %v\n", err)
		}
	}

	// 4.6. Stop WARP MASQUE (usque) processes, remove their NDMS OpkgTun records
	// (after AWG tunnels, routes and access policies that could reference them),
	// and remove runtime configs + downloaded /opt/sbin/usque BEFORE final NDMS Save.
	// Свой бюджет, а не остаток общего ctx: иначе исчерпание 60с на шагах 0–4
	// оставило бы OpkgTunN сиротами в startup-config после Step 5.
	if s.masque != nil {
		fmt.Println("  Cleaning WARP MASQUE tunnels...")
		masqueCtx, cancel := context.WithTimeout(context.WithoutCancel(ctx), masqueCleanupTimeout)
		err := s.masque.Cleanup(masqueCtx)
		cancel()
		if err != nil {
			fmt.Fprintf(os.Stderr, "    Warning: WARP MASQUE: %v\n", err)
		}
	}

	// 5. Persist NDMS configuration — СВОЙ бюджет, а не остаток общего ctx
	// (R1 ревью F595): с шиной ndm каждое сохранение уборки ждёт конец записи
	// (4–10 с), шаги выше могут съесть общий ctx целиком, и Flush отказал бы
	// до POST — снятые записи вернулись бы сиротами после ребута роутера, а
	// повторить уборку некому. Так же у kmod и policy-tun (cmd/awg-manager/cleanup.go).
	if s.saver != nil {
		saveCtx, cancel := context.WithTimeout(context.Background(), finalSaveTimeout)
		defer cancel()
		if err := s.saver.Save(saveCtx); err != nil {
			fmt.Fprintf(os.Stderr, "    Warning: save configuration: %v\n", err)
		}
	}

	return nil
}
