package managed

import (
	"context"
	"crypto/ecdh"
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"net"
	"slices"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/peersubnet"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// RestoreOptions controls per-batch behaviour of Service.Restore.
type RestoreOptions struct {
	// AllowRenumber: when true and the target slot Wireguard<N> is taken
	// by a DIFFERENT server (matched by public-key derived from the
	// supplied private key), Restore picks the next free Wireguard<M>
	// slot and creates the server there. When false, such a server is
	// returned with action="conflict".
	AllowRenumber bool `json:"allowRenumber"`
}

// RestoreOutcome is the per-server report from Service.Restore.
type RestoreOutcome struct {
	Name       string   `json:"name"`                 // original Wireguard<N> from the input
	NewName    string   `json:"newName,omitempty"`    // populated when action == "renamed"
	Action     string   `json:"action"`               // created|merged|renamed|conflict|failed
	AddedPeers int      `json:"addedPeers,omitempty"` // for merged
	Conflicts  []string `json:"conflicts,omitempty"`  // human-readable reasons
	Error      string   `json:"error,omitempty"`      // only for failed
	// Warning — сервер восстановлен, но не целиком: что именно, текстом.
	Warning string `json:"warning,omitempty"`
}

// warnASCNotSaved — RestoreOutcome.Warning: ASC в записи или бэкапе нет, и
// какой она была, неизвестно.
const warnASCNotSaved = "Параметры обфускации сервера не сохранились, он восстановлен без них. " +
	"Если обфускация была включена, прежние конфигурации клиентов не подключатся — выдайте новые конфигурации."

// dropBadClientFields убирает из бэкапа адрес, DNS и AllowedIPs, которые нельзя записать в
// .conf клиента (уходят туда дословно, F1036), и поясняет, что убрано.
// Отказывать в восстановлении из-за них нечего: сервер работает и без них.
func dropBadClientFields(sv ManagedServerExport) (ManagedServerExport, string) {
	var notes []string
	var err error
	if sv.Endpoint, err = NormalizeEndpointHost(sv.Endpoint); err != nil {
		notes = append(notes, "адрес сервера для клиентов не восстановлен ("+err.Error()+")")
	}
	badDNS, badAllowed := false, false
	if sv.DNS, err = normalizeServerDNS(sv.DNS); err != nil {
		badDNS = true
	}
	sv.Peers = slices.Clone(sv.Peers)
	for i := range sv.Peers {
		if sv.Peers[i].DNS, err = normalizeServerDNS(sv.Peers[i].DNS); err != nil {
			badDNS = true
		}
		if sv.Peers[i].ClientAllowedIPs, err = peersubnet.ValidateClientAllowedIPs(sv.Peers[i].ClientAllowedIPs); err != nil {
			badAllowed = true
		}
	}
	if badDNS {
		notes = append(notes, "часть DNS не восстановлена ("+errInvalidServerDNS.Error()+")")
	}
	if badAllowed {
		notes = append(notes, "AllowedIPs части клиентов не восстановлены — в их конфигурации весь трафик ("+peersubnet.ErrInvalidClientAllowedIPs.Error()+")")
	}
	if len(notes) == 0 {
		return sv, ""
	}
	return sv, "Проверьте настройки сервера: " + strings.Join(notes, "; ") + "."
}

// presentLANSegments — сегменты, какие есть на этом роутере, и отдельно каких
// нет: бэкап мог прийти с другого роутера, а после сброса NDMS гостевой сегмент
// пропадает вместе с сервером. Ронять из-за них восстановление нечего. Список
// бриджей не прочитался — отдаёт как есть, об этом скажет applyLANSegmentsRaw.
func (s *Service) presentLANSegments(ctx context.Context, segments []string) (present, missing []string) {
	if len(segments) == 0 || s.queries == nil || s.queries.Interfaces == nil || s.queries.WGServers == nil {
		return segments, nil
	}
	bridges, err := s.lanBridges(ctx)
	if err != nil {
		return segments, nil
	}
	for _, seg := range segments {
		if slices.ContainsFunc(bridges, func(b query.LANBridge) bool { return b.Name == seg }) {
			present = append(present, seg)
		} else {
			missing = append(missing, seg)
		}
	}
	return present, missing
}

// lostPeerSubnetsNote — у каких пиров want сети за клиентом встали не все
// (restorePeerSubnets убирает их из записи и пишет причину в журнал); had —
// пиры, бывшие до мержа: их восстановление не трогает.
func (s *Service) lostPeerSubnetsNote(iface string, want, had []storage.ManagedPeer) string {
	saved, ok := s.settings.GetManagedServerByID(iface)
	if !ok {
		return ""
	}
	restored := make(map[string]int, len(saved.Peers))
	for _, p := range saved.Peers {
		restored[p.PublicKey] = len(p.RemoteSubnets)
	}
	for _, p := range had {
		delete(restored, p.PublicKey)
	}
	var names []string
	for _, p := range want {
		if n, ok := restored[p.PublicKey]; ok && n < len(p.RemoteSubnets) {
			names = append(names, "«"+peerName(p.Description, p.PublicKey)+"»")
		}
	}
	if len(names) == 0 {
		return ""
	}
	return "Сети за клиентом восстановлены не полностью: " + strings.Join(names, ", ") + ". Причины — в журнале."
}

type restorePersistMode int

const (
	persistAdd restorePersistMode = iota
	persistUpdateExisting
	persistRenameExisting
)

// Restore reconciles the supplied list of managed-server snapshots against
// NDMS, per-server atomic with rollback on transient RCI errors. See
// docs/superpowers/specs/2026-05-14-managed-server-export-import-design.md
// §Per-server atomicity for the contract.
func (s *Service) Restore(ctx context.Context, in []ManagedServerExport, opts RestoreOptions) []RestoreOutcome {
	s.sysLog().Info("managed restore requested", "servers", len(in), "allowRenumber", opts.AllowRenumber, "mode", "import")
	s.appLog.Info("managed-restore-start", fmt.Sprintf("%d servers", len(in)), "Starting managed server restore from backup")
	return s.restoreWithMode(ctx, in, opts, false)
}

// RestoreDrift re-creates NDMS state for settings entries that are missing
// live interfaces. Unlike import restore, this path must prefer live NDMS
// presence over storage presence when deciding between create and merge.
func (s *Service) RestoreDrift(ctx context.Context, in []ManagedServerExport, opts RestoreOptions) []RestoreOutcome {
	s.sysLog().Info("managed drift restore requested", "servers", len(in), "allowRenumber", opts.AllowRenumber, "mode", "drift")
	s.appLog.Info("managed-restore-drift-start", fmt.Sprintf("%d servers", len(in)), "Starting drift recovery for managed servers")
	return s.restoreWithMode(ctx, in, opts, true)
}

func (s *Service) restoreWithMode(ctx context.Context, in []ManagedServerExport, opts RestoreOptions, driftMode bool) []RestoreOutcome {
	mode := "import"
	if driftMode {
		mode = "drift"
	}
	if batchConflicts := s.preflightBatch(in); len(batchConflicts) > 0 {
		s.sysLog().Warn("managed restore batch preflight failed", "mode", mode, "servers", len(in), "conflicts", len(batchConflicts))
		s.appLog.Warn("managed-restore-preflight-conflict", fmt.Sprintf("%d servers", len(in)), "Batch preflight found conflicts; restore aborted")
		return batchConflicts
	}
	// F508: сети за клиентом из бэкапа проверяются по занятым и ставятся под
	// той же блокировкой, что правки пиров. Берётся здесь, на весь проход:
	// мьютекс нерекурсивный, а restorePeerSubnets зовётся из глубины.
	defer s.LockPeerSubnets()()
	defer s.LockNATMode()()
	out := make([]RestoreOutcome, 0, len(in))
	for _, sv := range in {
		dropped := ""
		if !driftMode { // «Восстановить» берёт нашу же запись — она уже такая
			sv, dropped = dropBadClientFields(sv)
		}
		o := s.restoreOne(ctx, sv, opts, driftMode)
		if dropped != "" && o.Error == "" && len(o.Conflicts) == 0 {
			o.Warning = strings.TrimSpace(o.Warning + " " + dropped)
		}
		out = append(out, o)
	}
	created, merged, renamed, conflicts, failed := summarizeRestoreOutcomes(out)
	s.sysLog().Info("managed restore completed", "mode", mode, "servers", len(in), "created", created, "merged", merged, "renamed", renamed, "conflict", conflicts, "failed", failed)
	if failed > 0 || conflicts > 0 {
		s.appLog.Warn(
			"managed-restore-finished-with-issues",
			mode,
			fmt.Sprintf("Restore completed with issues: created=%d merged=%d renamed=%d conflict=%d failed=%d", created, merged, renamed, conflicts, failed),
		)
	} else {
		s.appLog.Info(
			"managed-restore-finished",
			mode,
			fmt.Sprintf("Restore completed: created=%d merged=%d renamed=%d", created, merged, renamed),
		)
	}
	return out
}

func (s *Service) restoreOne(ctx context.Context, sv ManagedServerExport, opts RestoreOptions, driftMode bool) RestoreOutcome {
	outcome := RestoreOutcome{Name: sv.InterfaceName}
	s.sysLog().Debug("managed restore server started", "interface", sv.InterfaceName, "peers", len(sv.Peers), "allowRenumber", opts.AllowRenumber, "driftMode", driftMode)

	if sv.PrivateKey == "" {
		outcome.Action = "failed"
		outcome.Error = "нет приватного ключа сервера, без него сервер не восстановить"
		s.sysLog().Warn("managed restore server rejected", "interface", sv.InterfaceName, "reason", outcome.Error)
		s.appLog.Warn("managed-restore-server-invalid", sv.InterfaceName, outcome.Error)
		return outcome
	}
	if _, err := derivePublicKeyFromPrivate(sv.PrivateKey); err != nil {
		outcome.Action = "conflict"
		outcome.Conflicts = []string{"приватный ключ сервера повреждён"}
		s.sysLog().Warn("managed restore server conflict", "interface", sv.InterfaceName, "reason", outcome.Conflicts[0])
		s.appLog.Warn("managed-restore-server-conflict", sv.InterfaceName, "Invalid server private key in backup input")
		return outcome
	}
	// Сервер 3.1 на прошивке без ASC 3.x поднялся бы сервером 2.0, к которому
	// не подключится ни один его клиент (#688, F682) — отказ до любого RCI.
	if hasASC3(sv.ASC) && !s.supportsASC3() {
		outcome.Action = "conflict"
		outcome.Conflicts = []string{ErrASC3Unsupported.Error()}
		s.appLog.Warn("managed-restore-server-conflict", sv.InterfaceName, ErrASC3Unsupported.Error())
		return outcome
	}

	switch sv.NATMode {
	case "", "full", "internet-only", "none":
	default:
		outcome.Action = "conflict"
		outcome.Conflicts = []string{fmt.Sprintf("неизвестный режим NAT: %q", sv.NATMode)}
		s.appLog.Warn("managed-restore-server-conflict", sv.InterfaceName, outcome.Conflicts[0])
		return outcome
	}

	existingStorage, hasStorage := s.findStorageOccupant(sv.InterfaceName)
	liveExists, liveSameIdentity, err := s.liveInterfaceIdentity(ctx, sv)
	if err != nil {
		// Сбой чтения — не «слот занят другим сервером»: ложный конфликт увёл
		// бы пользователя в перенумерацию живого сервера.
		outcome.Action = "failed"
		outcome.Error = fmt.Sprintf("не удалось прочитать конфигурацию %s: %v", sv.InterfaceName, err)
		s.sysLog().Error("managed restore live read failed", "interface", sv.InterfaceName, "error", err)
		s.appLog.Error("managed-restore-read-failed", sv.InterfaceName, outcome.Error)
		return outcome
	}
	storageSameIdentity := hasStorage && samePubKey(existingStorage, sv)
	// Same-server identity + live interface → merge missing peers.
	if storageSameIdentity && liveSameIdentity {
		if conflicts := s.preflightMergePeers(existingStorage, sv); len(conflicts) > 0 {
			outcome.Action = "conflict"
			outcome.Conflicts = conflicts
			s.sysLog().Warn("managed restore merge preflight conflict", "interface", sv.InterfaceName, "conflicts", len(conflicts))
			s.appLog.Warn("managed-restore-merge-conflict", sv.InterfaceName, fmt.Sprintf("Merge preflight found %d conflict(s)", len(conflicts)))
			return outcome
		}
		iface, snap, snapErr, err := s.mergeProof(ctx, existingStorage, sv)
		if err != nil {
			outcome.Action = "failed"
			outcome.Error = err.Error()
			s.sysLog().Error("managed restore merge failed", "interface", sv.InterfaceName, "error", err)
			s.appLog.Error("managed-restore-merge-failed", sv.InterfaceName, "Failed to merge missing peers into existing live server")
			return outcome
		}
		added, err := s.applyMergePeers(ctx, iface, existingStorage, sv, snap, snapErr)
		if err != nil {
			outcome.Action = "failed"
			outcome.Error = err.Error()
			s.sysLog().Error("managed restore merge failed", "interface", sv.InterfaceName, "error", err)
			s.appLog.Error("managed-restore-merge-failed", sv.InterfaceName, "Failed to merge missing peers into existing live server")
			return outcome
		}
		// ASC после пиров — сигнатура из ASC-снапшота должна дойти и до
		// пиров, добавленных этим же мержем.
		if len(sv.ASC) > 0 {
			if err := s.applyASCOnMerge(ctx, iface, sv.ASC); err != nil {
				outcome.Action = "failed"
				outcome.AddedPeers = added
				outcome.Error = err.Error()
				if added > 0 {
					outcome.Error = "клиенты добавлены, но " + outcome.Error
				}
				s.sysLog().Error("managed restore merge ASC apply failed", "interface", sv.InterfaceName, "addedPeers", added, "error", err)
				s.appLog.Error("managed-restore-merge-failed", sv.InterfaceName, "Peers merged, but ASC params apply failed")
				return outcome
			}
		}
		outcome.Action = "merged"
		outcome.AddedPeers = added
		outcome.Warning = s.lostPeerSubnetsNote(sv.InterfaceName, sv.Peers, existingStorage.Peers)
		s.sysLog().Info("managed restore merged peers", "interface", sv.InterfaceName, "addedPeers", added)
		return outcome
	}

	target := sv.InterfaceName
	renamed := false
	slotOccupiedByDifferent := (hasStorage && !storageSameIdentity) || (liveExists && !liveSameIdentity)
	if slotOccupiedByDifferent {
		if !opts.AllowRenumber {
			outcome.Action = "conflict"
			outcome.Conflicts = []string{
				"номер интерфейса занят другим сервером. Освободите его или импортируйте резервную копию, разрешив перенос на свободный номер",
			}
			s.sysLog().Warn("managed restore slot conflict", "interface", sv.InterfaceName, "allowRenumber", false)
			s.appLog.Warn("managed-restore-slot-conflict", sv.InterfaceName, "Target slot is occupied by a different server")
			return outcome
		}
		if s.queries == nil || s.queries.WGServers == nil {
			outcome.Action = "failed"
			outcome.Error = "не удалось подобрать свободный номер интерфейса"
			s.sysLog().Error("managed restore renumber unavailable", "interface", sv.InterfaceName, "error", outcome.Error)
			s.appLog.Error("managed-restore-renumber-failed", sv.InterfaceName, "Renumber requested but WG query layer unavailable")
			return outcome
		}
		idx, err := s.queries.WGServers.FindFreeIndex(ctx)
		if err != nil {
			outcome.Action = "failed"
			outcome.Error = fmt.Sprintf("не удалось подобрать свободный номер интерфейса: %v", err)
			s.sysLog().Error("managed restore free index failed", "interface", sv.InterfaceName, "error", err)
			s.appLog.Error("managed-restore-renumber-failed", sv.InterfaceName, "Failed to find free Wireguard slot")
			return outcome
		}
		target = fmt.Sprintf("Wireguard%d", idx)
		renamed = true
		s.sysLog().Info("managed restore renumber selected", "from", sv.InterfaceName, "to", target)
		s.appLog.Full("managed-restore-renumber", sv.InterfaceName, fmt.Sprintf("Server will be restored as %s", target))
	}

	// Свой живой интерфейс — без записи (настройки потеряны) тоже: сам себе он
	// не сосед.
	excludeIface := ""
	if (storageSameIdentity || liveSameIdentity) && target == sv.InterfaceName {
		excludeIface = sv.InterfaceName
	}

	// Pre-flight all create/renumber paths.
	conflicts := s.preflight(ctx, sv, excludeIface)
	if len(conflicts) > 0 {
		outcome.Action = "conflict"
		outcome.Conflicts = conflicts
		s.sysLog().Warn("managed restore preflight conflict", "interface", sv.InterfaceName, "target", target, "conflicts", len(conflicts))
		s.appLog.Warn("managed-restore-preflight-conflict", sv.InterfaceName, fmt.Sprintf("Server preflight found %d conflict(s)", len(conflicts)))
		return outcome
	}
	// Подсеть — за этим восстановлением до выхода, как у Create (F554).
	// preflight читал занятые без резервации: параллельное создание могло
	// занять подсеть после него.
	release, err := s.reserveServerSubnet(ctx, sv.Address, sv.Mask, sv.ListenPort, excludeIface, workingNeighbour)
	if err != nil {
		outcome.Action = "conflict"
		outcome.Conflicts = []string{err.Error()}
		s.sysLog().Warn("managed restore preflight conflict", "interface", sv.InterfaceName, "target", target, "conflicts", 1)
		s.appLog.Warn("managed-restore-preflight-conflict", sv.InterfaceName, "Server preflight found 1 conflict(s)")
		return outcome
	}
	defer release()

	persistMode := persistAdd
	if storageSameIdentity && target == sv.InterfaceName {
		persistMode = persistUpdateExisting
	}
	if storageSameIdentity && target != sv.InterfaceName {
		persistMode = persistRenameExisting
	}

	// Живой сервер того же ключа в исходном слоте (записи в storage нет) —
	// restore берёт его, и «не создано» тут не ошибка. Иначе существующая
	// запись — чужая, в том числе ещё не видимая памяти (ifcreated под
	// нагрузкой опаздывает до ~7 с): ошибка без настроек (F574).
	existingOK := liveSameIdentity && target == sv.InterfaceName
	twins := s.disabledTwinsNote(ctx, sv, target)
	var missingSegs []string
	sv.LANSegments, missingSegs = s.presentLANSegments(ctx, sv.LANSegments)
	if err := s.applyOne(ctx, target, sv, persistMode, existingOK); err != nil {
		outcome.Action = "failed"
		outcome.Error = err.Error()
		s.sysLog().Error("managed restore apply failed", "interface", sv.InterfaceName, "target", target, "error", err)
		s.appLog.Error("managed-restore-apply-failed", sv.InterfaceName, "Failed to apply managed server restore transaction")
		return outcome
	}

	if renamed {
		outcome.Action = "renamed"
		outcome.NewName = target
		s.sysLog().Info("managed restore server restored with renumber", "from", sv.InterfaceName, "to", target)
	} else {
		outcome.Action = "created"
		s.sysLog().Info("managed restore server created", "interface", target)
	}
	var notes []string
	if len(sv.ASC) == 0 {
		notes = append(notes, warnASCNotSaved)
		s.appLog.Warn("managed-restore-no-asc", target, warnASCNotSaved)
	}
	if len(missingSegs) > 0 {
		note := "Доступ к LAN-сегментам не восстановлен, на роутере их нет: " + strings.Join(missingSegs, ", ") + "."
		notes = append(notes, note)
		s.appLog.Warn("managed-restore-lan-segments", target, note)
	}
	if note := s.lostPeerSubnetsNote(target, sv.Peers, nil); note != "" {
		notes = append(notes, note)
	}
	if twins != "" {
		notes = append(notes, twins)
		s.appLog.Warn("managed-restore-disabled-twin", target, twins)
	}
	outcome.Warning = strings.Join(notes, " ")
	return outcome
}

// disabledTwinsNote — выключенные интерфейсы с подсетью сервера. Восстановлению
// они не помеха (workingNeighbour), но включить такой рядом с сервером роутер
// откажет, и узнать об этом лучше сейчас. Пусто — таких нет.
func (s *Service) disabledTwinsNote(ctx context.Context, sv ManagedServerExport, target string) string {
	subnet, err := parseManagedSubnet(sv.Address, sv.Mask)
	var used []usedSubnet
	if err == nil {
		used, err = s.listUsedSubnets(ctx, target)
	}
	if err != nil {
		s.appLog.Warn("managed-restore-disabled-twin", target, "выключенные соседи не проверены: "+err.Error())
		return ""
	}
	var twins []string
	for _, u := range used {
		if u.off && subnetsOverlap(subnet, u.cidr) {
			name := u.id
			if u.label != u.id {
				name = fmt.Sprintf("«%s» (%s)", u.label, u.id)
			}
			twins = append(twins, name+" — "+u.cidr.String())
		}
	}
	if len(twins) == 0 {
		return ""
	}
	return "Подсеть сервера занимают и выключенные интерфейсы: " + strings.Join(twins, ", ") +
		". Пока они выключены, всё работает; включить их вместе с сервером роутер не даст."
}

// preflight runs read-only conflict checks for one server. Returns a slice
// of human-readable conflict reasons; empty means OK to apply.
func (s *Service) preflight(ctx context.Context, sv ManagedServerExport, excludeIface string) []string {
	var reasons []string

	// Reuse Create-level server validation.
	inflight, inflightPorts := s.reservations()
	if err := s.validateServerParams(ctx, sv.Address, sv.Mask, sv.ListenPort, excludeIface, workingNeighbour, inflight, inflightPorts); err != nil {
		reasons = append(reasons, err.Error())
	}

	subnet, err := parseManagedSubnet(sv.Address, sv.Mask)
	if err != nil {
		reasons = append(reasons, "подсеть сервера: "+err.Error())
		return reasons
	}

	seenPub := map[string]struct{}{}
	seenIP := map[string]struct{}{}
	serverIP := net.ParseIP(sv.Address)
	for _, peer := range sv.Peers {
		pub := strings.TrimSpace(peer.PublicKey)
		if pub == "" {
			reasons = append(reasons, "у одного из клиентов нет публичного ключа")
			continue
		}
		if _, ok := seenPub[pub]; ok {
			reasons = append(reasons, fmt.Sprintf("публичный ключ клиента «%s» повторяется", peerName(peer.Description, pub)))
		}
		seenPub[pub] = struct{}{}
		if peer.TunnelIP == "" {
			reasons = append(reasons, fmt.Sprintf("у клиента «%s» нет адреса", peerName(peer.Description, pub)))
			continue
		}
		ip, _, err := net.ParseCIDR(peer.TunnelIP)
		if err != nil {
			reasons = append(reasons, fmt.Sprintf("неверный адрес клиента «%s»: %s", peerName(peer.Description, pub), peer.TunnelIP))
			continue
		}
		if err := validatePeerTunnelIP(subnet, serverIP, ip); err != nil {
			reasons = append(reasons, fmt.Sprintf("клиент «%s»: %v", peerName(peer.Description, pub), err))
		}
		ipKey := ip.String()
		if _, ok := seenIP[ipKey]; ok {
			reasons = append(reasons, fmt.Sprintf("адрес %s у нескольких клиентов", ipKey))
		}
		seenIP[ipKey] = struct{}{}
	}

	return reasons
}

func (s *Service) findStorageOccupant(ifaceName string) (storage.ManagedServer, bool) {
	existing, ok := s.settings.GetManagedServerByID(ifaceName)
	if !ok || existing == nil {
		return storage.ManagedServer{}, false
	}
	return *existing, true
}

// liveInterfaceIdentity: есть ли живой интерфейс в слоте и тот ли это сервер.
// err — сбой чтения (список интерфейсов или конфигурация существующего
// Wireguard); отсутствие интерфейса ошибкой не считается.
func (s *Service) liveInterfaceIdentity(ctx context.Context, sv ManagedServerExport) (exists bool, same bool, err error) {
	if s.queries == nil || s.queries.Interfaces == nil {
		return false, false, nil
	}
	iface, err := s.queries.Interfaces.Get(ctx, sv.InterfaceName)
	if err != nil {
		return false, false, err // сбой чтения — не «слот свободен»
	}
	if iface == nil { // Get: (nil, nil) — интерфейса нет
		return false, false, nil
	}
	if !strings.EqualFold(iface.Type, "wireguard") {
		return true, false, nil
	}
	if s.queries.WGServers == nil {
		return true, false, nil
	}
	liveWG, err := s.queries.WGServers.Get(ctx, sv.InterfaceName)
	if err != nil {
		return true, false, err
	}
	if liveWG == nil {
		return true, false, nil
	}
	backupPub, err := derivePublicKeyFromPrivate(sv.PrivateKey)
	if err != nil {
		return true, false, nil
	}
	if backupPub == "" || strings.TrimSpace(liveWG.PublicKey) == "" {
		return true, false, nil
	}
	return true, strings.TrimSpace(liveWG.PublicKey) == backupPub, nil
}

func derivePublicKeyFromPrivate(privateKey string) (string, error) {
	raw, err := base64.StdEncoding.DecodeString(strings.TrimSpace(privateKey))
	if err != nil {
		return "", err
	}
	curve := ecdh.X25519()
	priv, err := curve.NewPrivateKey(raw)
	if err != nil {
		return "", err
	}
	return base64.StdEncoding.EncodeToString(priv.PublicKey().Bytes()), nil
}

// samePubKey reports whether the existing server and the input describe
// the same server identity. Both sides come from the same kernel at some
// point, so identical private keys imply identical public keys without a
// derivation call.
func samePubKey(existing storage.ManagedServer, input ManagedServerExport) bool {
	if existing.PrivateKey == "" || input.PrivateKey == "" {
		return false
	}
	return existing.PrivateKey == input.PrivateKey
}

// applyOne is the per-server transaction: RCI create, configure, set
// private key, set NAT, add peers, persist to settings.json. После создания
// любой отказ сносит интерфейс (cleanupInterface), так что частичное
// состояние NDMS не остаётся, — если он наш (owned); живой сервер, взятый
// как существующий (existingOK), не сносится. Весь поток идёт по доказательству из
// rciCreateInterface; занятые сети — одним снимком на сервер, не на пира.
func (s *Service) applyOne(ctx context.Context, target string, sv ManagedServerExport, persistMode restorePersistMode, existingOK bool) (err error) {
	s.sysLog().Debug("managed restore apply start", "interface", sv.InterfaceName, "target", target, "peers", len(sv.Peers), "persistMode", persistMode)
	iface, owned, err := s.rciCreateInterface(ctx, target, existingOK)
	if err != nil {
		return fmt.Errorf("интерфейс не создан: %w", err)
	}
	defer func() {
		if err != nil && owned {
			s.sysLog().Warn("managed restore cleanup after failure", "interface", target)
			// Как в Create: частично применённый configure при несошедшем сносе
			// виден следующей проверке только свежим списком.
			s.queries.Interfaces.Invalidate(target)
			s.cleanupInterface(ctx, iface)
		}
	}()
	if err := s.rciConfigureServer(ctx, iface, sv.Description, sv.Address, sv.Mask, sv.ListenPort, effectiveMTU(sv.MTU)); err != nil {
		return fmt.Errorf("интерфейс не настроен: %w", err)
	}
	// Адрес и порт — в карту: метка «грязно», следующее чтение берёт свежий
	// список (П4, F546).
	s.queries.Interfaces.Invalidate(target)
	if err := s.rciSetPrivateKey(ctx, iface, sv.PrivateKey); err != nil {
		return fmt.Errorf("приватный ключ не записан: %w", err)
	}
	mode := sv.NATMode
	if mode == "" { // старый бэкап без natMode
		if sv.NATEnabled {
			mode = "full"
		} else {
			mode = "none"
		}
	}
	sv.NATMode = mode // персист (saved := sv ниже)
	sv.NATEnabled = mode == "full"
	var prevWANs []string
	if !owned { // на только что созданном интерфейсе правил нет — снимать нечего
		prevWANs = sv.StaticNATList()
	}
	wans, err := s.applyNATModeRaw(ctx, iface, mode, prevWANs)
	if err != nil {
		return fmt.Errorf("режим NAT не установлен: %w", err)
	}
	sv.NATStaticWANs = wans
	sv.NATStaticWAN = ""
	if err := s.applyPolicy(ctx, iface, sv.Policy); err != nil {
		return fmt.Errorf("политика доступа не назначена: %w", err)
	}
	// Запись хранит ASC, под который выпущены конфигурации клиентов, — в том
	// числе когда сверка не прочиталась. Сервер без обфускации на только что
	// созданном интерфейсе: снимать нечего, команда не нужна.
	storedASC := ascDisabled
	if len(sv.ASC) == 0 {
		storedASC = nil
	} else if !owned || !isASCDisabledRaw(sv.ASC) {
		if storedASC, err = s.applyASCParams(ctx, iface, sv.ASC); err != nil && !s.ascUnverified("managed-restore", iface.Name(), err) {
			return fmt.Errorf("параметры обфускации не применены: %w", err)
		}
	}
	// Пиры клонируем: слайс общий с входным sv, а мы его правим (сети за
	// клиентом, сигнатуры ниже).
	peers := slices.Clone(sv.Peers)
	var snap occupiedSnap
	var snapErr error
	if slices.ContainsFunc(peers, func(p storage.ManagedPeer) bool { return len(p.RemoteSubnets) > 0 }) {
		snap, _, _, snapErr = s.occupiedSnapshot(ctx, "")
	}
	var taken []peersubnet.Occupied
	for i := range peers {
		peer := &peers[i]
		ip, _, err := net.ParseCIDR(peer.TunnelIP)
		if err != nil {
			return fmt.Errorf("неверный адрес клиента «%s»: %s", peerName(peer.Description, peer.PublicKey), peer.TunnelIP)
		}
		if err := s.rciAddPeer(ctx, iface, peer.PublicKey, peer.PresharedKey, peer.Description, ip.String(), peer.Enabled); err != nil {
			return fmt.Errorf("клиент «%s» не добавлен: %w", peerName(peer.Description, peer.PublicKey), err)
		}
		s.restorePeerSubnets(ctx, iface, peer, snap, snapErr, &taken)
	}
	// ACL сегментов — после пиров: план берёт сети за клиентом, принятые
	// restorePeerSubnets, а не все из бэкапа.
	if err := s.applyLANSegmentsRaw(ctx, iface, sv.Address, sv.Mask, sv.LANSegments, serverPeerSubnets(peers), nil); err != nil {
		if len(sv.LANSegments) > 0 {
			return fmt.Errorf("доступ к LAN-сегментам не настроен: %w", err)
		}
		// Снятие при восстановлении best-effort: список без сегментов — не
		// повод ронять восстановление сервера.
		s.appLog.Warn("lan-acl", iface.Name(), "список LAN-сегментов не сверен: "+err.Error())
	}
	// Persist to settings.json under the (possibly renamed) target.
	saved := sv
	saved.InterfaceName = target
	saved.ASC = storedASC
	// Сигнатура из ASC-снимка старого бэкапа принадлежала серверу — раздаём
	// её пирам, у которых своей нет, и у сервера не сохраняем (V36).
	saved.Peers = peers
	if len(sv.ASC) > 0 {
		i1, i2, i3, i4, i5, err := extractASCSignatures(sv.ASC)
		if err != nil {
			return fmt.Errorf("сигнатура обфускации не прочитана: %w", err)
		}
		if i1 != "" || i2 != "" || i3 != "" || i4 != "" || i5 != "" {
			saved.LegacyI1, saved.LegacyI2, saved.LegacyI3, saved.LegacyI4, saved.LegacyI5 = i1, i2, i3, i4, i5
		}
	}
	storage.MovePeerSignaturesFromServer(&saved)
	switch persistMode {
	case persistUpdateExisting:
		s.sysLog().Debug("managed restore persisting mode", "target", target, "mode", "update-existing")
		if err := s.settings.UpdateManagedServer(target, func(dst *storage.ManagedServer) error {
			*dst = saved
			return nil
		}); err != nil {
			return fmt.Errorf("настройки сервера не сохранены: %w", err)
		}
	case persistRenameExisting:
		s.sysLog().Debug("managed restore persisting mode", "source", sv.InterfaceName, "target", target, "mode", "rename-existing")
		old, ok := s.settings.GetManagedServerByID(sv.InterfaceName)
		if !ok || old == nil {
			return fmt.Errorf("в настройках нет прежней записи сервера %s", sv.InterfaceName)
		}
		if err := s.settings.AddManagedServer(saved); err != nil {
			return fmt.Errorf("настройки сервера не сохранены: %w", err)
		}
		if err := s.settings.DeleteManagedServer(sv.InterfaceName); err != nil {
			s.sysLog().Warn("managed restore rename rollback started", "source", sv.InterfaceName, "target", target, "error", err)
			_ = s.settings.DeleteManagedServer(saved.InterfaceName)
			_ = s.settings.AddManagedServer(*old)
			return fmt.Errorf("прежняя запись сервера не удалена: %w", err)
		}
	default:
		s.sysLog().Debug("managed restore persisting mode", "target", target, "mode", "add")
		if err := s.settings.AddManagedServer(saved); err != nil {
			return fmt.Errorf("настройки сервера не сохранены: %w", err)
		}
	}
	return nil
}

// restorePeerSubnets ставит сети за клиентом пересозданного из бэкапа пира —
// best-effort, как соседние шаги восстановления. Сети из бэкапа проверяются
// как при правке (занятые, кроме самого пира; пересечения внутри списка):
// конфликтующие не ставятся и из записи убираются с предупреждением. Не
// встали — из записи убираем все: карточка не должна показывать сети,
// которых на роутере нет. Вызывающий держит LockPeerSubnets.
//
// snap — занятые сети, снятые ОДИН раз на сервер до добавления пиров
// (snapErr — отказ снимка); taken — сети, уже принятые у предыдущих пиров
// этого сервера в этом же восстановлении: их в снимке нет. Принятые здесь
// сети дописываются в taken. Интерфейс — доказательство потока: список на
// пира не перечитывается.
func (s *Service) restorePeerSubnets(ctx context.Context, conf query.Confirmed, peer *storage.ManagedPeer, snap occupiedSnap, snapErr error, taken *[]peersubnet.Occupied) {
	if len(peer.RemoteSubnets) == 0 {
		return
	}
	iface := conf.Name()
	name := peerName(peer.Description, peer.PublicKey)
	if snapErr != nil {
		s.appLog.Warn("managed-restore-peer-subnets", iface,
			fmt.Sprintf("сети за клиентом пира «%s» не проверены и сняты с записи: %v", name, snapErr))
		peer.RemoteSubnets = nil
		return
	}
	occupied := append(snap.working().without(PeerRef{Iface: iface, PubKey: peer.PublicKey}), *taken...)
	var accepted []string
	var acceptedNets []peersubnet.Occupied
	for _, sn := range peer.RemoteSubnets {
		v, err := peersubnet.ValidateRemoteSubnets([]string{sn}, occupied)
		if err != nil {
			s.appLog.Warn("managed-restore-peer-subnets", iface,
				fmt.Sprintf("сеть за клиентом пира «%s» не восстановлена и снята с записи: %v", name, err))
			continue
		}
		for _, c := range v {
			_, n, _ := net.ParseCIDR(c)
			o := peersubnet.Occupied{Net: n, Label: peerLabel(peer.Description, peer.PublicKey, iface)}
			occupied = append(occupied, o)
			acceptedNets = append(acceptedNets, o)
		}
		accepted = append(accepted, v...)
	}
	peer.RemoteSubnets = accepted
	if len(accepted) == 0 {
		return
	}
	router, err := s.peerRouter()
	if err == nil {
		var hosts []net.IP
		if ip, _, perr := net.ParseCIDR(peer.TunnelIP); perr == nil {
			hosts = append(hosts, ip)
		}
		err = peersubnet.ReconcileConfirmed(ctx, router, conf, peer.PublicKey, hosts, peer.RemoteSubnets)
	}
	if err != nil {
		s.appLog.Warn("managed-restore-peer-subnets", iface,
			fmt.Sprintf("сети за клиентом пира «%s» не восстановлены и сняты с записи: %v", name, err))
		peer.RemoteSubnets = nil
		return
	}
	*taken = append(*taken, acceptedNets...)
}

// preflightMergePeers проверяет входящих пиров merge-пути: пустой и битый
// ключ, дубли ключей и адресов, попадание адреса в подсеть сервера. Уже
// присутствующих пиров не смотрит — их отсеивает applyMergePeers.
func (s *Service) preflightMergePeers(existing storage.ManagedServer, sv ManagedServerExport) []string {
	var conflicts []string
	incomingPub := make(map[string]struct{}, len(sv.Peers))
	incomingIP := make(map[string]struct{}, len(sv.Peers))
	serverSubnet, err := parseManagedSubnet(existing.Address, existing.Mask)
	if err != nil {
		return []string{"подсеть работающего сервера: " + err.Error()}
	}
	serverIP := net.ParseIP(existing.Address)
	for _, peer := range sv.Peers {
		pub := strings.TrimSpace(peer.PublicKey)
		if pub == "" {
			conflicts = append(conflicts, "у одного из клиентов нет публичного ключа")
			continue
		}
		if _, ok := incomingPub[pub]; ok {
			conflicts = append(conflicts, fmt.Sprintf("публичный ключ клиента «%s» повторяется", peerName(peer.Description, pub)))
		}
		incomingPub[pub] = struct{}{}
		// Ключ из чужого бэкапа доезжал до NDMS как есть, а журналы резали
		// его как pubkey[:8] и роняли процесс. Форма ключа — 32 байта base64.
		if b, err := base64.StdEncoding.DecodeString(pub); err != nil || len(b) != 32 {
			conflicts = append(conflicts, fmt.Sprintf("публичный ключ клиента «%s» повреждён", peerName(peer.Description, pub)))
			continue
		}
		ip, _, err := net.ParseCIDR(peer.TunnelIP)
		if err != nil {
			conflicts = append(conflicts, fmt.Sprintf("неверный адрес клиента «%s»: %s", peerName(peer.Description, pub), peer.TunnelIP))
			continue
		}
		ipStr := ip.String()
		if _, ok := incomingIP[ipStr]; ok {
			conflicts = append(conflicts, fmt.Sprintf("адрес %s у нескольких клиентов", ipStr))
		}
		incomingIP[ipStr] = struct{}{}
		if err := validatePeerTunnelIP(serverSubnet, serverIP, ip); err != nil {
			conflicts = append(conflicts, fmt.Sprintf("клиент «%s»: %v", peerName(peer.Description, pub), err))
		}
	}
	return conflicts
}

// mergeProof — интерфейс живого сервера для мержа и, если у недостающих пиров
// есть сети за клиентом, снимок занятых сетей — одним списком на весь мерж
// (сервер подтверждается тем же чтением). Отказ снимка — не отказ мержа: сети
// таких пиров снимаются с записи (snapErr), интерфейс подтверждается отдельно.
func (s *Service) mergeProof(ctx context.Context, existing storage.ManagedServer, sv ManagedServerExport) (iface query.Confirmed, snap occupiedSnap, snapErr, err error) {
	name := existing.InterfaceName
	missingWithSubnets := slices.ContainsFunc(sv.Peers, func(p storage.ManagedPeer) bool {
		return len(p.RemoteSubnets) > 0 && !slices.ContainsFunc(existing.Peers, func(e storage.ManagedPeer) bool { return e.PublicKey == p.PublicKey })
	})
	if missingWithSubnets {
		var ok bool
		if snap, iface, ok, snapErr = s.occupiedSnapshot(ctx, name); snapErr == nil {
			if !ok {
				err = errServerGone(name)
			}
			return iface, snap, nil, err
		}
	}
	iface, err = s.requireServer(ctx, name)
	return iface, nil, snapErr, err
}

func (s *Service) applyMergePeers(ctx context.Context, iface query.Confirmed, existing storage.ManagedServer, sv ManagedServerExport, snap occupiedSnap, snapErr error) (int, error) {
	have := make(map[string]struct{}, len(existing.Peers))
	for _, p := range existing.Peers {
		have[p.PublicKey] = struct{}{}
	}
	added := 0
	var missingPeers []storage.ManagedPeer
	var taken []peersubnet.Occupied
	// Откат снимает и маршруты сетей за клиентом: allow-ips уходят с пиром, а
	// маршруты с меткой остались бы сиротами. Метки ищутся на роутере у каждого
	// пира — и у того, чьи сети restorePeerSubnets снял с записи после
	// незавершённого отката. Без Commands (nil) сетей поставить было нечем.
	rollback := func() {
		router, _ := s.peerRouter()
		for _, p := range missingPeers {
			s.rollbackAddedPeer(ctx, "managed-restore-merge", iface, p.PublicKey, p.Description, router)
		}
	}
	for _, peer := range sv.Peers {
		if _, ok := have[peer.PublicKey]; ok {
			continue
		}
		ip, _, err := net.ParseCIDR(peer.TunnelIP)
		if err != nil {
			return added, fmt.Errorf("неверный адрес клиента «%s»: %s", peerName(peer.Description, peer.PublicKey), peer.TunnelIP)
		}
		if err := s.rciAddPeer(ctx, iface, peer.PublicKey, peer.PresharedKey, peer.Description, ip.String(), peer.Enabled); err != nil {
			rollback()
			return added, fmt.Errorf("клиент «%s» не добавлен: %w", peerName(peer.Description, peer.PublicKey), err)
		}
		// peer — копия элемента sv.Peers: правка сетей входной бэкап не трогает.
		s.restorePeerSubnets(ctx, iface, &peer, snap, snapErr, &taken)
		missingPeers = append(missingPeers, peer)
		have[peer.PublicKey] = struct{}{}
		added++
	}
	if added == 0 {
		s.sysLog().Debug("managed restore merge found no missing peers", "interface", existing.InterfaceName)
		return 0, nil
	}
	// Сети за клиентом добавленных пиров — в ACL LAN-сегментов, best-effort,
	// как и сами сети при восстановлении.
	undoACL := func(context.Context) {}
	if aclEdit, err := s.planPeerSubnetsACL(ctx, &existing, serverPeerSubnets(missingPeers), nil, append(serverPeerSubnets(existing.Peers), serverPeerSubnets(missingPeers)...)); err != nil {
		s.appLog.Warn("managed-restore-peer-subnets", existing.InterfaceName, "сети за клиентом не открыты в LAN-сегменты: "+err.Error())
	} else if undoACL, err = s.applyPeerSubnetsACL(ctx, iface, &existing, aclEdit); err != nil {
		undoACL = func(context.Context) {}
		s.appLog.Warn("managed-restore-peer-subnets", existing.InterfaceName, "сети за клиентом не открыты в LAN-сегменты: "+err.Error())
	}
	if err := s.settings.UpdateManagedServer(existing.InterfaceName, func(target *storage.ManagedServer) error {
		target.Peers = append(target.Peers, missingPeers...)
		return nil
	}); err != nil {
		s.sysLog().Warn("managed restore merge storage update failed; rolling back peers", "interface", existing.InterfaceName, "addedPeers", len(missingPeers), "error", err)
		rbCtx, cancel := detachedCtx(ctx)
		undoACL(rbCtx)
		cancel()
		rollback()
		return added, fmt.Errorf("добавленные клиенты не сохранены: %w", err)
	}
	s.sysLog().Info("managed restore merge persisted", "interface", existing.InterfaceName, "addedPeers", added)
	return added, nil
}

func (s *Service) applyASCOnMerge(ctx context.Context, iface query.Confirmed, asc json.RawMessage) error {
	ifaceName := iface.Name()
	applied, err := s.applyASCParams(ctx, iface, asc)
	if err != nil && !s.ascUnverified("managed-restore-merge", ifaceName, err) {
		if sv, ok := s.settings.GetManagedServerByID(ifaceName); ok && errors.Is(err, ErrASCNotApplied) {
			s.resyncASC(ctx, *sv)
		}
		return fmt.Errorf("параметры обфускации не применены: %w", err)
	}
	if err := s.storeASC(ifaceName, applied); err != nil {
		return fmt.Errorf("параметры обфускации не сохранены: %w", err)
	}
	i1, i2, i3, i4, i5, err := extractASCSignatures(asc)
	if err != nil {
		s.sysLog().Error("managed restore merge ASC signatures parse failed", "interface", ifaceName, "error", err)
		s.appLog.Error("managed-restore-merge-asc-signatures", ifaceName, "ASC applied, but I1-I5 signatures could not be parsed: "+err.Error())
		return fmt.Errorf("сигнатура обфускации не прочитана: %w", err)
	}
	if i1 == "" && i2 == "" && i3 == "" && i4 == "" && i5 == "" {
		return nil
	}
	// Сигнатура из ASC-снимка достаётся пирам без своей (V36); у сервера
	// она не оседает.
	if err := s.settings.UpdateManagedServer(ifaceName, func(target *storage.ManagedServer) error {
		target.LegacyI1, target.LegacyI2, target.LegacyI3, target.LegacyI4, target.LegacyI5 = i1, i2, i3, i4, i5
		storage.MovePeerSignaturesFromServer(target)
		return nil
	}); err != nil {
		return fmt.Errorf("сигнатура обфускации не сохранена: %w", err)
	}
	return nil
}

func (s *Service) applyPolicy(ctx context.Context, iface query.Confirmed, policy string) error {
	switch strings.TrimSpace(policy) {
	case "", "none":
		return nil
	default:
		return s.rciSetHotspotPolicy(ctx, iface, policy)
	}
}

func (s *Service) preflightBatch(in []ManagedServerExport) []RestoreOutcome {
	byIndex := map[int][]string{}
	nameSeen := map[string]struct{}{}
	keySeen := map[string]string{}
	portSeen := map[int]string{}
	var subnets []struct {
		name string
		net  *net.IPNet
	}
	peerPubSeen := map[string]string{}

	addConflict := func(idx int, msg string) {
		byIndex[idx] = append(byIndex[idx], msg)
	}

	for i, sv := range in {
		if _, ok := nameSeen[sv.InterfaceName]; ok {
			addConflict(i, fmt.Sprintf("сервер %s указан несколько раз", sv.InterfaceName))
		}
		nameSeen[sv.InterfaceName] = struct{}{}
		if strings.TrimSpace(sv.PrivateKey) != "" {
			if prev, ok := keySeen[sv.PrivateKey]; ok {
				addConflict(i, fmt.Sprintf("у серверов %s и %s один и тот же приватный ключ", prev, sv.InterfaceName))
			} else {
				keySeen[sv.PrivateKey] = sv.InterfaceName
			}
		}
		if prev, ok := portSeen[sv.ListenPort]; ok {
			addConflict(i, fmt.Sprintf("у серверов %s и %s один и тот же порт %d", prev, sv.InterfaceName, sv.ListenPort))
		} else {
			portSeen[sv.ListenPort] = sv.InterfaceName
		}
		cidr, err := parseManagedSubnet(sv.Address, sv.Mask)
		if err == nil {
			for _, s2 := range subnets {
				if findConflict(cidr, []usedSubnet{{label: s2.name, cidr: s2.net}}) != nil {
					addConflict(i, fmt.Sprintf("подсеть %s пересекается с подсетью сервера %s (%s)", cidr.String(), s2.name, s2.net.String()))
				}
			}
			subnets = append(subnets, struct {
				name string
				net  *net.IPNet
			}{name: sv.InterfaceName, net: cidr})
		}
		for _, p := range sv.Peers {
			if prev, ok := peerPubSeen[p.PublicKey]; ok {
				addConflict(i, fmt.Sprintf("публичный ключ клиента «%s» повторяется: серверы %s и %s", peerName(p.Description, p.PublicKey), prev, sv.InterfaceName))
			} else if strings.TrimSpace(p.PublicKey) != "" {
				peerPubSeen[p.PublicKey] = sv.InterfaceName
			}
		}
	}
	if len(byIndex) == 0 {
		return nil
	}
	s.sysLog().Warn("managed restore batch conflict detected", "servers", len(in), "conflictedServers", len(byIndex))
	for i := range in {
		if _, ok := byIndex[i]; !ok {
			byIndex[i] = []string{"ошибки у других серверов из списка — сначала исправьте их"}
		}
	}
	out := make([]RestoreOutcome, 0, len(in))
	for i, sv := range in {
		out = append(out, RestoreOutcome{
			Name:      sv.InterfaceName,
			Action:    "conflict",
			Conflicts: byIndex[i],
		})
	}
	return out
}

func summarizeRestoreOutcomes(outcomes []RestoreOutcome) (created, merged, renamed, conflicts, failed int) {
	for _, o := range outcomes {
		switch o.Action {
		case "created":
			created++
		case "merged":
			merged++
		case "renamed":
			renamed++
		case "conflict":
			conflicts++
		case "failed":
			failed++
		}
	}
	return
}
