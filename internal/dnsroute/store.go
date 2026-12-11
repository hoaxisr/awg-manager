package dnsroute

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

// Store manages DNS route domain lists storage.
type Store struct {
	path string
	mu   sync.RWMutex
	data *StoreData
}

// NewStore creates a new DNS route store.
func NewStore(dataDir string) *Store {
	return &Store{
		path: filepath.Join(dataDir, "dns-routes.json"),
	}
}

// Load reads domain lists from disk. Returns defaults if file doesn't exist.
func (s *Store) Load() (*StoreData, error) {
	s.mu.Lock()
	defer s.mu.Unlock()

	raw, err := os.ReadFile(s.path)
	if err != nil {
		if os.IsNotExist(err) {
			s.data = defaultStoreData()
			return s.data, nil
		}
		return nil, fmt.Errorf("read dns-routes file: %w", err)
	}

	var data StoreData
	if err := json.Unmarshal(raw, &data); err != nil {
		return nil, fmt.Errorf("parse dns-routes JSON: %w", err)
	}

	if data.Lists == nil {
		data.Lists = []DomainList{}
	}
	normalizeLists(data.Lists)
	migrateLegacyExcludes(&data)
	migrateRawEditorText(&data)
	discordMigrated := migrateDiscordDNSSubnet(&data)

	s.data = &data
	if discordMigrated {
		// Persist the cleanup so the file itself is cleaned, not just the
		// in-memory cache. Best-effort: on write error the cache is already
		// clean and the next Save() rewrites disk — failing startup over
		// inert-row cleanup would be worse. (Store has no logger.)
		// ponytail: swallow write error here; next real Save() surfaces a
		// persistent disk problem.
		_ = s.writeLocked(&data)
	}
	return s.data, nil
}

// discordDNSSignature — домены, однозначно метящие применённый из пресета
// Discord DNS-список. Совпадение ВСЕХ → это Discord.
var discordDNSSignature = []string{"discord.com", "discordapp.com"}

// ponytail: одноразовый data-specific хардкод. CIDR продублирован в трёх местах
// (форк .srs, defaults.json после регена, эта константа) — расходятся
// независимо. Это закрывает разрыв propagation для уже-применённых DNS-списков
// Discord; следующая правка данных потребует своей такой миграции. Upgrade-path:
// добавить provenance (presetId) в DomainList и общий reconcile catalog→applied,
// тогда эти разовые миграции не нужны.
const discordNewCIDR = "104.29.0.0/16"

// migrateDiscordDNSSubnet дописывает новый CIDR Discord в применённые DNS-списки,
// которые его ещё не содержат. Матч по доменной сигнатуре (provenance к пресету
// нет). Additive: ничего не удаляет. Обновляет Subnets (активно сразу) и
// ManualDomains/ManualText (переживёт ре-сейв редактора). Возвращает true, если
// что-то изменено (caller персистит). Идемпотентно.
func migrateDiscordDNSSubnet(data *StoreData) bool {
	if data == nil {
		return false
	}
	changed := false
	for i := range data.Lists {
		list := &data.Lists[i]
		if isHydraRoute(list.Backend) || !hasDiscordSignature(list) {
			continue
		}
		if !slices.Contains(list.Subnets, discordNewCIDR) && len(list.Subnets) < MaxSubnetsPerList {
			list.Subnets = append(list.Subnets, discordNewCIDR)
			changed = true
		}
		if !slices.Contains(list.ManualDomains, discordNewCIDR) {
			list.ManualDomains = append(list.ManualDomains, discordNewCIDR)
			changed = true
		}
		if list.ManualText != nil && !strings.Contains(*list.ManualText, discordNewCIDR) {
			updated := strings.TrimRight(*list.ManualText, "\n")
			if updated == "" {
				updated = discordNewCIDR
			} else {
				updated += "\n" + discordNewCIDR
			}
			list.ManualText = &updated
			changed = true
		}
	}
	return changed
}

// hasDiscordSignature: домены списка (Domains ∪ ManualDomains ∪ строки ManualText)
// содержат все сигнатурные домены Discord.
func hasDiscordSignature(list *DomainList) bool {
	have := make(map[string]bool, len(list.Domains)+len(list.ManualDomains))
	for _, d := range list.Domains {
		have[d] = true
	}
	for _, d := range list.ManualDomains {
		have[d] = true
	}
	if list.ManualText != nil {
		for _, line := range strings.Split(*list.ManualText, "\n") {
			line = strings.TrimSpace(line)
			if line == "" || strings.HasPrefix(line, "#") {
				continue
			}
			have[line] = true
		}
	}
	for _, sig := range discordDNSSignature {
		if !have[sig] {
			return false
		}
	}
	return true
}

// migrateLegacyExcludes splits any CIDR-shaped entries out of Excludes
// (legacy: Excludes used to be a free-form list and may contain CIDRs)
// and merges them into ExcludeSubnets. In-memory only — written back
// to disk only on the next Save().
func migrateLegacyExcludes(data *StoreData) {
	if data == nil {
		return
	}
	for i := range data.Lists {
		list := &data.Lists[i]
		if len(list.Excludes) == 0 {
			continue
		}
		domains, subnets := splitDomainsAndSubnets(list.Excludes)
		if len(subnets) == 0 {
			continue
		}
		list.Excludes = domains
		// Merge subnets into ExcludeSubnets, dedup union.
		seen := make(map[string]bool, len(list.ExcludeSubnets)+len(subnets))
		merged := make([]string, 0, len(list.ExcludeSubnets)+len(subnets))
		for _, s := range list.ExcludeSubnets {
			if !seen[s] {
				seen[s] = true
				merged = append(merged, s)
			}
		}
		for _, s := range subnets {
			if !seen[s] {
				seen[s] = true
				merged = append(merged, s)
			}
		}
		list.ExcludeSubnets = merged
	}
}

// migrateRawEditorText backfills raw editor text fields for configs created
// before manualText/excludesText existed. In-memory only — written back to disk
// on the next Save(), matching migrateLegacyExcludes behavior.
func migrateRawEditorText(data *StoreData) {
	if data == nil {
		return
	}

	for i := range data.Lists {
		list := &data.Lists[i]

		if isHydraRoute(list.Backend) {
			continue
		}

		if list.ManualText == nil && len(list.ManualDomains) > 0 {
			raw := strings.Join(list.ManualDomains, "\n")
			list.ManualText = &raw
		}

		if list.ExcludesText == nil && (len(list.Excludes) > 0 || len(list.ExcludeSubnets) > 0) {
			lines := make([]string, 0, len(list.Excludes)+len(list.ExcludeSubnets))
			lines = append(lines, list.Excludes...)
			lines = append(lines, list.ExcludeSubnets...)
			raw := strings.Join(lines, "\n")
			list.ExcludesText = &raw
		}
	}
}

// writeLocked marshals and atomically writes data, updating the cache.
// Caller MUST already hold s.mu.
func (s *Store) writeLocked(data *StoreData) error {
	raw, err := json.MarshalIndent(data, "", "  ")
	if err != nil {
		return fmt.Errorf("marshal dns-routes: %w", err)
	}
	if err := storage.AtomicWrite(s.path, raw); err != nil {
		return fmt.Errorf("write dns-routes file: %w", err)
	}
	s.data = data
	return nil
}

// Save writes domain list data to disk atomically.
func (s *Store) Save(data *StoreData) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.writeLocked(data)
}

// GetCached returns cached data with read lock. Returns nil if not loaded yet.
func (s *Store) GetCached() *StoreData {
	s.mu.RLock()
	defer s.mu.RUnlock()
	return s.data
}

// Draft возвращает копию кэша для правки: мутатор меняет её и отдаёт в
// Save, а кэш заменяется только успешной записью (writeLocked). Правка
// живого кэша при отказе записи оставалась в нём, и её довозили до роутера
// следующая сверка и до диска следующий успешный Save (F695). Nil, если
// store не загружен.
//
// Глубина — ровно то, что пути правки пакета пишут на месте:
//   - Lists — свой массив: присваивание Lists[i] и полей элемента
//     (Update, SetEnabled, OnTunnelDelete, refreshSubscriptions), сдвиг
//     append(Lists[:i], Lists[i+1:]...) в Delete, append в Create/CreateBatch;
//   - Subscriptions каждого списка — refreshSubscriptions пишет поля
//     Subscriptions[j] через указатель;
//   - Routes каждого списка — Update без присланных маршрутов берёт срез
//     записи, и resolveRouteInterfaces пишет в него Interface на месте.
//
// Остальные срезы и указатели элемента (Domains, Excludes, ManualText, …)
// общие с кэшем: пути правки их только читают или заменяют присваиванием
// поля. Путь, пишущий внутрь такого среза на месте, обязан углубить копию.
// Полная копия (DomainList.clone) не нужна: списки доменов бывают в тысячи
// строк, а роутеры — MIPS с малой памятью.
func (s *Store) Draft() *StoreData {
	s.mu.RLock()
	defer s.mu.RUnlock()
	if s.data == nil {
		return nil
	}
	d := *s.data
	d.Lists = slices.Clone(d.Lists)
	for i := range d.Lists {
		d.Lists[i].Subscriptions = slices.Clone(d.Lists[i].Subscriptions)
		d.Lists[i].Routes = slices.Clone(d.Lists[i].Routes)
	}
	return &d
}

// defaultStoreData returns empty store data with initialized collections.
func defaultStoreData() *StoreData {
	return &StoreData{
		Lists: []DomainList{},
	}
}

// EmptyStoreData returns empty store data for cleanup (reconcile will remove all AWG_* objects).
func EmptyStoreData() *StoreData {
	return defaultStoreData()
}

// normalizeLists ensures no nil slices in DomainList fields (Go nil → JSON null → JS crash).
func normalizeLists(lists []DomainList) {
	for i := range lists {
		if lists[i].Domains == nil {
			lists[i].Domains = []string{}
		}
		if lists[i].ManualDomains == nil {
			lists[i].ManualDomains = []string{}
		}
		if lists[i].Routes == nil {
			lists[i].Routes = []RouteTarget{}
		}
	}
}
