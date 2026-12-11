package storage

// migrateManagedServers moves a legacy singular managedServer into the
// new ManagedServers slice. Idempotent. Caller holds s.mu.
func (s *SettingsStore) migrateManagedServers() { migrateManagedServersIn(s.settings) }

// migrateManagedServersIn — та же миграция, но от произвольной записи: мутаторы
// применяют её к КОПИИ настроек внутри updateUnlocked (F3), а не к живому кэшу.
func migrateManagedServersIn(settings *Settings) {
	if settings == nil || settings.ManagedServer == nil {
		return
	}
	// Prepend so an existing slice (theoretically already migrated) keeps
	// its order — but in practice mass migration only fires once, when
	// the slice is empty.
	migrated := append([]ManagedServer{*settings.ManagedServer}, settings.ManagedServers...)
	settings.ManagedServers = migrated
	settings.ManagedServer = nil
}

// MovePeerSignaturesFromServer раздаёт серверную сигнатуру LegacyI1..LegacyI5
// пирам, у которых своей нет, и очищает поля сервера. Байты копируются как
// есть; профиль остаётся пустым — по унаследованным байтам его не восстановить.
// Используется разбором старых бэкапов и ASC-снимков сервера.
// Идемпотентна: без непустых legacy-полей ничего не делает.
func MovePeerSignaturesFromServer(sv *ManagedServer) {
	if sv.LegacyI1 == "" && sv.LegacyI2 == "" && sv.LegacyI3 == "" && sv.LegacyI4 == "" && sv.LegacyI5 == "" {
		return
	}
	for j := range sv.Peers {
		p := &sv.Peers[j]
		if p.I1 != "" || p.I2 != "" || p.I3 != "" || p.I4 != "" || p.I5 != "" {
			continue
		}
		p.I1, p.I2, p.I3, p.I4, p.I5 = sv.LegacyI1, sv.LegacyI2, sv.LegacyI3, sv.LegacyI4, sv.LegacyI5
	}
	sv.LegacyI1, sv.LegacyI2, sv.LegacyI3, sv.LegacyI4, sv.LegacyI5 = "", "", "", "", ""
}
