// Package deviceproxy owns the user-facing proxy server running on top
// of sing-box. A single mixed inbound accepts LAN-side client
// connections; a selector outbound routes them through one of the
// tunnels (sing-box outbounds by tag, AWG tunnels via direct+bind_interface)
// or directly out WAN. See docs/superpowers/specs/2026-04-24-device-proxy-design.md.
package deviceproxy

// GeneralRulesOutbound is the sentinel value for Config.SelectedOutbound /
// Instance.SelectedOutbound meaning the device-proxy inbound has no dedicated
// selector: its traffic falls through to the general sing-box routing rules
// (20-router.json + route.final).
const GeneralRulesOutbound = "__rules__"

func isGeneralRulesOutbound(tag string) bool {
	return tag == GeneralRulesOutbound
}

// Config is the single persisted record describing the user-facing
// proxy server. Exactly one Config exists per router; a nil/missing
// storage file is treated as a disabled zero-value Config.
type Config struct {
	Enabled          bool     `json:"enabled"`
	ListenAll        bool     `json:"listenAll"`       // true → bind 0.0.0.0
	ListenInterface  string   `json:"listenInterface"` // NDMS interface id when ListenAll=false, e.g. "Bridge0"
	Port             int      `json:"port"`
	Auth             AuthSpec `json:"auth"`
	SelectedOutbound string   `json:"selectedOutbound"` // sing-box tag of the active member
}

// AuthSpec captures the optional username/password gate on the inbound.
type AuthSpec struct {
	Enabled  bool   `json:"enabled"`
	Username string `json:"username"`
	Password string `json:"password"`
}

// Instance represents one logical proxy instance with independent proxy settings.
type Instance struct {
	ID               string   `json:"id"`
	Name             string   `json:"name"`
	Enabled          bool     `json:"enabled"`
	ListenAll        bool     `json:"listenAll"`
	ListenInterface  string   `json:"listenInterface"`
	Port             int      `json:"port"`
	Auth             AuthSpec `json:"auth"`
	SelectedOutbound string   `json:"selectedOutbound"`
	// MissingOutbound — имя пропавшего выхода, из-за которого прокси выключен
	// (SelectedOutbound при этом пуст). Уходит, когда выбран новый выход.
	MissingOutbound string `json:"missingOutbound,omitempty"`
}

// Snapshot holds the current set of proxy instances.
type Snapshot struct {
	Instances []Instance `json:"instances"`
}

// defaultInstance returns a default proxy instance populated from defaultConfig.
func defaultInstance() Instance {
	cfg := defaultConfig()
	return Instance{
		ID:               "default",
		Name:             "Прокси",
		Enabled:          cfg.Enabled,
		ListenAll:        cfg.ListenAll,
		ListenInterface:  cfg.ListenInterface,
		Port:             cfg.Port,
		Auth:             cfg.Auth,
		SelectedOutbound: cfg.SelectedOutbound,
	}
}

// instanceToConfig converts an Instance to a legacy Config structure.
func instanceToConfig(in Instance) Config {
	return Config{
		Enabled:          in.Enabled,
		ListenAll:        in.ListenAll,
		ListenInterface:  in.ListenInterface,
		Port:             in.Port,
		Auth:             in.Auth,
		SelectedOutbound: in.SelectedOutbound,
	}
}

// configToDefaultInstance converts a Config into the default-named Instance.
func configToDefaultInstance(cfg Config) Instance {
	return Instance{
		ID:               "default",
		Name:             "Прокси",
		Enabled:          cfg.Enabled,
		ListenAll:        cfg.ListenAll,
		ListenInterface:  cfg.ListenInterface,
		Port:             cfg.Port,
		Auth:             cfg.Auth,
		SelectedOutbound: cfg.SelectedOutbound,
	}
}

// defaultConfig is used when deviceproxy.json does not exist yet.
// Port 1099 is chosen to sit above the tunnel-inbound range (1080+slot)
// used by singbox/config.go so a fresh install doesn't trip the
// port-conflict validator.
func defaultConfig() Config {
	return Config{
		Enabled:   false,
		ListenAll: true,
		Port:      1099,
	}
}
