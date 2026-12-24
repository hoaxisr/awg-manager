package events

// EventResourceInvalidated — тип SSE-события с подсказкой инвалидации.
const EventResourceInvalidated = "resource:invalidated"

// Resource — ключ подсказки инвалидации. Набор ЗАКРЫТ: каждое значение
// обязано быть известно фронту (union `ResourceKey` в
// `frontend/src/lib/stores/storeRegistry.ts`), иначе публикация уходит в
// никуда — `invalidateResource` на неизвестном ключе молча ничего не делает.
// Сверку держит TestResourceKeys_KnownToFrontend.
//
// Набор живёт здесь, а не в internal/api, потому что публикуют его и те
// пакеты, которым api импортировать нельзя (цикл): deviceproxy,
// singbox/router, ndms/command, orchestrator, pingcheck. Пока ключи лежали в
// api, эти пятеро писали их строковыми литералами и своими копиями хелпера
// в обход общего набора.
type Resource string

const (
	ResourceTunnels    Resource = "tunnels"
	ResourceServers    Resource = "servers"
	ResourceSettings   Resource = "settings"
	ResourceSysInfo    Resource = "sysInfo"
	ResourcePingcheck  Resource = "pingcheck"
	ResourceSaveStatus Resource = "saveStatus"
	ResourceMcpKeys    Resource = "mcpKeys"
	// ResourceUpdateSnapshots — снимки настроек перед обновлением: появляются
	// при автообновлении и уходят по сроку без участия страницы.
	ResourceUpdateSnapshots Resource = "updateSnapshots"

	ResourceSingboxStatus        Resource = "singbox.status"
	ResourceSingboxTunnels       Resource = "singbox.tunnels"
	ResourceSingboxSubscriptions Resource = "singbox.subscriptions"
	ResourceSingboxRouterStaging Resource = "singbox.router.staging"
	ResourceSingboxRouterRules   Resource = "singbox.router.rules"
	// ResourceSingboxFakeIP — конфиг FakeIP (слот 21-fakeip.json) изменён.
	// Reason — что именно: rules, rulesets, outbounds, dns-….
	ResourceSingboxFakeIP Resource = "singbox.fakeip"
	ResourceBypassSet     Resource = "bypass-set"

	ResourceRoutingTunnels          Resource = "routing.tunnels"
	ResourceRoutingAccessPolicies   Resource = "routing.accessPolicies"
	ResourceRoutingPolicyDevices    Resource = "routing.policyDevices"
	ResourceRoutingPolicyInterfaces Resource = "routing.policyInterfaces"
	ResourceRoutingClientRoutes     Resource = "routing.clientRoutes"

	ResourceDeviceProxyConfig  Resource = "deviceproxy.config"
	ResourceDeviceProxyRuntime Resource = "deviceproxy.runtime"

	// ResourceFirc — состояние пакета firc: статус и управление демоном,
	// установка/обновление/удаление пакета и ход операции, веб-интерфейс,
	// мутации через прокси /api/firc/v1/*.
	// Публикуют FircPkgHandler и проводка fircpkg (Manager).
	ResourceFirc Resource = "firc"
	// ResourceServersIngress — VLESS/XHTTP, Telegram-прокси и CDN-диспетчер:
	// конфиг и рантайм. Отдельно от ResourceServers, который приходит на
	// каждый такт метрик WG-серверов.
	ResourceServersIngress Resource = "servers.ingress"
	// ResourceKeenDNSCloud — настройка и состояние модуля KeenDNS Cloud.
	ResourceKeenDNSCloud Resource = "keendnsCloud"
	// ResourceSingboxDesyncScan — ход фонового подбора desync-стратегии.
	ResourceSingboxDesyncScan Resource = "singbox.router.desyncScan"
	// ResourceObfuscatorBinaries — установка и удаление бинарей wg-obfuscator.
	ResourceObfuscatorBinaries Resource = "obfuscator.binaries"
	// ResourceRoutesMigration — перенос правил NDMS в группы firc: ожидание,
	// прогноз и отчёт. Публикует RoutesMigrationHandler после run/decline.
	ResourceRoutesMigration Resource = "routesMigration"
)

// AllResources — перечень всего набора для сверки с фронтом.
// Новый ключ добавляется И сюда, иначе TestResourceKeys_Inventory краснеет.
var AllResources = []Resource{
	ResourceTunnels,
	ResourceServers,
	ResourceSettings,
	ResourceSysInfo,
	ResourcePingcheck,
	ResourceSaveStatus,
	ResourceMcpKeys,
	ResourceUpdateSnapshots,
	ResourceSingboxStatus,
	ResourceSingboxTunnels,
	ResourceSingboxSubscriptions,
	ResourceSingboxRouterStaging,
	ResourceSingboxRouterRules,
	ResourceSingboxFakeIP,
	ResourceBypassSet,
	ResourceRoutingTunnels,
	ResourceRoutingAccessPolicies,
	ResourceRoutingPolicyDevices,
	ResourceRoutingPolicyInterfaces,
	ResourceRoutingClientRoutes,
	ResourceDeviceProxyConfig,
	ResourceDeviceProxyRuntime,
	ResourceFirc,
	ResourceServersIngress,
	ResourceKeenDNSCloud,
	ResourceSingboxDesyncScan,
	ResourceObfuscatorBinaries,
	ResourceRoutesMigration,
}

// Publisher — минимум шины, которого хватает для подсказки инвалидации.
// Нужен тем, кто держит не *Bus, а свой узкий интерфейс публикации
// (singbox/router).
type Publisher interface {
	Publish(eventType string, data any)
}

// PublishInvalidated — единственный способ послать подсказку инвалидации.
// Безопасен на nil-шине: обработчики в тестах конструируются без неё.
func (b *Bus) PublishInvalidated(res Resource, reason string) {
	if b == nil {
		return
	}
	PublishInvalidatedTo(b, res, reason)
}

// PublishInvalidatedTo — то же самое для держателей интерфейса.
func PublishInvalidatedTo(pub Publisher, res Resource, reason string) {
	if pub == nil {
		return
	}
	pub.Publish(EventResourceInvalidated, ResourceInvalidatedEvent{
		Resource: res,
		Reason:   reason,
	})
}
