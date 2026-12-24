package tgwebproxy

import (
	"bytes"
	"context"
	"crypto/hmac"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/sys/iproute2"
	"github.com/hoaxisr/awg-manager/internal/sys/osdetect"
	tproxyconfig "github.com/hoaxisr/awg-manager/internal/tgwebproxy/tproxy/config"
)

var (
	ErrRecoveryRequired = errors.New("recovery_required: service requires manual or successful recovery before mutating configuration")
	ErrUserNotFound     = errors.New("telegram user not found")
	// ErrRevealRateLimited is returned when the caller's allow hook rejects a reveal.
	ErrRevealRateLimited = errors.New("reveal rate limited")
)

type EgressValidator func(device string) error
type TproxyValidator func(stagingDir string) error

type Service struct {
	mu                   sync.Mutex
	dataDir              string
	config               Config
	tc                   *TransactionCoordinator
	workers              *WorkerSupervisor
	mux                  *Mux
	legacyTimer          *time.Timer
	onReload             func()
	directWANFirewall    func(port int, enabled bool) error
	directWANErr         error
	directWANNoChain     int // повторы подряд без цепочки _NDM_IP_PUBLIC
	appLog               *logging.ScopedLogger
	workerLog            *logging.ScopedLogger
	egressValidator      EgressValidator
	tproxyValidator      TproxyValidator
	runtimeDCProbe       func(device string) bool
	recoveryRequired     bool
	lastStartupError     string
	upstreamMu           sync.RWMutex
	cachedUpstreamStatus string
	lastUpstreamCheck    time.Time
	randReader           io.Reader
	csrfSecret           []byte
	closeOnce            sync.Once
	healthWg             sync.WaitGroup
	healthStarted        bool
	isClosed             bool
	stopCh               chan struct{}
}

func New(dataDir string, onReload func()) *Service {
	tproxyBaseDir := filepath.Join(dataDir, "tproxy")

	workers := NewDefaultWorkerSupervisor(tproxyBaseDir)
	tc := NewTransactionCoordinator(tproxyBaseDir)

	s := &Service{
		dataDir:              dataDir,
		tc:                   tc,
		workers:              workers,
		mux:                  NewMux(),
		onReload:             onReload,
		directWANFirewall:    SyncDirectWANFirewall,
		egressValidator:      DefaultEgressValidator,
		tproxyValidator:      defaultTproxyValidator,
		runtimeDCProbe:       defaultRuntimeDCProbe,
		cachedUpstreamStatus: "ok",
		randReader:           rand.Reader,
		stopCh:               make(chan struct{}),
	}

	// 1. CRITICAL: Startup crash reconciliation MUST run BEFORE loading or mutating config
	if err := s.tc.StartupReconcile(s.workers); err != nil {
		s.recoveryRequired = true
		s.lastStartupError = fmt.Sprintf("startup reconcile failed: %v", err)
		if s.workers != nil {
			_ = s.workers.RestoreWorkerStates(map[string]WorkerProcessState{})
		}
		return s
	}

	// 2. Ensure crypto keys exist and have valid size
	if err := s.ensureTokenKey(); err != nil {
		s.recoveryRequired = true
		s.lastStartupError = fmt.Sprintf("ensure token key failed: %v", err)
		return s
	}
	if err := s.ensureCSRFKey(); err != nil {
		s.recoveryRequired = true
		s.lastStartupError = fmt.Sprintf("ensure csrf key failed: %v", err)
		return s
	}

	// 3. Load and migrate config
	if err := s.loadAndMigrateConfig(); err != nil {
		s.recoveryRequired = true
		s.lastStartupError = fmt.Sprintf("load/migrate config failed: %v", err)
		return s
	}

	// 4. Background routines only start if healthy
	s.mu.Lock()
	s.scheduleLegacyExpiryLocked()
	s.startHealthWorkerLocked()
	s.mu.Unlock()

	if s.config.Enabled && s.config.IsWebEnabled() && s.mux != nil {
		_ = s.mux.StartWithSecrets(s.config.ListenPort, s.config.GetEndpoints(), s.config.ActiveSecrets())
	}

	return s
}

func (s *Service) cfgPath() string {
	return filepath.Join(s.tproxyDir(), "tgwebproxy-settings.json")
}

func (s *Service) tproxyDir() string {
	return filepath.Join(s.dataDir, "tproxy")
}

var renameKeyFile = os.Rename

func loadOrCreateKeyFile(keyPath string, expectedSize int, randReader io.Reader) ([]byte, error) {
	dir := filepath.Dir(keyPath)

	// Validate directory: strictly reject symlinks and non-directories
	dirFi, err := os.Lstat(dir)
	if err == nil {
		if dirFi.Mode()&os.ModeSymlink != 0 {
			return nil, fmt.Errorf("key directory %s is a symlink: not allowed", dir)
		}
		if !dirFi.IsDir() {
			return nil, fmt.Errorf("key directory %s is not a directory", dir)
		}
	} else if os.IsNotExist(err) {
		if err := os.MkdirAll(dir, 0700); err != nil {
			return nil, fmt.Errorf("mkdir key dir: %w", err)
		}
		dirFi, err = os.Lstat(dir)
		if err != nil {
			return nil, fmt.Errorf("stat key dir: %w", err)
		}
		if dirFi.Mode()&os.ModeSymlink != 0 {
			return nil, fmt.Errorf("key directory %s is a symlink: not allowed", dir)
		}
		if !dirFi.IsDir() {
			return nil, fmt.Errorf("key directory %s is not a directory", dir)
		}
	} else {
		return nil, fmt.Errorf("stat key dir: %w", err)
	}
	if dirF, err := os.Open(dir); err == nil {
		_ = dirF.Chmod(0700)
		dirF.Close()
	}

	// Attempt to open existing file without following symlinks
	f, err := openFileNoFollow(keyPath, os.O_RDONLY, 0)
	if err == nil {
		fi, statErr := f.Stat()
		if statErr != nil {
			f.Close()
			return nil, fmt.Errorf("stat key file: %w", statErr)
		}
		if !fi.Mode().IsRegular() {
			f.Close()
			return nil, fmt.Errorf("key file %s is not a regular file (mode=%v)", keyPath, fi.Mode())
		}
		if fi.Size() == int64(expectedSize) {
			// Enforce 0600 on the verified open descriptor directly, preventing TOCTOU
			if chmodErr := f.Chmod(0600); chmodErr != nil {
				f.Close()
				return nil, fmt.Errorf("chmod key file: %w", chmodErr)
			}
			key := make([]byte, expectedSize)
			if _, readErr := io.ReadFull(f, key); readErr != nil {
				f.Close()
				return nil, fmt.Errorf("read key file: %w", readErr)
			}
			f.Close()
			return key, nil
		}
		// File exists but size is corrupt: close descriptor before replacing
		f.Close()
	} else if !os.IsNotExist(err) {
		return nil, fmt.Errorf("open key file: %w", err)
	}

	// 1. Generate new random key in memory first. If RNG fails, existing file is untouched.
	key := make([]byte, expectedSize)
	reader := randReader
	if reader == nil {
		reader = rand.Reader
	}
	if _, err := io.ReadFull(reader, key); err != nil {
		return nil, fmt.Errorf("read random bytes: %w", err)
	}

	// 2. Create temp file with unpredictable name and O_EXCL permissions (0600)
	tmpFile, err := os.CreateTemp(dir, ".key.tmp.*")
	if err != nil {
		return nil, fmt.Errorf("create tmp key file: %w", err)
	}
	tmpPath := tmpFile.Name()

	if _, err := tmpFile.Write(key); err != nil {
		tmpFile.Close()
		_ = os.Remove(tmpPath)
		return nil, fmt.Errorf("write tmp key file: %w", err)
	}
	if err := tmpFile.Sync(); err != nil {
		tmpFile.Close()
		_ = os.Remove(tmpPath)
		return nil, fmt.Errorf("sync tmp key file: %w", err)
	}
	if err := tmpFile.Close(); err != nil {
		_ = os.Remove(tmpPath)
		return nil, fmt.Errorf("close tmp key file: %w", err)
	}

	// 3. If target file already exists (corrupt size), backup with timestamp before replacing.
	// If backup fails, abort immediately: delete temp key and leave original file untouched!
	corruptPath := fmt.Sprintf("%s.corrupt.%d", keyPath, time.Now().UnixNano())
	backedUp := false
	if _, err := os.Lstat(keyPath); err == nil {
		if err := renameKeyFile(keyPath, corruptPath); err != nil {
			_ = os.Remove(tmpPath)
			return nil, fmt.Errorf("backup corrupt key: %w", err)
		}
		backedUp = true
	}

	if err := renameKeyFile(tmpPath, keyPath); err != nil {
		_ = os.Remove(tmpPath)
		if backedUp {
			_ = renameKeyFile(corruptPath, keyPath)
		}
		return nil, fmt.Errorf("atomic replace key file: %w", err)
	}

	if d, err := os.Open(dir); err == nil {
		_ = d.Sync()
		d.Close()
	}

	return key, nil
}

func (s *Service) ensureTokenKey() error {
	dir := s.tproxyDir()
	keyPath := filepath.Join(dir, "token.key")
	_, err := loadOrCreateKeyFile(keyPath, 32, s.randReader)
	return err
}

func (s *Service) ensureCSRFKey() error {
	dir := s.tproxyDir()
	keyPath := filepath.Join(dir, "csrf.key")
	key, err := loadOrCreateKeyFile(keyPath, 32, s.randReader)
	if err != nil {
		return err
	}
	s.csrfSecret = key
	return nil
}

func (s *Service) GetCSRFSecret() []byte {
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.csrfSecret) != 32 {
		_ = s.ensureCSRFKey()
	}
	if len(s.csrfSecret) != 32 {
		return nil
	}
	return append([]byte(nil), s.csrfSecret...)
}

func (s *Service) loadAndMigrateConfig() error {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.loadAndMigrateConfigLocked()
}

func (s *Service) loadAndMigrateConfigLocked() error {
	defSecret, err := randomHexSecret(s.randReader)
	if err != nil {
		return fmt.Errorf("generate default secret: %w", err)
	}

	defCfg := Config{
		SchemaVersion:  CurrentSchemaVersion,
		Enabled:        false,
		Scenario:       ScenarioDual,
		ListenPort:     DefaultListenPort,
		AdminPort:      DefaultAdminPort,
		PublicHostname: DefaultPublicHostname,
		DirectHost:     DefaultDirectHost,
		DirectPort:     DefaultDirectPort,
		Secret:         defSecret,
		Backend:        DefaultBackend,
		CarrierMode:    DefaultCarrierMode,
		UpstreamDevice: DefaultUpstreamDevice,
		TlsDomain:      DefaultTlsDomain,
	}

	cfgPath := s.cfgPath()
	data, err := os.ReadFile(cfgPath)
	if err != nil {
		if os.IsNotExist(err) {
			s.config = defCfg
			return s.saveSettingsFileLocked(defCfg)
		}
		return fmt.Errorf("read config file: %w", err)
	}

	needsMigration := false

	var loaded Config
	if err := json.Unmarshal(data, &loaded); err != nil {
		return fmt.Errorf("decode full config json: %w", err)
	}

	if loaded.Scenario == "" {
		loaded.Scenario = ScenarioDual
		needsMigration = true
	}

	// An explicitly selected carrier is part of the live compatibility contract
	// with the deployed CDN.  In particular, GET is still used by providers
	// that do not pass WebSocket upgrades.  Only fill an absent value; never
	// silently replace a persisted carrier during a schema migration.
	if loaded.CarrierMode == "" {
		loaded.CarrierMode = DefaultCarrierMode
		needsMigration = true
	}

	if replaceFileHTTPSMode(&loaded) {
		needsMigration = true
	}

	// Migrate endpoints: ensure CDN endpoints (e.g. edge, cdn, selcdn) are marked as is_cdn: true
	// and sanitize any endpoint port collisions (especially legacy 8087 which collides with entware-server)
	for i := range loaded.Endpoints {
		hostLower := strings.ToLower(loaded.Endpoints[i].Hostname)
		idLower := strings.ToLower(loaded.Endpoints[i].ID)
		if !loaded.Endpoints[i].IsCDN {
			epPreset := loaded.Endpoints[i].Preset
			if epPreset == "" {
				epPreset = loaded.NetworkPreset
			}
			epCarrier := loaded.Endpoints[i].CarrierMode
			if epCarrier == "" {
				epCarrier = loaded.CarrierMode
			}
			isDirectCarrier := epPreset == PresetKeenDNS || epPreset == PresetStaticIP ||
				(epPreset == "" && isWebSocketCarrier(epCarrier))
			if idLower == "edge" || strings.Contains(hostLower, "edge.") ||
				strings.Contains(hostLower, "cdn.") || strings.Contains(hostLower, "selcdn") ||
				(!isDirectCarrier && len(loaded.Endpoints) == 1 && (loaded.Scenario == ScenarioCDNHTTP || loaded.Scenario == ScenarioDual)) {
				loaded.Endpoints[i].IsCDN = true
				needsMigration = true
			}
		}
		if i > 0 && normalizeEndpointPorts(&loaded.Endpoints[i], i) {
			needsMigration = true
		}
	}

	if needsMigration {
		migrated := loaded
		if migrated.Scenario == "" {
			migrated.Scenario = ScenarioDual
		}
		if migrated.Backend == "" || migrated.Backend == "127.0.0.1:8443" {
			migrated.Backend = DefaultBackend
		}
		if migrated.CarrierMode == "" {
			migrated.CarrierMode = DefaultCarrierMode
		}
		if migrated.UpstreamDevice == "" {
			migrated.UpstreamDevice = DefaultUpstreamDevice
		}
		if migrated.TlsDomain == "" {
			migrated.TlsDomain = DefaultTlsDomain
		}
		if migrated.DirectHost == "" {
			migrated.DirectHost = DefaultDirectHost
		}
		if migrated.DirectPort <= 0 {
			migrated.DirectPort = DefaultDirectPort
		}
		if migrated.ListenPort <= 0 {
			migrated.ListenPort = DefaultListenPort
		}
		if migrated.AdminPort <= 0 {
			migrated.AdminPort = DefaultAdminPort
		}
		if migrated.Secret == "" {
			for _, u := range migrated.Users {
				if strings.TrimSpace(u.Secret) != "" {
					migrated.Secret = u.Secret
					break
				}
			}
		}
		migrated.SchemaVersion = CurrentSchemaVersion
		s.config = migrated

		if err := s.saveSettingsFileLocked(migrated); err != nil {
			return fmt.Errorf("save migrated settings: %w", err)
		}
		return nil
	}

	s.config = loaded
	return nil
}

// replaceFileHTTPSMode переводит записи удалённого режима file-https-v1 на
// обычный: пресет выводится заново (режим был только для CDN), транспорт
// берётся от него.
func replaceFileHTTPSMode(cfg *Config) bool {
	replace := func(host string, isCDN *bool, preset, carrier *string) bool {
		oldPreset := strings.EqualFold(strings.TrimSpace(*preset), "cdn_file_https")
		oldCarrier := strings.EqualFold(strings.TrimSpace(*carrier), "file-https-v1")
		if !oldPreset && !oldCarrier {
			return false
		}
		if oldPreset || *preset == "" {
			*isCDN = true
		}
		*preset = InferEndpointPreset(WebProxyEndpoint{Hostname: host, IsCDN: *isCDN, Preset: *preset}, *cfg)
		if spec, ok := ResolvePresetSpec(*preset); ok && oldCarrier {
			*carrier = spec.CarrierMode
		}
		return true
	}

	var primaryCDN bool
	changed := replace(cfg.PublicHostname, &primaryCDN, &cfg.NetworkPreset, &cfg.CarrierMode)
	for i := range cfg.Endpoints {
		ep := &cfg.Endpoints[i]
		if replace(ep.Hostname, &ep.IsCDN, &ep.Preset, &ep.CarrierMode) {
			changed = true
		}
	}
	return changed
}

func (s *Service) saveSettingsFileLocked(cfg Config) error {
	_ = os.MkdirAll(s.tproxyDir(), 0700)
	_ = os.Chmod(s.tproxyDir(), 0700)
	data, err := json.MarshalIndent(cfg, "", "  ")
	if err != nil {
		return err
	}
	return os.WriteFile(s.cfgPath(), data, 0600)
}

func randomHexSecret(r io.Reader) (string, error) {
	if r == nil {
		r = rand.Reader
	}
	b := make([]byte, 16)
	if _, err := io.ReadFull(r, b); err != nil {
		return "", fmt.Errorf("crypto rand read secret: %w", err)
	}
	return hex.EncodeToString(b), nil
}

func generateTxID(r io.Reader) (string, error) {
	if r == nil {
		r = rand.Reader
	}
	b := make([]byte, 8)
	if _, err := io.ReadFull(r, b); err != nil {
		return "", fmt.Errorf("crypto rand read txid: %w", err)
	}
	return fmt.Sprintf("tx_%d_%s", time.Now().Unix(), hex.EncodeToString(b)), nil
}

// GetInternalConfig — копия конфига: мастер правит полученное на месте
// (Endpoints[0] и т.д.), и общий срез портил живой конфиг даже при отказе плана.
func (s *Service) GetInternalConfig() Config {
	s.mu.Lock()
	defer s.mu.Unlock()
	cfg := s.config
	cfg.Endpoints = slices.Clone(cfg.Endpoints)
	cfg.Users = slices.Clone(cfg.Users)
	cfg.Upstreams = cloneUpstreams(cfg.Upstreams)
	return cfg
}

func (s *Service) GetConfig() PublicConfig {
	s.mu.Lock()
	cfg := s.config
	s.mu.Unlock()

	return PublicConfig{
		SchemaVersion:      cfg.SchemaVersion,
		Enabled:            cfg.Enabled,
		Scenario:           cfg.Scenario,
		NetworkPreset:      cfg.NetworkPreset,
		ListenPort:         cfg.ListenPort,
		AdminPort:          cfg.AdminPort,
		PublicHostname:     cfg.PublicHostname,
		DirectHost:         cfg.DirectHost,
		DirectPort:         cfg.DirectPort,
		SecretMasked:       maskSecret(cfg.Secret),
		Backend:            cfg.Backend,
		CarrierMode:        cfg.CarrierMode,
		UpstreamDevice:     cfg.UpstreamDevice,
		Upstreams:          publicUpstreams(cfg.Upstreams),
		TlsDomain:          cfg.TlsDomain,
		LegacyActive:       cfg.LegacySecret != "",
		LegacyExpiresAt:    cfg.LegacyExpiresAt,
		LegacySecretMasked: maskSecret(cfg.LegacySecret),
		Endpoints:          cfg.GetEndpoints(),
		Users:              cfg.GetPublicUsers(),
	}
}

func validateUpstreamsWithEgress(upstreams []UpstreamSpec, validator EgressValidator) error {
	if err := ValidateUpstreams(upstreams); err != nil {
		return err
	}
	if validator == nil || len(upstreams) == 0 {
		return nil
	}
	validCount := 0
	var lastErr error
	for _, u := range upstreams {
		if !u.Enabled {
			continue
		}
		if u.Type == UpstreamTypeDirect && u.Device != "" && u.Device != "direct" {
			if err := validator(u.Device); err != nil {
				lastErr = err
				continue
			}
		}
		validCount++
	}
	if validCount == 0 && lastErr != nil {
		return fmt.Errorf("egress validation failed: %w", lastErr)
	}
	return nil
}

// needsEgressCheck: доступность выхода важна при включении и при его смене.
// Остановить прокси и отозвать доступ упавший выход не мешает.
func needsEgressCheck(old, next Config) bool {
	return (next.Enabled && !old.Enabled) ||
		!reflect.DeepEqual(old.EffectiveUpstreams(), next.EffectiveUpstreams())
}

func (s *Service) applyConfigLocked(newCfg Config) error {
	return s.applyLocked(newCfg, false)
}

// applyUserEditLocked — правка пользователей и секретов. Применяется к движкам,
// которые работают; не поднявшийся слушатель её не отменяет: доступ отозван,
// раз сохранён.
func (s *Service) applyUserEditLocked(newCfg Config) error {
	return s.applyLocked(newCfg, true)
}

func (s *Service) applyLocked(newCfg Config, userEdit bool) error {
	if s.recoveryRequired {
		return ErrRecoveryRequired
	}

	// 1. Pre-apply Egress & port/upstream validation
	var checkEgress EgressValidator
	if needsEgressCheck(s.config, newCfg) {
		checkEgress = s.egressValidator
	}
	if len(newCfg.Upstreams) > 0 {
		newCfg.Upstreams = NormalizeUpstreams(newCfg.Upstreams)
		if err := validateUpstreamsWithEgress(newCfg.Upstreams, checkEgress); err != nil {
			return ConfigError{err}
		}
		newCfg.UpstreamDevice = newCfg.PrimaryUpstreamDevice()
	} else if checkEgress != nil && newCfg.UpstreamDevice != "" {
		if err := checkEgress(newCfg.UpstreamDevice); err != nil {
			return ConfigError{fmt.Errorf("egress validation failed: %w", err)}
		}
	}
	if err := ValidatePortsAndUpstreams(newCfg); err != nil {
		return ConfigError{err}
	}

	// 2. Generate 5 files payloads
	settingsBytes, err := json.MarshalIndent(newCfg, "", "  ")
	if err != nil {
		return fmt.Errorf("marshal settings: %w", err)
	}

	files := []FilePayload{{TargetPath: s.cfgPath(), Content: settingsBytes, Mode: 0600}}
	tokenKeyPath := filepath.Join(s.tproxyDir(), "token.key")
	primaryExternal := newCfg.primaryIsExternal()
	if !primaryExternal {
		profilesJSON, err := GenerateProfilesJSON(newCfg)
		if err != nil {
			return fmt.Errorf("generate profiles: %w", err)
		}
		profilesPath := filepath.Join(s.tproxyDir(), "profiles.json")
		configJSON, err := GenerateTproxyConfigJSON(newCfg, profilesPath, tokenKeyPath)
		if err != nil {
			return fmt.Errorf("generate config.json: %w", err)
		}
		files = append(files,
			FilePayload{TargetPath: profilesPath, Content: profilesJSON, Mode: 0600},
			FilePayload{TargetPath: filepath.Join(s.tproxyDir(), "config.json"), Content: configJSON, Mode: 0600},
		)
	}

	endpoints := newCfg.GetEndpoints()
	for i, ep := range endpoints {
		if i == 0 || ep.ExternalBackend {
			continue
		}
		epProfilesFileName := fmt.Sprintf("profiles_%s.json", ep.ID)
		epProfilesPath := filepath.Join(s.tproxyDir(), epProfilesFileName)
		epProfilesJSON, err := GenerateEndpointProfilesJSON(ep, newCfg)
		if err != nil {
			return fmt.Errorf("generate endpoint profiles for %s: %w", ep.Hostname, err)
		}
		files = append(files, FilePayload{
			TargetPath: epProfilesPath,
			Content:    epProfilesJSON,
			Mode:       0600,
		})

		epConfigJSON, err := GenerateEndpointTproxyConfigJSON(ep, newCfg.CoverUpstream, epProfilesPath, tokenKeyPath)
		if err != nil {
			return fmt.Errorf("generate endpoint config for %s: %w", ep.Hostname, err)
		}
		epFileName := fmt.Sprintf("config_%s.json", ep.ID)
		files = append(files, FilePayload{
			TargetPath: filepath.Join(s.tproxyDir(), epFileName),
			Content:    epConfigJSON,
			Mode:       0600,
		})
	}

	txID, err := generateTxID(s.randReader)
	if err != nil {
		return fmt.Errorf("generate txid: %w", err)
	}
	var validator TproxyValidator
	if newCfg.Enabled && newCfg.IsWebEnabled() && !primaryExternal {
		validator = s.tproxyValidator
	}

	tproxyChanged := hasTproxyFileChanges(s.tproxyDir(), files)
	tproxyWasRunning := false
	if s.workers != nil {
		tproxyWasRunning = s.workers.GetWorkerState(workerTproxy).Running
	}
	prevCfg := s.config
	muxWasRunning := s.mux != nil && s.mux.IsRunning()

	txHook := &serviceTxHook{
		svc:              s,
		endpoints:        endpoints,
		tproxyChanged:    tproxyChanged,
		tproxyWasRunning: tproxyWasRunning,
		prevCfg:          prevCfg,
		muxWasRunning:    muxWasRunning,
		userEdit:         userEdit,
	}

	if err := s.tc.ExecuteTransaction(txID, files, txHook, newCfg, validator); err != nil {
		// Files and workers may no longer match s.config: only recovery from here.
		if errors.Is(err, ErrRollbackFailed) || errors.Is(err, ErrJournalPending) {
			s.recoveryRequired = true
			s.lastStartupError = fmt.Sprintf("transaction failed: %v", err)
		}
		return err
	}

	// Clean up obsolete config*.json and profiles*.json
	activeFiles := map[string]bool{
		"config.json":   !primaryExternal,
		"profiles.json": !primaryExternal,
	}
	for i, ep := range endpoints {
		if i > 0 && !ep.ExternalBackend {
			activeFiles[fmt.Sprintf("config_%s.json", ep.ID)] = true
			activeFiles[fmt.Sprintf("profiles_%s.json", ep.ID)] = true
		}
	}
	for _, pattern := range []string{"config*.json", "profiles*.json"} {
		if matches, err := filepath.Glob(filepath.Join(s.tproxyDir(), pattern)); err == nil {
			for _, m := range matches {
				if !activeFiles[filepath.Base(m)] {
					_ = os.Remove(m)
				}
			}
		}
	}

	s.config = newCfg
	s.scheduleLegacyExpiryLocked()
	go tuneRuntimeNetworkUpstreams(newCfg.EnabledUpstreams())
	go s.checkUpstreamHealth()
	return nil
}

// RetryRecovery — недеструктивный выход из восстановления: та же сверка
// журнала, что на старте (StartupReconcile: откат по бэкапам, проверка хешей),
// затем ключи и конфиг с диска и запуск воркеров, как при старте демона. Не
// помогла — восстановление остаётся с причиной, файлы и бэкапы не трогаются.
func (s *Service) RetryRecovery() error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if !s.recoveryRequired {
		return nil
	}
	fail := func(stage string, err error) error {
		s.lastStartupError = fmt.Sprintf("retry recovery: %s failed: %v", stage, err)
		return fmt.Errorf("%w: %s: %v", ErrRecoveryRequired, stage, err)
	}
	// Без хука: сверка воркеров не трогает. Не помогла — работающие остаются
	// (ruling T7); помогла — их приводит к конфигу запуск ниже.
	if err := s.tc.StartupReconcile(nil); err != nil {
		return fail("reconcile", err)
	}
	if err := s.ensureTokenKey(); err != nil {
		return fail("ensure token key", err)
	}
	if err := s.ensureCSRFKey(); err != nil {
		return fail("ensure csrf key", err)
	}
	if err := s.loadAndMigrateConfigLocked(); err != nil {
		return fail("load/migrate config", err)
	}
	s.recoveryRequired = false
	s.lastStartupError = ""
	s.scheduleLegacyExpiryLocked()
	s.startHealthWorkerLocked()
	if !s.config.Enabled && s.workers != nil {
		// startConfiguredLocked выключенный конфиг не трогает, а воркеры могли
		// остаться от неудавшейся транзакции.
		if err := s.workers.ApplyWorkers(s.config); err != nil {
			s.notifyReload()
			return fmt.Errorf("stop workers of disabled config: %w", err)
		}
	}
	err := s.startConfiguredLocked()
	s.notifyReload()
	return err
}

// startHealthWorkerLocked запускает фоновую проверку один раз: на старте в
// восстановлении её не было.
func (s *Service) startHealthWorkerLocked() {
	if s.healthStarted || s.isClosed || s.stopCh == nil {
		return
	}
	s.healthStarted = true
	s.healthWg.Add(1)
	go s.runBackgroundHealthWorker()
}

// SetAppLogger подключает журнал приложения.
func (s *Service) SetAppLogger(appLogger logging.AppLogger) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.appLog = logging.NewScopedLogger(appLogger, logging.GroupServer, logging.SubFirewall)
	s.workerLog = logging.NewScopedLogger(appLogger, logging.GroupServer, logging.SubProxy)
	if s.tc != nil {
		workerLog := s.workerLog
		s.tc.warn = func(msg string) { workerLog.Warn("transaction", "telegram", msg) }
	}
	if s.workers != nil {
		s.workers.tproxy.SetLogger(s.workerLog)
	}
}

// SyncDirectWANFirewall reconciles Keenetic's WAN firewall rule with the current config under s.mu.
func (s *Service) SyncDirectWANFirewall() error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.recoveryRequired {
		return nil
	}
	return s.syncDirectWANFirewallLocked(s.config)
}

// syncDirectWANFirewallLocked приводит правило WAN к cfg. Ошибка уходит в
// журнал и в статус (DirectWANError). Возвращённую ошибку вызывающий учитывает,
// только если cfg открывает порт заново (opensDirectWANAnew).
func (s *Service) syncDirectWANFirewallLocked(cfg Config) error {
	s.directWANNoChain = 0
	return s.runDirectWANFirewallLocked(cfg)
}

func (s *Service) runDirectWANFirewallLocked(cfg Config) error {
	if s.directWANFirewall == nil {
		return nil
	}
	port := 0
	if cfg.OpensDirectWAN() {
		port = cfg.effectiveDirectPort()
	}
	s.directWANErr = s.directWANFirewall(port, port > 0)
	if s.directWANErr != nil {
		s.appLog.Warn("wan-firewall", "telegram-mtproto", s.directWANErr.Error())
	}
	return s.directWANErr
}

// maxDirectWANNoChainRetries — сколько тиков (по 30 с) ждать цепочку ndm: на
// загрузке файрвол может быть ещё не собран, а на неподходящей прошивке её не
// будет никогда. Дальше — до следующей правки, запуска или перезапуска.
const maxDirectWANNoChainRetries = 10

// retryDirectWANFirewall повторяет неудачную сверку: на загрузке WAN может быть
// ещё не поднят, а блокировка xtables — временной. Недопустимый порт повтором
// не исправить.
func (s *Service) retryDirectWANFirewall() {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.directWANErr == nil || s.recoveryRequired || errors.Is(s.directWANErr, ErrInvalidDirectPort) {
		return
	}
	if errors.Is(s.directWANErr, ErrDirectWANNoChain) {
		if s.directWANNoChain >= maxDirectWANNoChainRetries {
			return
		}
		s.directWANNoChain++
	}
	_ = s.runDirectWANFirewallLocked(s.config)
}

func hasTproxyFileChanges(tproxyDir string, files []FilePayload) bool {
	cleanDir := filepath.Clean(tproxyDir)
	for _, fp := range files {
		if filepath.Clean(filepath.Dir(fp.TargetPath)) != cleanDir {
			continue
		}
		base := filepath.Base(fp.TargetPath)
		if base == "tgwebproxy-settings.json" {
			continue
		}
		existing, err := os.ReadFile(fp.TargetPath)
		if err != nil || !bytes.Equal(existing, fp.Content) {
			return true
		}
	}
	return false
}

type serviceTxHook struct {
	svc              *Service
	endpoints        []WebProxyEndpoint
	tproxyChanged    bool
	tproxyWasRunning bool
	prevCfg          Config
	muxWasRunning    bool
	firewallSynced   bool
	userEdit         bool
}

func (h *serviceTxHook) CaptureWorkerStates() map[string]WorkerProcessState {
	if h.svc == nil || h.svc.workers == nil {
		return make(map[string]WorkerProcessState)
	}
	return h.svc.workers.CaptureWorkerStates()
}

// applyUserEdit доносит правку до работающих слушателей. Который не принял её —
// останавливается: оставить его с прежними секретами значило бы не отозвать доступ.
func (h *serviceTxHook) applyUserEdit(cfg Config) {
	var errs []error
	if ws := h.svc.workers; ws != nil {
		errs = append(errs, ws.ApplyToRunning(cfg, h.tproxyChanged))
	}
	if h.svc.mux != nil && h.muxWasRunning {
		if err := h.svc.mux.StartWithSecrets(cfg.ListenPort, h.endpoints, cfg.ActiveSecrets()); err != nil {
			errs = append(errs, err, h.svc.mux.Stop())
		}
	}
	if err := errors.Join(errs...); err != nil {
		h.svc.workerLog.Warn("apply-user-edit", "telegram", err.Error())
	}
	_ = h.svc.syncDirectWANFirewallLocked(cfg)
}

func (h *serviceTxHook) ApplyWorkers(cfg Config) error {
	if h.userEdit && h.svc != nil {
		h.firewallSynced = true
		h.applyUserEdit(cfg)
		return nil
	}
	if h.svc != nil && h.svc.workers != nil {
		if err := h.svc.workers.ApplyWorkers(cfg); err != nil {
			return err
		}
		if cfg.Enabled && cfg.IsWebEnabled() && h.tproxyChanged && h.tproxyWasRunning {
			if err := h.svc.workers.RestartWorker(workerTproxy); err != nil {
				return err
			}
			if err := h.svc.workers.ApplyWorkers(cfg); err != nil {
				return err
			}
		}
	}
	if h.svc != nil && h.svc.mux != nil {
		if cfg.Enabled && cfg.IsWebEnabled() {
			if err := h.svc.mux.StartWithSecrets(cfg.ListenPort, h.endpoints, cfg.ActiveSecrets()); err != nil {
				return err
			}
		} else {
			if err := h.svc.mux.Stop(); err != nil {
				return err
			}
		}
	}
	if h.svc != nil {
		h.firewallSynced = true
		if err := h.svc.syncDirectWANFirewallLocked(cfg); err != nil && opensDirectWANAnew(h.prevCfg, cfg) {
			return fmt.Errorf("открыть порт MTProto на WAN: %w", err)
		}
	}
	return nil
}

func (h *serviceTxHook) CheckReadiness(cfg Config) error {
	if h.userEdit {
		return nil
	}
	if h.svc != nil && h.svc.workers != nil {
		if err := h.svc.workers.CheckReadiness(cfg); err != nil {
			return err
		}
	}
	if h.svc != nil && h.svc.mux != nil && cfg.Enabled && cfg.IsWebEnabled() {
		expectedPort := cfg.ListenPort
		if expectedPort <= 0 {
			expectedPort = DefaultListenPort
		}
		if !h.svc.mux.IsRunning() || h.svc.mux.ListenPort() != expectedPort {
			return fmt.Errorf("mux listener not ready on port %d", expectedPort)
		}
	}
	return nil
}

func (h *serviceTxHook) RestoreWorkerStates(states map[string]WorkerProcessState) error {
	var errs []error
	if h.svc != nil && h.svc.workers != nil {
		if err := h.svc.workers.RestoreConfig(h.prevCfg, states); err != nil {
			errs = append(errs, fmt.Errorf("restore workers: %w", err))
		} else if h.prevCfg.Enabled && h.prevCfg.IsWebEnabled() && h.tproxyChanged && h.tproxyWasRunning {
			if err := h.svc.workers.RestartWorker(workerTproxy); err != nil {
				errs = append(errs, fmt.Errorf("restart restored tproxy worker: %w", err))
			}
		}
	}
	if h.svc != nil && h.svc.mux != nil {
		if h.muxWasRunning {
			if err := h.svc.mux.StartWithSecrets(h.prevCfg.ListenPort, h.prevCfg.GetEndpoints(), h.prevCfg.ActiveSecrets()); err != nil {
				errs = append(errs, err)
			}
		} else {
			if err := h.svc.mux.Stop(); err != nil {
				errs = append(errs, err)
			}
		}
	}
	if h.firewallSynced && h.svc != nil {
		_ = h.svc.syncDirectWANFirewallLocked(h.prevCfg)
	}
	if len(errs) > 0 {
		return errors.Join(errs...)
	}
	return nil
}

func tuneRuntimeNetworkUpstreams(upstreams []UpstreamSpec) {
	if runtime.GOOS != "linux" {
		return
	}
	_ = exec.Command("sysctl", "-w", "net.core.rmem_max=16777216").Run()
	_ = exec.Command("sysctl", "-w", "net.core.wmem_max=16777216").Run()
	_ = exec.Command("sysctl", "-w", "net.ipv4.tcp_rmem=4096 262144 16777216").Run()
	_ = exec.Command("sysctl", "-w", "net.ipv4.tcp_wmem=4096 262144 16777216").Run()
	_ = exec.Command("sysctl", "-w", "net.core.netdev_max_backlog=5000").Run()
	seen := make(map[string]bool)
	for _, u := range upstreams {
		if u.Type == UpstreamTypeDirect && u.Device != "" && u.Device != "direct" && !seen[u.Device] {
			seen[u.Device] = true
			_ = exec.Command(iproute2.Path, "link", "set", "dev", u.Device, "txqueuelen", "1000").Run()
		}
	}
}

func tuneRuntimeNetwork(upstreamDevice string) {
	tuneRuntimeNetworkUpstreams(Config{UpstreamDevice: upstreamDevice}.EnabledUpstreams())
}

func (s *Service) UpdateConfig(cfg Config) error {
	return s.updateConfig(cfg, cfg.DirectHost != "")
}

// UpdateConfigWithDirectHost — UpdateConfig, где прямой адрес задан явно:
// пустой снимает его, а с ним и порт на WAN.
func (s *Service) UpdateConfigWithDirectHost(cfg Config) error {
	return s.updateConfig(cfg, true)
}

func (s *Service) updateConfig(cfg Config, setDirectHost bool) error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.recoveryRequired {
		return ErrRecoveryRequired
	}

	saved := s.config.GetEndpoints()
	for i, ep := range cfg.Endpoints {
		// Уже сохранённое имя другим правкам не мешает; пустое бывает у первой
		// записи, пока домена нет.
		if !ep.Enabled || (i == 0 && ep.Hostname == "") || slices.ContainsFunc(saved, func(old WebProxyEndpoint) bool {
			return old.Enabled && old.Hostname == ep.Hostname
		}) {
			continue
		}
		if err := tproxyconfig.ValidateHostname(strings.ToLower(strings.TrimSpace(ep.Hostname))); err != nil {
			return ConfigError{fmt.Errorf("домен %q: %w", ep.Hostname, err)}
		}
	}

	// Страница, открытая до обновления панели, присылает удалённый режим.
	replaceFileHTTPSMode(&cfg)
	newCfg := s.config

	if cfg.NetworkPreset != "" {
		newCfg.NetworkPreset = strings.TrimSpace(strings.ToLower(cfg.NetworkPreset))
	}

	if cfg.Endpoints != nil {
		newCfg.Endpoints = cfg.Endpoints
		for i := range newCfg.Endpoints {
			if newCfg.Endpoints[i].ID == "" {
				newCfg.Endpoints[i].ID = fmt.Sprintf("ep-%d", i+1)
			}
			hostLower := strings.ToLower(newCfg.Endpoints[i].Hostname)
			idLower := strings.ToLower(newCfg.Endpoints[i].ID)
			if !newCfg.Endpoints[i].IsCDN {
				epPreset := newCfg.Endpoints[i].Preset
				if epPreset == "" {
					epPreset = newCfg.NetworkPreset
				}
				epCarrier := newCfg.Endpoints[i].CarrierMode
				if epCarrier == "" {
					epCarrier = newCfg.CarrierMode
				}
				isDirectCarrier := epPreset == PresetKeenDNS || epPreset == PresetStaticIP ||
					(epPreset == "" && isWebSocketCarrier(epCarrier))
				if idLower == "edge" || strings.Contains(hostLower, "edge.") ||
					strings.Contains(hostLower, "cdn.") || strings.Contains(hostLower, "selcdn") ||
					(!isDirectCarrier && len(newCfg.Endpoints) == 1 && (newCfg.Scenario == ScenarioCDNHTTP || newCfg.Scenario == ScenarioDual)) {
					newCfg.Endpoints[i].IsCDN = true
				}
			}
			if newCfg.Endpoints[i].Preset == "" && newCfg.NetworkPreset != "" {
				newCfg.Endpoints[i].Preset = InferEndpointPreset(newCfg.Endpoints[i], newCfg)
			}
			if spec, ok := ResolvePresetSpec(newCfg.Endpoints[i].Preset); ok {
				newCfg.Endpoints[i].Preset = spec.ID
				newCfg.Endpoints[i].IsCDN = spec.IsCDN
				if newCfg.Endpoints[i].CarrierMode == "" {
					newCfg.Endpoints[i].CarrierMode = spec.CarrierMode
				}
			}
			normalizeEndpointPorts(&newCfg.Endpoints[i], i)
		}
		if len(newCfg.Endpoints) > 0 && newCfg.Endpoints[0].Hostname != "" {
			newCfg.PublicHostname = newCfg.Endpoints[0].Hostname
		}
		if len(newCfg.Endpoints) > 0 && newCfg.Endpoints[0].Preset != "" && cfg.NetworkPreset == "" {
			newCfg.NetworkPreset = newCfg.Endpoints[0].Preset
		}
	}

	if cfg.Scenario != "" {
		newCfg.Scenario = cfg.Scenario
	}
	if cfg.PublicHostname != "" {
		newCfg.PublicHostname = cfg.PublicHostname
	}
	if setDirectHost {
		newCfg.DirectHost = strings.TrimSpace(cfg.DirectHost)
	}
	if cfg.DirectPort != 0 {
		newCfg.DirectPort = cfg.DirectPort
	}
	if err := ValidateDirectPortTransition(s.config, newCfg); err != nil {
		return err
	}
	if cfg.Secret != "" && cfg.Secret != s.config.Secret {
		newCfg.LegacySecret = s.config.Secret
		newCfg.Secret = cfg.Secret
		newCfg.LegacyExpiresAt = time.Now().UTC().Add(DefaultLegacyGraceTTL).Format(time.RFC3339)
	}
	if cfg.ListenPort > 0 {
		newCfg.ListenPort = cfg.ListenPort
	}
	if cfg.AdminPort > 0 {
		newCfg.AdminPort = cfg.AdminPort
	}
	if cfg.Backend != "" {
		newCfg.Backend = cfg.Backend
	}
	if cfg.CarrierMode != "" {
		newCfg.CarrierMode = cfg.CarrierMode
	} else if spec, ok := ResolvePresetSpec(newCfg.NetworkPreset); ok && cfg.NetworkPreset != "" {
		newCfg.CarrierMode = spec.CarrierMode
	} else if newCfg.CarrierMode == "" {
		newCfg.CarrierMode = DefaultCarrierMode
	}
	if cfg.Upstreams != nil {
		norm := preserveUpstreamPasswords(NormalizeUpstreams(cfg.Upstreams), s.config.Upstreams)
		if err := ValidateUpstreams(norm); err != nil {
			return err
		}
		newCfg.Upstreams = norm
		newCfg.UpstreamDevice = newCfg.PrimaryUpstreamDevice()
	} else if cfg.UpstreamDevice != "" {
		newCfg.UpstreamDevice = cfg.UpstreamDevice
		if len(newCfg.Upstreams) > 0 && cfg.UpstreamDevice != s.config.UpstreamDevice {
			newCfg.Upstreams = nil
		}
	}
	if cfg.TlsDomain != "" {
		newCfg.TlsDomain = cfg.TlsDomain
	}

	// Combine pending expired legacy secret reconciliation
	if newCfg.LegacyExpiresAt != "" {
		if expTime, err := time.Parse(time.RFC3339, newCfg.LegacyExpiresAt); err == nil {
			if time.Now().After(expTime) {
				newCfg.LegacySecret = ""
				newCfg.LegacyExpiresAt = ""
			}
		}
	}

	if err := s.applyConfigLocked(newCfg); err != nil {
		return err
	}

	s.notifyReload()
	return nil
}

// ApplyManagedIngress applies coordinator-managed ingress parameters (Enabled, ListenPort, PublicHostname).
// It strictly validates ListenPort > 0 and preserves all other unmanaged fields intact.
func (s *Service) ApplyManagedIngress(cfg ManagedIngressConfig) error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.recoveryRequired {
		return ErrRecoveryRequired
	}

	if cfg.ListenPort <= 0 {
		return fmt.Errorf("invalid listen port: %d (must be > 0)", cfg.ListenPort)
	}

	newCfg := s.config
	newCfg.Enabled = cfg.Enabled
	newCfg.ListenPort = cfg.ListenPort
	newCfg.PublicHostname = cfg.PublicHostname

	if err := s.applyConfigLocked(newCfg); err != nil {
		return err
	}

	s.notifyReload()
	return nil
}

func (s *Service) RotateSecret() error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.recoveryRequired {
		return ErrRecoveryRequired
	}

	newCfg := s.config
	if len(newCfg.GetUsers()) == 0 {
		return fmt.Errorf("%w: нет пользователей для смены секрета", ErrUserNotFound)
	}
	oldSecret := s.config.Secret
	newCfg.LegacySecret = oldSecret
	sec, err := randomHexSecret(s.randReader)
	if err != nil {
		return fmt.Errorf("generate secret: %w", err)
	}
	newCfg.Secret = sec
	if len(newCfg.Users) > 0 {
		updated := make([]TelegramUser, len(newCfg.Users))
		copy(updated, newCfg.Users)
		for i := range updated {
			if updated[i].ID == "default" || updated[i].Secret == oldSecret {
				updated[i].Secret = sec
				break
			}
		}
		newCfg.Users = updated
	}
	newCfg.LegacyExpiresAt = time.Now().UTC().Add(DefaultLegacyGraceTTL).Format(time.RFC3339)

	if err := s.applyUserEditLocked(newCfg); err != nil {
		return err
	}

	s.notifyReload()
	return nil
}

type UpdateUserOptions struct {
	Remark           string
	Enabled          *bool
	Secret           string
	RegenerateSecret bool
}

func (s *Service) CreateUser(remark string) error {
	return s.CreateUserWithSecret(remark, "")
}

func (s *Service) CreateUserWithSecret(remark string, rawSecret string) error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.recoveryRequired {
		return ErrRecoveryRequired
	}

	newCfg := s.config
	users := newCfg.GetUsers()
	trimmed := strings.TrimSpace(remark)
	if trimmed == "" {
		trimmed = fmt.Sprintf("Пользователь %d", len(users)+1)
	}

	var sec string
	if strings.TrimSpace(rawSecret) != "" {
		var err error
		sec, err = NormalizeMTProtoSecret(rawSecret)
		if err != nil {
			return err
		}
		for _, u := range users {
			if strings.EqualFold(u.Secret, sec) {
				return fmt.Errorf("%w: секрет уже используется пользователем %q", ErrDuplicateSecret, u.Remark)
			}
		}
	} else {
		var err error
		sec, err = randomHexSecret(s.randReader)
		if err != nil {
			return fmt.Errorf("generate user secret: %w", err)
		}
	}

	newUser := TelegramUser{
		ID:        fmt.Sprintf("tg-%d", time.Now().UnixNano()),
		Remark:    trimmed,
		Secret:    sec,
		Enabled:   true,
		CreatedAt: time.Now().UTC().Format(time.RFC3339),
	}
	users = append(users, newUser)
	newCfg.Users = users
	if newCfg.Secret == "" {
		newCfg.Secret = sec
	}

	if err := s.applyUserEditLocked(newCfg); err != nil {
		return err
	}

	s.notifyReload()
	return nil
}

func (s *Service) UpdateUser(id string, remark string, enabled *bool) error {
	return s.UpdateUserWithOptions(id, UpdateUserOptions{
		Remark:  remark,
		Enabled: enabled,
	})
}

func (s *Service) UpdateUserWithOptions(id string, opts UpdateUserOptions) error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.recoveryRequired {
		return ErrRecoveryRequired
	}

	newCfg := s.config
	users := newCfg.GetUsers()
	targetIdx := -1
	for i := range users {
		if users[i].ID == id {
			targetIdx = i
			break
		}
	}
	if targetIdx < 0 {
		return fmt.Errorf("пользователь %s не найден", id)
	}

	if trimmed := strings.TrimSpace(opts.Remark); trimmed != "" {
		users[targetIdx].Remark = trimmed
	}
	if opts.Enabled != nil {
		users[targetIdx].Enabled = *opts.Enabled
	}

	var newSecret string
	if opts.RegenerateSecret {
		sec, err := randomHexSecret(s.randReader)
		if err != nil {
			return fmt.Errorf("generate user secret: %w", err)
		}
		newSecret = sec
	} else if strings.TrimSpace(opts.Secret) != "" {
		sec, err := NormalizeMTProtoSecret(opts.Secret)
		if err != nil {
			return err
		}
		newSecret = sec
	}

	if newSecret != "" {
		for i, u := range users {
			if i != targetIdx && strings.EqualFold(u.Secret, newSecret) {
				return fmt.Errorf("%w: секрет уже используется пользователем %q", ErrDuplicateSecret, u.Remark)
			}
		}
		oldSecret := users[targetIdx].Secret
		users[targetIdx].Secret = newSecret
		if users[targetIdx].ID == "default" || newCfg.Secret == oldSecret || (targetIdx == 0 && newCfg.Secret == "") {
			newCfg.Secret = newSecret
		}
	}

	newCfg.Users = users

	if err := s.applyUserEditLocked(newCfg); err != nil {
		return err
	}

	s.notifyReload()
	return nil
}

func (s *Service) DeleteUser(id string) error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.recoveryRequired {
		return ErrRecoveryRequired
	}

	newCfg := s.config
	users := newCfg.GetUsers()
	var remaining []TelegramUser
	var deletedSecret string
	for _, u := range users {
		if u.ID == id {
			deletedSecret = u.Secret
			continue
		}
		remaining = append(remaining, u)
	}
	if len(remaining) == len(users) {
		return fmt.Errorf("пользователь %s не найден", id)
	}
	if len(remaining) == 0 {
		newCfg.Users = []TelegramUser{}
		newCfg.Secret = ""
		newCfg.LegacySecret = ""
		newCfg.LegacyExpiresAt = ""
	} else {
		newCfg.Users = remaining
		if deletedSecret != "" && newCfg.Secret == deletedSecret {
			newCfg.Secret = remaining[0].Secret
		}
	}

	if err := s.applyUserEditLocked(newCfg); err != nil {
		return err
	}

	s.notifyReload()
	return nil
}

func (s *Service) RevokeLegacySecret() error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.recoveryRequired {
		return ErrRecoveryRequired
	}

	newCfg := s.config
	newCfg.LegacySecret = ""
	newCfg.LegacyExpiresAt = ""

	if err := s.applyUserEditLocked(newCfg); err != nil {
		return err
	}

	s.notifyReload()
	return nil
}

func (s *Service) RotateTokenKey() error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.recoveryRequired {
		return ErrRecoveryRequired
	}

	dir := s.tproxyDir()
	dirFi, err := os.Lstat(dir)
	if err != nil || dirFi.Mode()&os.ModeSymlink != 0 || !dirFi.IsDir() {
		return fmt.Errorf("invalid token key dir: %s", dir)
	}

	key := make([]byte, 32)
	reader := s.randReader
	if reader == nil {
		reader = rand.Reader
	}
	if _, err := io.ReadFull(reader, key); err != nil {
		return fmt.Errorf("generate token key: %w", err)
	}

	if err := storage.AtomicWritePerm(filepath.Join(dir, "token.key"), key, 0600); err != nil {
		return err
	}

	// Restart tproxy-server worker
	if s.config.Enabled && s.workers != nil {
		_ = s.workers.RestartWorker(workerTproxy)
	}

	s.notifyReload()
	return nil
}

func (s *Service) ClearScannerCache() error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.recoveryRequired {
		return ErrRecoveryRequired
	}

	_ = os.Remove("/tmp/cache/beobachten.txt")

	if s.config.Enabled && s.workers != nil {
		_ = s.workers.RestartWorker(workerRaw)
	}

	return nil
}

func (s *Service) scheduleLegacyExpiryLocked() {
	if s.legacyTimer != nil {
		s.legacyTimer.Stop()
		s.legacyTimer = nil
	}

	if s.config.LegacySecret == "" || s.config.LegacyExpiresAt == "" {
		return
	}

	expTime, err := time.Parse(time.RFC3339, s.config.LegacyExpiresAt)
	if err != nil {
		return
	}

	duration := time.Until(expTime)
	if duration <= 0 {
		go s.reconcileExpiredLegacySecret()
		return
	}

	s.legacyTimer = time.AfterFunc(duration, func() {
		s.reconcileExpiredLegacySecret()
	})
}

func (s *Service) reconcileExpiredLegacySecret() {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.config.LegacySecret == "" {
		return
	}
	if expTime, err := time.Parse(time.RFC3339, s.config.LegacyExpiresAt); err == nil {
		if time.Now().Before(expTime) {
			return
		}
	}

	newCfg := s.config
	newCfg.LegacySecret = ""
	newCfg.LegacyExpiresAt = ""

	if err := s.applyUserEditLocked(newCfg); err != nil {
		return
	}
	s.notifyReload()
}

func (s *Service) Start() error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.recoveryRequired {
		return ErrRecoveryRequired
	}

	newCfg := s.config
	newCfg.Enabled = true
	if err := ValidateDirectPortTransition(s.config, newCfg); err != nil {
		return err
	}

	if err := s.applyConfigLocked(newCfg); err != nil {
		return err
	}
	s.notifyReload()
	return nil
}

func (s *Service) Stop() error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.recoveryRequired {
		return ErrRecoveryRequired
	}

	newCfg := s.config
	newCfg.Enabled = false

	if err := s.applyConfigLocked(newCfg); err != nil {
		return err
	}
	s.notifyReload()
	return nil
}

// FactoryReset stops all Telegram proxy workers and mux, wipes tproxy state and
// re-initializes fresh factory default settings and keys.
func (s *Service) FactoryReset(ctx context.Context) error {
	_ = ctx
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.legacyTimer != nil {
		s.legacyTimer.Stop()
		s.legacyTimer = nil
	}
	if s.mux != nil {
		_ = s.mux.Stop()
	}
	if s.workers != nil {
		stopCfg := s.config
		stopCfg.Enabled = false
		_ = s.workers.ApplyWorkers(stopCfg)
	}

	if s.dataDir != "" {
		_ = os.RemoveAll(s.tproxyDir())
		if err := os.MkdirAll(s.tproxyDir(), 0700); err != nil {
			return fmt.Errorf("recreate tproxy dir: %w", err)
		}
	}

	if s.dataDir == "/opt/etc/awg-manager" {
		for _, pat := range []string{
			"/opt/var/run/tproxy-*.pid*",
		} {
			if matches, err := filepath.Glob(pat); err == nil {
				for _, m := range matches {
					_ = os.Remove(m)
				}
			}
		}
		_ = os.Remove("/tmp/cache/beobachten.txt")
	}

	if s.dataDir != "" {
		if err := s.ensureTokenKey(); err != nil {
			return fmt.Errorf("regenerate token key: %w", err)
		}
		if err := s.ensureCSRFKey(); err != nil {
			return fmt.Errorf("regenerate csrf key: %w", err)
		}
	}

	defSecret, err := randomHexSecret(s.randReader)
	if err != nil {
		return fmt.Errorf("generate default secret: %w", err)
	}

	defCfg := Config{
		SchemaVersion:  CurrentSchemaVersion,
		Enabled:        false,
		Scenario:       ScenarioDual,
		ListenPort:     DefaultListenPort,
		AdminPort:      DefaultAdminPort,
		PublicHostname: DefaultPublicHostname,
		DirectHost:     DefaultDirectHost,
		DirectPort:     DefaultDirectPort,
		Secret:         defSecret,
		Backend:        DefaultBackend,
		CarrierMode:    DefaultCarrierMode,
		UpstreamDevice: DefaultUpstreamDevice,
		TlsDomain:      DefaultTlsDomain,
	}

	s.config = defCfg
	_ = s.syncDirectWANFirewallLocked(defCfg)
	s.recoveryRequired = false
	s.lastStartupError = ""
	// Восстановление со старта: фоновой проверки не было — как при обычном старте.
	s.startHealthWorkerLocked()

	s.upstreamMu.Lock()
	s.cachedUpstreamStatus = "ok"
	s.lastUpstreamCheck = time.Time{}
	s.upstreamMu.Unlock()

	if s.dataDir != "" {
		if err := s.saveSettingsFileLocked(defCfg); err != nil {
			return fmt.Errorf("save default settings: %w", err)
		}
	}

	s.notifyReload()
	return nil
}

func (s *Service) Restart() error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.recoveryRequired {
		return ErrRecoveryRequired
	}

	if s.config.Enabled && s.config.IsWebEnabled() && s.workers != nil {
		_ = s.workers.RestartWorker(workerTproxy)
	}
	if err := s.workers.ApplyWorkers(s.config); err != nil {
		return err
	}
	_ = s.syncDirectWANFirewallLocked(s.config)
	s.notifyReload()
	return nil
}

// StartConfigured starts the background daemon workers if configured Enabled, without modifying config or saving to disk.
func (s *Service) StartConfigured() error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.recoveryRequired {
		return ErrRecoveryRequired
	}
	return s.startConfiguredLocked()
}

func (s *Service) startConfiguredLocked() error {
	if !s.config.Enabled {
		_ = s.syncDirectWANFirewallLocked(s.config)
		return nil
	}

	if s.workers == nil {
		return nil
	}

	// profiles.json is consumed directly by tproxy-server, while the settings
	// file is the canonical source of truth.  In particular, older installations
	// may have been migrated from the legacy GET carrier in settings without
	// regenerating profiles.json.  Always refresh the generated profile before
	// starting/restarting workers so both files describe the same transport.
	if _, err := s.syncProfilesLocked(s.config); err != nil {
		return fmt.Errorf("sync tproxy profiles: %w", err)
	}

	tokenKeyPath := filepath.Join(s.tproxyDir(), "token.key")
	for i, ep := range s.config.GetEndpoints() {
		if i == 0 || ep.ExternalBackend {
			continue
		}
		epProfilesPath := filepath.Join(s.tproxyDir(), fmt.Sprintf("profiles_%s.json", ep.ID))
		if !fileExists(epProfilesPath) {
			if epProfilesJSON, err := GenerateEndpointProfilesJSON(ep, s.config); err == nil {
				_ = os.WriteFile(epProfilesPath, epProfilesJSON, 0600)
			}
		}
		epFileName := fmt.Sprintf("config_%s.json", ep.ID)
		epPath := filepath.Join(s.tproxyDir(), epFileName)
		if !fileExists(epPath) {
			if epConfigJSON, err := GenerateEndpointTproxyConfigJSON(ep, s.config.CoverUpstream, epProfilesPath, tokenKeyPath); err == nil {
				_ = os.WriteFile(epPath, epConfigJSON, 0600)
			}
		}
	}

	if err := s.workers.ApplyWorkers(s.config); err != nil {
		runtimeStopCfg := s.config
		runtimeStopCfg.Enabled = false
		_ = s.syncDirectWANFirewallLocked(runtimeStopCfg)
		return err
	}
	if err := s.workers.CheckReadiness(s.config); err != nil {
		runtimeStopCfg := s.config
		runtimeStopCfg.Enabled = false
		stopErr := s.workers.ApplyWorkers(runtimeStopCfg)
		_ = s.syncDirectWANFirewallLocked(runtimeStopCfg)
		if stopErr != nil {
			return errors.Join(err, fmt.Errorf("rollback tg workers after readiness failure: %w", stopErr))
		}
		return err
	}
	if s.config.IsWebEnabled() && s.mux != nil {
		_ = s.mux.StartWithSecrets(s.config.ListenPort, s.config.GetEndpoints(), s.config.ActiveSecrets())
	}
	_ = s.syncDirectWANFirewallLocked(s.config)
	go tuneRuntimeNetworkUpstreams(s.config.EnabledUpstreams())
	return nil
}

// syncProfilesLocked writes the tproxy-server profile and runtime configs generated
// from cfg when their content differs. It reports whether tproxy files were changed.
// The caller must hold s.mu and must invoke it before workers read the files.
func (s *Service) syncProfilesLocked(cfg Config) (bool, error) {
	changed := false
	tokenKeyPath := filepath.Join(s.tproxyDir(), "token.key")
	if !cfg.primaryIsExternal() {
		profilesJSON, err := GenerateProfilesJSON(cfg)
		if err != nil {
			return false, err
		}
		profilesPath := filepath.Join(s.tproxyDir(), "profiles.json")
		if existing, err := os.ReadFile(profilesPath); err != nil || !bytes.Equal(existing, profilesJSON) {
			if err := atomicWriteMetadata(profilesPath, profilesJSON, 0600); err != nil {
				return false, err
			}
			changed = true
		}

		if configJSON, err := GenerateTproxyConfigJSON(cfg, profilesPath, tokenKeyPath); err == nil {
			configPath := filepath.Join(s.tproxyDir(), "config.json")
			if existing, err := os.ReadFile(configPath); err != nil || !bytes.Equal(existing, configJSON) {
				_ = atomicWriteMetadata(configPath, configJSON, 0600)
				changed = true
			}
		}
	} else { // в файлах прежнего сервера остались секреты
		_ = os.Remove(filepath.Join(s.tproxyDir(), "config.json"))
		_ = os.Remove(filepath.Join(s.tproxyDir(), "profiles.json"))
	}

	for i, ep := range cfg.GetEndpoints() {
		if i == 0 || ep.ExternalBackend {
			continue
		}
		epProfilesPath := filepath.Join(s.tproxyDir(), fmt.Sprintf("profiles_%s.json", ep.ID))
		if epProfilesJSON, err := GenerateEndpointProfilesJSON(ep, cfg); err == nil {
			if existing, err := os.ReadFile(epProfilesPath); err != nil || !bytes.Equal(existing, epProfilesJSON) {
				_ = atomicWriteMetadata(epProfilesPath, epProfilesJSON, 0600)
				changed = true
			}
		}
		epFileName := fmt.Sprintf("config_%s.json", ep.ID)
		epPath := filepath.Join(s.tproxyDir(), epFileName)
		if epConfigJSON, err := GenerateEndpointTproxyConfigJSON(ep, cfg.CoverUpstream, epProfilesPath, tokenKeyPath); err == nil {
			if existing, err := os.ReadFile(epPath); err != nil || !bytes.Equal(existing, epConfigJSON) {
				_ = atomicWriteMetadata(epPath, epConfigJSON, 0600)
				changed = true
			}
		}
	}

	return changed, nil
}

// ReconcileRuntime refreshes generated tproxy-server files after an AWG Manager
// upgrade. If the profile changed, tproxy-server is restarted so it cannot keep
// serving a stale transport mode from a previous release.
func (s *Service) ReconcileRuntime() error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.recoveryRequired {
		return ErrRecoveryRequired
	}
	if !s.config.Enabled || !s.config.IsWebEnabled() || s.workers == nil {
		return nil
	}

	changed, err := s.syncProfilesLocked(s.config)
	if err != nil {
		return fmt.Errorf("sync tproxy profiles: %w", err)
	}
	if changed {
		if err := s.workers.RestartWorker(workerTproxy); err != nil {
			return fmt.Errorf("restart tproxy-server after profile update: %w", err)
		}
	}
	// Always ensure primary and extra endpoint workers are running from the
	// canonical configuration (even if telemt-raw was already running on boot).
	if err := s.workers.ApplyWorkers(s.config); err != nil {
		return fmt.Errorf("restore tproxy endpoints after profile update: %w", err)
	}
	if err := s.workers.CheckReadiness(s.config); err != nil {
		return fmt.Errorf("tproxy-server not ready after profile update: %w", err)
	}
	return nil
}

// ShutdownRuntime stops the daemon workers without mutating s.config.Enabled or saving config to disk.
func (s *Service) ShutdownRuntime(ctx context.Context) error {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.mux != nil {
		_ = s.mux.Stop()
	}

	if s.workers == nil {
		return nil
	}

	runtimeStopCfg := s.config
	runtimeStopCfg.Enabled = false
	return s.workers.ApplyWorkers(runtimeStopCfg)
}

// EnsureMuxRunning ensures the in-process multiplexer is listening if web proxy is enabled.
func (s *Service) EnsureMuxRunning() {
	s.mu.Lock()
	defer s.mu.Unlock()

	if s.config.Enabled && s.config.IsWebEnabled() && s.mux != nil {
		if !s.mux.IsRunning() {
			_ = s.mux.StartWithSecrets(s.config.ListenPort, s.config.GetEndpoints(), s.config.ActiveSecrets())
		}
	}
}

// MuxHandler returns the in-process HTTP handler for the Telegram Web Proxy multiplexer
// along with a dynamic getter for its active listen port (0 when stopped).
func (s *Service) MuxHandler() (http.Handler, func() int) {
	if s == nil || s.mux == nil {
		return nil, nil
	}
	return s.mux, s.mux.ListenPort
}

// IsRunning reports whether any managed daemon workers are actively running.
func (s *Service) IsRunning() bool {
	s.mu.Lock()
	defer s.mu.Unlock()

	return s.isRunningLocked()
}

func (s *Service) isRunningLocked() bool {
	if s.config.Enabled && s.config.IsWebEnabled() && s.mux != nil && !s.mux.IsRunning() {
		return false
	}
	if s.workers == nil {
		return false
	}
	states := s.workers.CaptureWorkerStates()
	for _, st := range states {
		if st.Running {
			return true
		}
	}
	return false
}

func (s *Service) runBackgroundHealthWorker() {
	defer s.healthWg.Done()
	ticker := time.NewTicker(30 * time.Second)
	defer ticker.Stop()

	s.checkUpstreamHealth()

	for {
		select {
		case <-s.stopCh:
			return
		case <-ticker.C:
			s.backgroundTick()
		}
	}
}

func (s *Service) backgroundTick() {
	s.checkUpstreamHealth()
	s.retryDirectWANFirewall()
}

func (s *Service) Close() error {
	s.closeOnce.Do(func() {
		s.mu.Lock()
		s.isClosed = true
		if s.legacyTimer != nil {
			s.legacyTimer.Stop()
			s.legacyTimer = nil
		}
		if s.stopCh != nil {
			close(s.stopCh)
		}
		if s.mux != nil {
			_ = s.mux.Stop()
		}
		if s.workers != nil {
			if s.workers.tproxy != nil {
				s.workers.tproxy.Stop()
			}
			if s.workers.mtg != nil {
				s.workers.mtg.Stop()
			}
		}
		s.mu.Unlock()

		s.healthWg.Wait()
	})
	return nil
}

// SetRuntimeDCProbeForTest подменяет проверку доступности Telegram DC: иначе
// тесты потребителей пакета ходят в настоящую сеть из фоновой горутины
// checkUpstreamHealth (флейк F859). Вне go test — паника.
func (s *Service) SetRuntimeDCProbeForTest(fn func(device string) bool) {
	if !testing.Testing() {
		panic("tgwebproxy: SetRuntimeDCProbeForTest вызван вне go test")
	}
	s.mu.Lock()
	s.runtimeDCProbe = fn
	s.mu.Unlock()
}

func (s *Service) checkUpstreamHealth() {
	s.mu.Lock()
	upstreams := s.config.EnabledUpstreams()
	recovery := s.recoveryRequired
	egressVal := s.egressValidator
	dcProbe := s.runtimeDCProbe
	s.mu.Unlock()

	if recovery {
		return
	}

	ifaceUpCount := 0
	dcOKCount := 0
	for _, u := range upstreams {
		switch u.Type {
		case UpstreamTypeSocks5:
			// Verify local/remote SOCKS5 endpoint accepts TCP first, then DC reachability through it.
			tcpConn, err := (&net.Dialer{Timeout: 2 * time.Second, Control: bindDeviceControl(u.Device)}).Dial("tcp", u.Address)
			if err != nil {
				continue
			}
			_ = tcpConn.Close()
			ifaceUpCount++
			if dcProbe == nil {
				dcOKCount++
				continue
			}
			ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
			dcConn, dcErr := dialViaUpstream(ctx, u, "149.154.175.50:443")
			cancel()
			if dcErr == nil {
				_ = dcConn.Close()
				dcOKCount++
			}
		default:
			if u.Device != "" && u.Device != "direct" && egressVal != nil {
				if err := egressVal(u.Device); err != nil {
					continue
				}
			}
			ifaceUpCount++
			if dcProbe == nil || dcProbe(u.Device) {
				dcOKCount++
			}
		}
	}

	status := "ok"
	if len(upstreams) > 0 {
		switch {
		case ifaceUpCount == 0:
			status = "interface_down"
		case dcOKCount < len(upstreams) || ifaceUpCount < len(upstreams):
			status = "degraded"
		default:
			status = "ok"
		}
	}

	s.upstreamMu.Lock()
	s.cachedUpstreamStatus = status
	s.lastUpstreamCheck = time.Now()
	s.upstreamMu.Unlock()
}

func (s *Service) notifyReload() {
	if s.onReload != nil {
		go s.onReload()
	}
}

// DeriveBridgeURL generates the signed HTTPS bridge URL for tdesktop web proxy.
func DeriveBridgeURL(host, secretHex string) string {
	secretBytes, err := hex.DecodeString(secretHex)
	if err != nil || len(secretBytes) == 0 {
		return ""
	}
	context := []byte("tdesktop-web-proxy-bridge-v1\n" + host)
	mac := hmac.New(sha256.New, secretBytes)
	mac.Write(context)
	sum := mac.Sum(nil)
	cap := base64.RawURLEncoding.EncodeToString(sum)
	return fmt.Sprintf("https://%s/?bridge=%s", host, cap)
}

func (s *Service) deriveBridgeURL(host, secretHex string) string {
	return DeriveBridgeURL(host, secretHex)
}

// linkableEndpoints returns the endpoints that get client-facing links: those
// with a hostname, skipping disabled ones when more than one is configured.
func linkableEndpoints(cfg Config) []WebProxyEndpoint {
	endpoints := cfg.GetEndpoints()
	out := make([]WebProxyEndpoint, 0, len(endpoints))
	for _, ep := range endpoints {
		if !ep.Enabled && len(endpoints) > 1 {
			continue
		}
		if ep.Hostname == "" {
			continue
		}
		out = append(out, ep)
	}
	return out
}

// buildStatusWebProxyLinks describes the linkable endpoints without any
// secret-derived material, for the regular status response.
func buildStatusWebProxyLinks(cfg Config) []WebProxyStatusLink {
	if cfg.Scenario == ScenarioDirectFakeTLS {
		return nil
	}
	var out []WebProxyStatusLink
	primaryID := ""
	if eps := cfg.GetEndpoints(); len(eps) > 0 {
		primaryID = eps[0].ID
	}
	for _, ep := range linkableEndpoints(cfg) {
		var batch, pending int
		if !ep.ExternalBackend { // чужим бэкендом управляем не мы
			// Без пресета в настройках config.json пишется без него же, хотя
			// для показа пресет угадан; основному домену его выводит
			// GenerateTproxyConfigJSON.
			preset := ep.Preset
			if preset == "" && cfg.NetworkPreset != "" && ep.ID == primaryID {
				preset = InferEndpointPreset(ep, cfg)
			}
			batch, pending = effectiveCarrierSizes(preset, osdetect.GetTotalMemoryMB())
		}
		out = append(out, WebProxyStatusLink{
			ID:                   ep.ID,
			Hostname:             ep.Hostname,
			Description:          ep.Description,
			Preset:               InferEndpointPreset(ep, cfg),
			CarrierMode:          EffectiveEndpointCarrierMode(ep, cfg),
			CarrierBatchBytes:    batch,
			MaxPendingPerSession: pending,
			IsCDN:                ep.IsCDN,
		})
	}
	return out
}

func buildSingleUserLinks(cfg Config, activeSecret string) (string, string, string, string, string, string, []WebProxyLink) {
	// Домен в ee-секрете — тот же, с которым работает движок: при пустом
	// tls_domain он берёт EffectiveTlsDomain, и пустой домен в ссылке давал
	// ключ, который сервер не принимает.
	var mtproxySecret string
	if cfg.Scenario != ScenarioCDNHTTP {
		hexDomain := hex.EncodeToString([]byte(EffectiveTlsDomain(cfg.TlsDomain)))
		mtproxySecret = "ee" + activeSecret + hexDomain
	}

	var webProxies []WebProxyLink
	var tgURL, tmeURL, bridgeURL string
	if cfg.Scenario != ScenarioDirectFakeTLS {
		for _, ep := range linkableEndpoints(cfg) {
			epTgURL := fmt.Sprintf("tg://webproxy?server=%s&secret=%s", ep.Hostname, activeSecret)
			epTmeURL := fmt.Sprintf("https://t.me/webproxy?server=%s&secret=%s", ep.Hostname, activeSecret)
			epBridgeURL := DeriveBridgeURL(ep.Hostname, activeSecret)
			webProxies = append(webProxies, WebProxyLink{
				ID:          ep.ID,
				Hostname:    ep.Hostname,
				Description: ep.Description,
				Preset:      InferEndpointPreset(ep, cfg),
				CarrierMode: EffectiveEndpointCarrierMode(ep, cfg),
				TgURL:       epTgURL,
				TmeURL:      epTmeURL,
				BridgeURL:   epBridgeURL,
				IsCDN:       ep.IsCDN,
			})
		}

		// PublicHostname бывает списком через запятую: в ссылку — первый домен.
		if firstHost := strings.TrimSpace(strings.Split(cfg.PublicHostname, ",")[0]); firstHost != "" {
			tgURL = fmt.Sprintf("tg://webproxy?server=%s&secret=%s", firstHost, activeSecret)
			tmeURL = fmt.Sprintf("https://t.me/webproxy?server=%s&secret=%s", firstHost, activeSecret)
			bridgeURL = DeriveBridgeURL(firstHost, activeSecret)
		} else if len(webProxies) > 0 {
			tgURL = webProxies[0].TgURL
			tmeURL = webProxies[0].TmeURL
			bridgeURL = webProxies[0].BridgeURL
		}
	}

	var mtproxyURL, mtproxyTmeURL string
	if cfg.Scenario != ScenarioCDNHTTP && cfg.DirectHost != "" && cfg.DirectPort > 0 {
		mtproxyURL = fmt.Sprintf("tg://proxy?server=%s&port=%d&secret=%s", cfg.DirectHost, cfg.DirectPort, mtproxySecret)
		mtproxyTmeURL = fmt.Sprintf("https://t.me/proxy?server=%s&port=%d&secret=%s", cfg.DirectHost, cfg.DirectPort, mtproxySecret)
	}

	return mtproxySecret, mtproxyURL, mtproxyTmeURL, tgURL, tmeURL, bridgeURL, webProxies
}

// BuildTgLinks is a pure function that constructs connection URLs and credentials without side effects.
func BuildTgLinks(cfg Config, secret string) (RevealData, error) {
	activeSecret := cfg.Secret
	if secret != "" {
		activeSecret = secret
	} else if len(cfg.Users) > 0 {
		// Первый ВКЛЮЧЁННЫЙ пользователь: выключенный первым давал ссылку,
		// которую сервер не принимает.
		picked := ""
		for _, u := range cfg.Users {
			if u.Enabled && u.Secret != "" {
				picked = u.Secret
				break
			}
		}
		if picked == "" {
			picked = cfg.Users[0].Secret
		}
		if picked != "" {
			activeSecret = picked
		}
	}

	mtproxySecret, mtproxyURL, mtproxyTmeURL, tgURL, tmeURL, bridgeURL, webProxies := buildSingleUserLinks(cfg, activeSecret)

	var userReveals []UserRevealData
	for _, u := range cfg.GetUsers() {
		uMtSec, uMtURL, uMtTme, uTg, uTme, uBridge, uWps := buildSingleUserLinks(cfg, u.Secret)
		userReveals = append(userReveals, UserRevealData{
			ID:            u.ID,
			Remark:        u.Remark,
			Enabled:       u.Enabled,
			Secret:        u.Secret,
			TgURL:         uTg,
			TmeURL:        uTme,
			BridgeURL:     uBridge,
			MtproxySecret: uMtSec,
			MtproxyURL:    uMtURL,
			MtproxyTmeURL: uMtTme,
			WebProxies:    uWps,
		})
	}

	return RevealData{
		Secret:        activeSecret,
		LegacySecret:  cfg.LegacySecret,
		DirectHost:    revealDirectHost(cfg),
		DirectPort:    cfg.DirectPort,
		TlsDomain:     cfg.TlsDomain,
		TgURL:         tgURL,
		TmeURL:        tmeURL,
		BridgeURL:     bridgeURL,
		MtproxySecret: mtproxySecret,
		MtproxyURL:    mtproxyURL,
		MtproxyTmeURL: mtproxyTmeURL,
		WebProxies:    webProxies,
		Users:         userReveals,
	}, nil
}

func maskSecret(s string) string {
	if s == "" {
		return ""
	}
	// Хвост из 4 символов — только чтобы отличать секреты друг от друга;
	// голова плюс хвост раскрывали 32 бита из 128.
	if len(s) <= 8 {
		return "********"
	}
	return "********" + s[len(s)-4:]
}

func (s *Service) GetStatus() Status {
	s.mu.Lock()
	cfg := s.config
	workers := s.workers
	recovery := s.recoveryRequired
	startupErr := s.lastStartupError
	directWANErr := ""
	if s.directWANErr != nil {
		directWANErr = s.directWANErr.Error()
	}
	s.mu.Unlock()

	var directOnline, rawOnline, webProxyOnline, domainFailed bool
	var pid, directPID int

	if workers != nil && !recovery {
		direct := workers.GetWorkerState(workerDirect)
		directOnline, directPID = direct.Running, direct.PID
		rawOnline = workers.GetWorkerState(workerRaw).Running
		web := workers.GetWorkerState(workerTproxy)
		webProxyOnline, pid = web.Running, web.PID
		domainFailed = workers.tproxy.HasFailedDomains()
	}

	s.upstreamMu.RLock()
	upstreamStatus := s.cachedUpstreamStatus
	if upstreamStatus == "" {
		upstreamStatus = "ok"
	}
	s.upstreamMu.RUnlock()

	legacyActive := cfg.LegacySecret != ""
	legacyExpiredPending := false
	if cfg.LegacyExpiresAt != "" {
		if exp, err := time.Parse(time.RFC3339, cfg.LegacyExpiresAt); err == nil && time.Now().After(exp) {
			legacyExpiredPending = true
		}
	}

	// Движки встроены в бинарь — «установлены» всегда; поля остаются ради
	// формы ответа API (installed_telemt/installed_tproxy читает фронт).
	// Running — работает всё, что настроено: не поднявшийся домен его снимает,
	// а WebProxyOnline остаётся — остальные домены отвечают.
	webRunning := webProxyOnline && !domainFailed
	running := directOnline && webRunning && rawOnline
	switch cfg.Scenario {
	case ScenarioDirectFakeTLS:
		running = directOnline
	case ScenarioCDNHTTP:
		running = webRunning && rawOnline
	}

	return Status{
		Installed:                     true,
		InstalledTelemt:               true,
		InstalledTproxy:               true,
		Running:                       running,
		PID:                           pid,
		DirectPID:                     directPID,
		Port:                          cfg.ListenPort,
		DirectOnline:                  directOnline,
		RawOnline:                     rawOnline,
		WebProxyOnline:                webProxyOnline,
		BackendOnline:                 rawOnline,
		BackendAddr:                   cfg.Backend,
		UpstreamStatus:                upstreamStatus,
		Upstreams:                     publicUpstreams(cfg.Upstreams),
		NetworkPreset:                 cfg.NetworkPreset,
		CarrierMode:                   cfg.CarrierMode,
		PublicHost:                    cfg.PublicHostname,
		DirectHost:                    cfg.DirectHost,
		DirectPort:                    cfg.DirectPort,
		TlsDomain:                     cfg.TlsDomain,
		SecretMasked:                  maskSecret(cfg.Secret),
		LegacySecretMasked:            maskSecret(cfg.LegacySecret),
		LegacyActive:                  legacyActive,
		LegacyExpiresAt:               cfg.LegacyExpiresAt,
		LegacyExpiredPendingReconcile: legacyExpiredPending,
		RecoveryRequired:              recovery,
		LastStartupError:              startupErr,
		DirectWANError:                directWANErr,
		WebProxies:                    buildStatusWebProxyLinks(cfg),
		Users:                         cfg.GetPublicUsers(),
	}
}

func (s *Service) RevealSecret() (RevealData, error) {
	return s.RevealUserSecret("")
}

// resolveRevealTarget picks exactly one user. An empty ID means the first
// user; an unknown ID must not fall back to another user's (or the global)
// secret. With no users configured and an empty ID it returns a zero user and
// no error: there is nothing to disclose.
// revealDirectHost — адрес прямого MTProto для показа; в cdn_http прямого
// подключения нет, и адрес не показываем.
func revealDirectHost(cfg Config) string {
	if cfg.Scenario == ScenarioCDNHTTP {
		return ""
	}
	return cfg.DirectHost
}

func resolveRevealTarget(cfg Config, userID string) (TelegramUser, error) {
	users := cfg.GetUsers()
	if len(users) == 0 && userID == "" {
		return TelegramUser{}, nil
	}
	if userID == "" {
		for _, u := range users {
			if u.Enabled && u.Secret != "" {
				return u, nil
			}
		}
	}
	for _, u := range users {
		if userID == "" || u.ID == userID {
			if u.Secret == "" {
				break
			}
			return u, nil
		}
	}
	return TelegramUser{}, ErrUserNotFound
}

func (s *Service) snapshotForReveal() (Config, error) {
	s.mu.Lock()
	cfg := s.config
	recovery := s.recoveryRequired
	s.mu.Unlock()
	if recovery {
		return Config{}, ErrRecoveryRequired
	}
	return cfg, nil
}

// revealRevision is an opaque revision of a secret for in-memory rate-limit
// keys only (truncated, domain-separated SHA-256); it is never returned to
// clients.
func revealRevision(secret string) string {
	sum := sha256.Sum256([]byte("tgwebproxy-reveal-revision-v1\x00" + strings.ToLower(secret)))
	return hex.EncodeToString(sum[:8])
}

func (s *Service) RevealUserSecret(userID string) (RevealData, error) {
	return s.RevealUserSecretLimited(userID, nil)
}

// RevealUserSecretLimited resolves the target user and builds the reveal from
// one config snapshot. allow (if non-nil) is called with the user ID and the
// revision of exactly the secret that would be disclosed, before any secret
// material is built; returning false aborts with ErrRevealRateLimited. Using a
// single snapshot means a concurrent secret change cannot make the caller
// rate-limit one secret and disclose another. With no users configured there
// is nothing to disclose and allow is not called.
func (s *Service) RevealUserSecretLimited(userID string, allow func(id, revision string) bool) (RevealData, error) {
	cfg, err := s.snapshotForReveal()
	if err != nil {
		return RevealData{}, err
	}
	target, err := resolveRevealTarget(cfg, userID)
	if err != nil {
		return RevealData{}, err
	}
	if target.ID == "" {
		// No users configured (e.g. the last one was deleted): nothing to
		// disclose, but the UI still gets connection metadata.
		return RevealData{
			DirectHost: revealDirectHost(cfg),
			DirectPort: cfg.DirectPort,
			TlsDomain:  cfg.TlsDomain,
			Users:      []UserRevealData{},
		}, nil
	}
	if allow != nil && !allow(target.ID, revealRevision(target.Secret)) {
		return RevealData{}, ErrRevealRateLimited
	}

	// Build links from a config scoped to the target only: other users'
	// secrets and the global legacy rotation secret (accepted for every client
	// until it expires, owned by no user) never enter a per-user reveal.
	scoped := cfg
	scoped.LegacySecret = ""
	if len(cfg.Users) > 0 {
		scoped.Users = []TelegramUser{target}
	}
	data, err := BuildTgLinks(scoped, target.Secret)
	if err != nil {
		return RevealData{}, err
	}
	data.UserID = target.ID
	data.UserRemark = target.Remark
	return data, nil
}

func DefaultEgressValidator(device string) error {
	if device == "" {
		return nil
	}
	iface, err := net.InterfaceByName(device)
	if err != nil {
		return fmt.Errorf("interface %s not found: %w", device, err)
	}
	if iface.Flags&net.FlagUp == 0 {
		return fmt.Errorf("interface %s is down", device)
	}
	addrs, err := iface.Addrs()
	if err != nil || len(addrs) == 0 {
		return fmt.Errorf("interface %s has no IP addresses", device)
	}
	return nil
}

func defaultRuntimeDCProbe(device string) bool {
	conn, err := dialWithDevice("tcp", "149.154.175.50:443", device, 2*time.Second)
	if err != nil {
		return false
	}
	_ = conn.Close()
	return true
}

func defaultTproxyValidator(stagingDir string) error {
	cfgPath := filepath.Join(stagingDir, "config.json")
	if !fileExists(cfgPath) {
		cfgPath = filepath.Join(stagingDir, "config.json.candidate")
	}
	if !fileExists(cfgPath) {
		return fmt.Errorf("configuration file not found in %s", stagingDir)
	}
	profPath := filepath.Join(stagingDir, "profiles.json")
	if !fileExists(profPath) {
		profPath = filepath.Join(stagingDir, "profiles.json.candidate")
	}
	return validateTproxyFiles(cfgPath, profPath)
}

func fileExists(p string) bool {
	st, err := os.Stat(p)
	return err == nil && !st.IsDir()
}
