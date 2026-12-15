package main

import (
	"context"

	"github.com/hoaxisr/awg-manager/internal/api"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/routesmigrate"
)

// setupRoutesMigration собирает перенос правил NDMS в группы firc. После
// setupFirc (клиент и API пакета firc), до setupServer.
func (a *app) setupRoutesMigration() {
	runner := routesmigrate.NewRunner(a.dataDir, a.fircClient,
		routesmigrate.NewNDMSRemover(a.ndmsQueries, a.ndmsCommands),
		migrationNames{a}, a.settingsStore)
	h := api.NewRoutesMigrationHandler(runner, a.fircRunning, a.singboxBusy)
	h.SetEventBus(a.eventBus)
	h.SetLogger(a.loggingService)
	a.routesMigrationHandler = h
}

// fircRunning — пакет firc ready и демон работает: переносу есть куда писать.
func (a *app) fircRunning(ctx context.Context) bool {
	st, err := a.fircPkgHandler.Status(ctx)
	return err == nil && st.State == string(fircpkg.StateReady) && st.Running
}

// migrationNames — routesmigrate.NameSource поверх каталога, хранилища
// туннелей и стора интерфейсов NDMS.
type migrationNames struct{ a *app }

func (n migrationNames) ResolveInterface(ctx context.Context, tunnelID string) (string, error) {
	return n.a.catalog.ResolveInterface(ctx, tunnelID)
}

func (n migrationNames) IsNativeWG(tunnelID string) (int, bool) {
	t, err := n.a.awgStore.Get(tunnelID)
	if err != nil || t == nil || t.Backend != "nativewg" {
		return 0, false
	}
	return t.NWGIndex, true
}

// Exists — каталог маршрутизации: запись туннеля, имя ядра системного
// интерфейса, WAN в модели из списка интерфейсов NDMS.
func (n migrationNames) Exists(ctx context.Context, tunnelID string) bool {
	return n.a.catalog.Exists(ctx, tunnelID)
}

func (n migrationNames) ResolveSystemName(ctx context.Context, ndmsName string) string {
	return n.a.ndmsQueries.Interfaces.ResolveSystemName(ctx, ndmsName)
}
