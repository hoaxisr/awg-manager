package managed

import (
	"context"
	"slices"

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

// ReconcileStaticNAT — выходы static NAT серверов в режиме internet-only вслед
// за составом интерфейсов (F1038): режим ставит правила на выходы, какие есть в
// момент выбора, и туннель, поднятый позже, оставался без подмены источника.
// Зовётся по хукам NDMS. Добавляет недостающие правила; из записи уходят те,
// которых на роутере больше нет, — их NDMS снял вместе с интерфейсом. Правило
// на интерфейс, переставший быть выходом, остаётся: трафика в нём нет.
//
// Сверка — с роутером, а не с записью: туннель, пересозданный под тем же
// именем, в записи есть, а правило ушло с прежним интерфейсом.
func (s *Service) ReconcileStaticNAT(ctx context.Context) {
	defer s.LockNATMode()()

	stored := map[string][]string{} // сервер → выходы из записи
	system := map[string]bool{}
	for _, sv := range s.settings.GetManagedServers() {
		if sv.NATMode == "internet-only" {
			stored[sv.InterfaceName] = sv.StaticNATList()
		}
	}
	if st, err := s.settings.Get(); err == nil {
		for id, meta := range st.ServerInterfaceMeta {
			// У системного сервера список и есть признак режима: прочие его
			// очищают (ServersHandler.SetNAT).
			if wans := meta.StaticNATList(); len(wans) > 0 {
				stored[id], system[id] = wans, true
			}
		}
	}
	if len(stored) == 0 {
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
	for id, wans := range stored {
		next := s.reconcileServerExits(ctx, id, wans, exits, rules)
		if next == nil || slices.Equal(next, wans) {
			continue
		}
		if system[id] {
			err = s.settings.UpdateServerInterfaceMeta(id, func(m *storage.ServerInterfaceMeta) error {
				m.NATStaticWANs, m.NATStaticWAN = next, ""
				return nil
			})
		} else {
			err = s.settings.UpdateManagedServer(id, func(sv *storage.ManagedServer) error {
				sv.NATStaticWANs, sv.NATStaticWAN = next, ""
				return nil
			})
		}
		if err != nil {
			s.appLog.Warn("nat", id, "выходы static NAT пересчитаны, но не записаны: "+err.Error())
		}
	}
}

// reconcileServerExits ставит серверу id недостающие правила на выходы exits и
// отдаёт список выходов, на которых правило стоит. nil — записи не менять:
// правил не осталось вовсе (у системного сервера пустой список — другой режим)
// или сервера нет в NDMS.
func (s *Service) reconcileServerExits(ctx context.Context, id string, stored, exits []string, rules []query.StaticNATEntry) []string {
	var missing, next []string
	server := s.ndmsNames(ctx, id)
	candidates := slices.Clone(stored)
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
	if len(missing) == 0 {
		return next
	}
	present, err := s.confirmWANs(ctx, append([]string{id}, missing...))
	if err != nil {
		s.appLog.Warn("nat", id, "выходы static NAT не пересчитаны: "+err.Error())
		return nil
	}
	iface, ok := present[id]
	if !ok {
		return nil
	}
	for _, m := range missing {
		wan, ok := present[m]
		if !ok {
			continue
		}
		if err := s.rciSetStaticNAT(ctx, iface, wan, true); err != nil {
			s.appLog.Warn("nat", id, "static NAT на выход "+m+" не поставлен: "+err.Error())
			continue
		}
		s.appLog.Info("nat", id, "static NAT поставлен на новый выход "+m)
		next = append(next, m)
	}
	return next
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
