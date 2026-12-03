package subscription

import (
	"time"

	"github.com/hoaxisr/awg-manager/internal/uplink"
)

// MemberInfo is parsed metadata for one selector member, persisted alongside
// the subscription so the UI can display useful info per card without
// re-parsing the raw outbound JSON each time.
type MemberInfo struct {
	Tag       string `json:"tag"`
	Label     string `json:"label,omitempty"` // human-readable name from Clash "name", empty for share-links
	Protocol  string `json:"protocol"`        // "vless" | "trojan" | "shadowsocks" | "hysteria2" | "naive"
	Server    string `json:"server"`          // host
	Port      uint16 `json:"port"`
	SNI       string `json:"sni,omitempty"`
	Transport string `json:"transport,omitempty"` // "tcp" | "ws" | "grpc" | "http" — empty if N/A
	Security  string `json:"security,omitempty"`  // "tls" | "reality" | "" (none/Hy2 always tls)
	// TransportKey is the canonical transport fingerprint (path, Host,
	// service_name, mode). Two endpoints of one server:port:credential:SNI
	// differ only here, and without it a manual add rejects them as duplicates
	// (issue #625). Empty on records written before this field existed —
	// consumers must fall back to the coarse comparison for those.
	TransportKey string `json:"transportKey,omitempty"`
	// RealmID — realm_id узла hysteria2 за реле (приходит только из xray-JSON
	// подписки): Server/Port у таких узлов — адрес реле, общий для всех за ним,
	// и различаются они только этим (F366, F660). Пусто у узлов без реле и у
	// записей до появления поля — для них сравнение грубое, как с TransportKey.
	RealmID string `json:"realmId,omitempty"`
}

// SubscriptionMode picks which sing-box outbound type wraps the
// subscription's members.
//
//   - "selector" (default, back-compat) — manual switch via Clash API.
//   - "urltest"  — sing-box probes each member at URLTestConfig.URL
//     every IntervalSec and routes through the fastest. The Clash API
//     SelectClashProxy still works as a temporary override but auto-test
//     re-evaluates on the next interval.
type SubscriptionMode string

const (
	ModeSelector SubscriptionMode = "selector"
	ModeURLTest  SubscriptionMode = "urltest"
	ModeFallback SubscriptionMode = "fallback"
)

// AutoSelect reports whether sing-box picks the member itself from URL
// tests (urltest, fallback): such a group carries URLTest config and has
// no hand-picked active member.
func (m SubscriptionMode) AutoSelect() bool {
	return m == ModeURLTest || m == ModeFallback
}

// URLTestConfig holds the urltest-specific tuning. All fields have
// safe defaults; an empty struct yields gstatic 60s 50ms.
type URLTestConfig struct {
	URL         string `json:"url"`         // probe URL (default https://www.gstatic.com/generate_204)
	IntervalSec int    `json:"intervalSec"` // probe interval seconds (default 60)
	ToleranceMs int    `json:"toleranceMs"` // RTT tolerance ms (default 50)
}

// DefaultURLTestConfig is what newly-created urltest subscriptions get
// when the caller does not override the fields. Centralised so backend
// and frontend can use the same numbers.
func DefaultURLTestConfig() URLTestConfig {
	return URLTestConfig{
		URL:         "https://www.gstatic.com/generate_204",
		IntervalSec: 60,
		ToleranceMs: 50,
	}
}

// Subscription is the persisted shape of a VPN subscription. A
// subscription is either URL-backed, inline, or file-backed; IsInline
// and IsFile are the canonical predicates.
type Subscription struct {
	ID               string                 `json:"id"`               // uuid
	Label            string                 `json:"label"`            // user-facing
	URL              string                 `json:"url"`              // subscription URL ("" when inline)
	Inline           string                 `json:"inline,omitempty"` // raw paste of share-links / clash YAML / sing-box JSON
	Path             string                 `json:"path,omitempty"`   // absolute path on the router; "" unless file-backed
	Headers          []Header               `json:"headers"`          // custom HTTP headers for fetch (URL-backed only)
	RefreshHours     int                    `json:"refreshHours"`     // 0 = manual only; ignored for inline
	LastFetched      time.Time              `json:"lastFetched"`
	LastError        string                 `json:"lastError,omitempty"`
	SelectorTag      string                 `json:"selectorTag"`                // "sub-<id-short>"
	InboundTag       string                 `json:"inboundTag"`                 // "sub-<id-short>-in"
	ListenPort       uint16                 `json:"listenPort"`                 // localhost port for the mixed inbound
	ProxyIndex       int                    `json:"proxyIndex"`                 // NDMS ProxyN index, -1 if not yet allocated
	MemberTags       []string               `json:"memberTags"`                 // every member outbound tag (kept for back-compat)
	Members          []MemberInfo           `json:"members,omitempty"`          // per-member parsed metadata
	OrphanTags       []string               `json:"orphanTags"`                 // tags missing on last refresh
	RejectedMembers  []RejectedMember       `json:"rejectedMembers,omitempty"`  // parsed but not in sing-box / invalid
	InfoItems        []SubscriptionInfoItem `json:"infoItems,omitempty"`        // provider banners (max 4)
	DismissedInfoIDs []string               `json:"dismissedInfoIds,omitempty"` // hidden on refresh (user removed from UI)
	ActiveMember     string                 `json:"activeMember,omitempty"`     // currently-active selector member tag
	ExcludedTags     []string               `json:"excludedTags,omitempty"`     // полные стабильные теги, исключённые пользователем (источник правды)
	ExcludedMembers  []MemberInfo           `json:"excludedMembers,omitempty"`  // display-метаданные исключённых (обновляются при refresh)
	FilterInclude    string                 `json:"filterInclude,omitempty"`    // regex (Go RE2): оставить только серверы с совпадающим именем; "" = без фильтра
	FilterExclude    string                 `json:"filterExclude,omitempty"`    // regex (Go RE2): скрыть серверы с совпадающим именем; "" = без фильтра
	FilteredMembers  []MemberInfo           `json:"filteredMembers,omitempty"`  // display-метаданные скрытых фильтром (перестраиваются при refresh)
	Enabled          bool                   `json:"enabled"`
	Mode             SubscriptionMode       `json:"mode,omitempty"`    // "" treated as ModeSelector for back-compat
	URLTest          *URLTestConfig         `json:"urlTest,omitempty"` // populated when Mode == ModeURLTest
	// BindInterface — kernel iface for dialing all member outbounds (modem/WAN/Wi‑Fi).
	BindInterface string `json:"bindInterface,omitempty"`
	// Detour — upstream outbound tag inside sing-box (AWG / tunnel / another subscription).
	// Mutually exclusive with BindInterface.
	Detour string `json:"detour,omitempty"`
	// FetchViaEgress — скачивать URL подписки при обновлении через выбранный
	// исходящий интерфейс или каскадный туннель вместо маршрута по умолчанию.
	FetchViaEgress bool `json:"fetchViaEgress,omitempty"`
	// UplinkBinding is a strict AWGM-managed egress snapshot. Every refresh
	// materializes new members with the same WAN and bound endpoint DNS.
	UplinkBinding *uplink.Binding `json:"uplinkBinding,omitempty"`
	// MLKEMOff вырезает X25519MLKEM768 у всех Reality-членов. Форк, как
	// Xray, шлёт её по умолчанию (сервер Xray 26.9.8+ без неё не пускает), но
	// ClientHello ~1,7 КБ на части сетей глушат (#944); против этого есть и
	// маска finalmask fragment.
	MLKEMOff bool `json:"realityMlkemOff,omitempty"`
}

// IsInline reports whether the subscription's content is paste-supplied
// rather than fetched from a remote URL. URL and Inline are mutually
// exclusive at create time and the source type is frozen for the
// lifetime of the subscription (Update rejects switching).
func (s Subscription) IsInline() bool {
	return s.URL == "" && s.Inline != ""
}

// IsFile reports whether the subscription's content is read from a file
// on the router rather than fetched from a remote URL or pasted inline.
func (s Subscription) IsFile() bool {
	return s.URL == "" && s.Inline == "" && s.Path != ""
}

// EffectiveMode returns the subscription's mode with the empty-string
// back-compat shim applied. Stored entries that predate the mode field
// implicitly behave as ModeSelector.
func (s Subscription) EffectiveMode() SubscriptionMode {
	if s.Mode == "" {
		return ModeSelector
	}
	return s.Mode
}

// EffectiveURLTest returns URLTest with defaults filled in. Safe to
// call regardless of Mode — caller should only consume the result when
// EffectiveMode() == ModeURLTest.
func (s Subscription) EffectiveURLTest() URLTestConfig {
	def := DefaultURLTestConfig()
	if s.URLTest == nil {
		return def
	}
	out := *s.URLTest
	if out.URL == "" {
		out.URL = def.URL
	}
	if out.IntervalSec <= 0 {
		out.IntervalSec = def.IntervalSec
	}
	if out.ToleranceMs < 0 {
		out.ToleranceMs = def.ToleranceMs
	}
	return out
}

// Header is a single name:value pair sent on the fetch request.
type Header struct {
	Name  string `json:"name"`
	Value string `json:"value"`
}

// CreateInput is the input to Service.Create. Exactly one of URL, Inline
// or Path must be set; setting several or none is rejected.
type CreateInput struct {
	Label          string
	URL            string
	Inline         string
	Path           string
	Headers        []Header
	RefreshHours   int
	Enabled        bool
	Mode           SubscriptionMode // "" = ModeSelector
	URLTest        *URLTestConfig   // ignored when Mode != ModeURLTest; defaults applied otherwise
	ExcludedKeys   []string         // суффиксы тегов из превью (suffixOf, узкий или расширенный) для исключения на первичном refresh
	FilterInclude  string           // regex-фильтр «включать только» (валидируется в Service.Create)
	FilterExclude  string           // regex-фильтр «исключать» (валидируется в Service.Create)
	BindInterface  string           // egress kernel iface for all members; "" = default route
	Detour         string           // egress outbound tag inside sing-box; mutually exclusive with BindInterface
	FetchViaEgress bool             // скачивать URL подписки через выбранный BindInterface / Detour
	MLKEMOff       bool             // выключить X25519MLKEM768 у Reality-членов
}

// UpdatePatch is partial update; nil pointers mean "leave as-is".
type UpdatePatch struct {
	UplinkBinding  **uplink.Binding // nil leaves unchanged; pointer to nil clears
	ExpectedBind   *string          // compare under the per-subscription mutation lock
	Label          *string
	URL            *string
	Headers        *[]Header
	RefreshHours   *int
	Enabled        *bool
	Mode           *SubscriptionMode
	URLTest        *URLTestConfig // overwrites stored URLTest when non-nil
	FilterInclude  *string        // regex-фильтр «включать только»; "" = снять фильтр
	FilterExclude  *string        // regex-фильтр «исключать»; "" = снять фильтр
	BindInterface  *string        // egress kernel iface; "" clears bind
	Detour         *string        // egress outbound tag; "" clears detour
	FetchViaEgress *bool          // скачивать URL подписки через выбранный выход
	MLKEMOff       *bool          // выключить X25519MLKEM768 у Reality-членов
}

// RefreshResult is the outcome of a single refresh cycle.
type RefreshResult struct {
	When             time.Time `json:"when"`
	Err              error     `json:"-"`
	Added            int       `json:"added"`
	Updated          int       `json:"updated"`
	Orphaned         int       `json:"orphaned"`
	SkippedVmess     int       `json:"skippedVmess"`
	SkippedOther     int       `json:"skippedOther"`
	SkippedDuplicate int       `json:"skippedDuplicate"`
	ParseErrors      []string  `json:"parseErrors,omitempty"`
}
