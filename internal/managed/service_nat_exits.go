package managed

import (
	"context"
	"slices"
	"time"

	"github.com/hoaxisr/awg-manager/internal/ndms/query"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// LockNATMode — смена режима NAT сервера и пересчёт выходов идут по одному, от
// чтения записи до её сохранения; системный сервер берёт её через managedSvc.
// Иначе пересчёт, начатый до ухода из internet-only, вернул бы правило на
// роутер после его снятия. Нерекурсивна. Возвращает unlock.
func (s *Service) LockNATMode() (unlock func()) {
	s.natMu.Lock()
	return s.natMu.Unlock
}

// NATModeLocked — занята ли блокировка LockNATMode прямо сейчас. Только для
// тестов, как PeerSubnetsLocked.
func (s *Service) NATModeLocked() bool {
	if !s.natMu.TryLock() {
		return true
	}
	s.natMu.Unlock()
	return false
}

// natReconcileTimeout — срок одного пересчёта, от получения блокировки.
const natReconcileTimeout = time.Minute

// natServer — сервер в режиме internet-only. managed — запись панели, у
// системного сервера её нет.
type natServer struct {
	id      string
	wans    []string // выходы из записи
	managed *storage.ManagedServer
}

// ReconcileStaticNAT — выходы static NAT серверов в режиме internet-only вслед
// за составом интерфейсов (F1038): режим ставит правила на выходы, какие есть в
// момент выбора, и туннель, поднятый позже, оставался без подмены источника.
// Зовётся по хукам NDMS и на старте демона. Добавляет недостающие правила; из
// записи уходят те, которых на роутере больше нет, — их NDMS снял вместе с
// интерфейсом. Правило на интерфейс, переставший быть выходом, остаётся:
// трафика в нём нет.
//
// Сверка — с роутером, а не с записью: туннель, пересозданный под тем же
// именем, в записи есть, а правило ушло с прежним интерфейсом.
//
// Один пересчёт идёт, не больше одного ждёт: ждущий ещё ничего не прочитал и
// увидит изменения всех, кто пришёл после него.
func (s *Service) ReconcileStaticNAT(ctx context.Context) {
	if !s.natWaiting.CompareAndSwap(false, true) {
		return
	}
	defer s.LockNATMode()()
	s.natWaiting.Store(false)
	ctx, cancel := context.WithTimeout(ctx, natReconcileTimeout)
	defer cancel()

	var servers []natServer
	for _, sv := range s.settings.GetManagedServers() {
		if sv.NATMode == "internet-only" {
			servers = append(servers, natServer{id: sv.InterfaceName, wans: sv.StaticNATList(), managed: &sv})
		}
	}
	if st, err := s.settings.Get(); err == nil {
		for id, meta := range st.ServerInterfaceMeta {
			// У системного сервера список и есть признак режима: прочие его
			// очищают (ServersHandler.SetNAT).
			if wans := meta.StaticNATList(); len(wans) > 0 {
				servers = append(servers, natServer{id: id, wans: wans})
			}
		}
	}
	// Интерфейса сервера нет — ставить правила некому, выходы не читаются.
	servers = slices.DeleteFunc(servers, func(sv natServer) bool {
		rec, err := s.queries.Interfaces.Get(ctx, sv.id)
		if err != nil {
			s.natSkip(sv.id, "интерфейс сервера не прочитан: "+err.Error())
		}
		return err != nil || rec == nil
	})
	if len(servers) == 0 {
		return
	}

	// Выходы не прочитались или их нет — состав неизвестен, ничего не меняем:
	// запасной WAN natStaticTargets годится для выбора режима, а не здесь.
	exits, err := s.queries.RunningConfig.GlobalEgressInterfaces(ctx)
	if err != nil {
		s.appLog.Warn("nat", "internet-only", "выходы не пересчитаны, running-config недоступен: "+err.Error())
		return
	}
	if len(exits) == 0 {
		return
	}
	rules, err := s.queries.StaticNAT.List(ctx)
	if err != nil {
		s.appLog.Warn("nat", "internet-only", "выходы не пересчитаны, правила static NAT недоступны: "+err.Error())
		return
	}
	for _, sv := range servers {
		next := s.reconcileServerExits(ctx, sv, exits, rules)
		if next == nil || slices.Equal(next, sv.wans) {
			continue
		}
		if sv.managed != nil {
			err = s.settings.UpdateManagedServer(sv.id, func(t *storage.ManagedServer) error {
				t.NATStaticWANs, t.NATStaticWAN = next, ""
				return nil
			})
		} else {
			err = s.settings.UpdateServerInterfaceMeta(sv.id, func(m *storage.ServerInterfaceMeta) error {
				m.NATStaticWANs, m.NATStaticWAN = next, ""
				return nil
			})
		}
		if err != nil {
			s.appLog.Warn("nat", sv.id, "выходы static NAT пересчитаны, но не записаны: "+err.Error())
		}
	}
}

// reconcileServerExits ставит серверу недостающие правила на выходы exits и
// отдаёт список выходов, на которых правило стоит. nil — записи не менять:
// интерфейс не этого сервера или правил не осталось вовсе (ни одно не встало).
func (s *Service) reconcileServerExits(ctx context.Context, sv natServer, exits []string, rules []query.StaticNATEntry) []string {
	var missing, next []string
	server := s.ndmsNames(ctx, sv.id)
	candidates := slices.Clone(sv.wans)
	for _, e := range exits {
		if !slices.Contains(candidates, e) {
			candidates = append(candidates, e)
		}
	}
	for _, c := range candidates {
		names := s.ndmsNames(ctx, c)
		if slices.ContainsFunc(rules, func(r query.StaticNATEntry) bool {
			return slices.Contains(server, r.Interface) && slices.Contains(names, r.ToInterface)
		}) {
			next = append(next, c)
		} else if slices.Contains(exits, c) {
			missing = append(missing, c)
		}
	}
	if len(missing) == 0 && slices.Equal(next, sv.wans) {
		return next
	}
	if why := s.natServerForeign(ctx, sv, next); why != "" {
		s.natSkip(sv.id, why)
		return nil
	}
	delete(s.natSkipped, sv.id)
	if len(missing) == 0 {
		return next
	}
	present, err := s.confirmWANs(ctx, append([]string{sv.id}, missing...))
	if err != nil {
		s.appLog.Warn("nat", sv.id, "выходы static NAT не пересчитаны: "+err.Error())
		return nil
	}
	iface, ok := present[sv.id]
	if !ok {
		return nil
	}
	for _, m := range missing {
		wan, ok := present[m]
		if !ok {
			continue
		}
		if err := s.rciSetStaticNAT(ctx, iface, wan, true); err != nil {
			s.appLog.Warn("nat", sv.id, "static NAT на выход "+m+" не поставлен: "+err.Error())
			continue
		}
		s.appLog.Info("nat", sv.id, "static NAT поставлен на новый выход "+m)
		next = append(next, m)
	}
	return next
}

// natSkip пишет в журнал, почему сервер id пропущен: хуки идут пачками,
// поэтому причина — один раз. Под natMu.
func (s *Service) natSkip(id, why string) {
	if s.natSkipped[id] == why {
		return
	}
	if s.natSkipped == nil {
		s.natSkipped = map[string]string{}
	}
	s.natSkipped[id] = why
	s.appLog.Warn("nat", id, "static NAT не пересчитан: "+why)
}

// natServerForeign — почему интерфейс под именем сервера нельзя считать этим
// сервером; "" — он. После сброса NDMS под тем же именем может стоять чужое
// подключение, и правило увело бы его трафик под подмену источника. Сервер
// панели узнаётся по ключу. Ключа системного сервера в записи нет: он узнаётся
// по уже стоящему правилу из записи (stands) — сброс и снос интерфейса уносят
// их все.
func (s *Service) natServerForeign(ctx context.Context, sv natServer, stands []string) string {
	if sv.managed == nil {
		if !slices.ContainsFunc(stands, func(w string) bool { return slices.Contains(sv.wans, w) }) {
			return "на роутере нет ни одного правила из записи — выберите режим NAT заново"
		}
		return ""
	}
	if sv.managed.PrivateKey == "" {
		return "ключ сервера не записан, интерфейс не с чем сверить"
	}
	if _, same, err := s.liveInterfaceIdentity(ctx, *sv.managed); err != nil {
		return "интерфейс сервера не прочитан: " + err.Error()
	} else if !same {
		return "интерфейс на роутере не этого сервера (другой ключ)"
	}
	return ""
}

// ndmsNames — имена, которыми роутер называет интерфейс: id и метка (`ISP` у
// GigabitEthernet1).
func (s *Service) ndmsNames(ctx context.Context, id string) []string {
	names := []string{id}
	if rec, err := s.queries.Interfaces.Get(ctx, id); err == nil && rec != nil && rec.InterfaceName != "" {
		names = append(names, rec.InterfaceName)
	}
	return names
}
