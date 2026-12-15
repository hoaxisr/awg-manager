package warpscout

import (
	"encoding/base64"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/signature"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// FileName — файл модуля в dataDir. Отдельно от settings.json: секреты
// учётной записи не должны попадать в снимки настроек.
const FileName = "warpscout.json"

// maxHistory — сколько записей журнала автоподмен храним.
const maxHistory = 50

// maxCheckSamples — сколько точек живой серии проверок держим в памяти на профиль.
const maxCheckSamples = 40

// Cipher шифрует секреты на диске (storage.DeviceCipher).
type Cipher interface {
	Encrypt(plaintext string) (string, error)
	Decrypt(token string) (string, error)
}

type accountDisk struct {
	ID                string    `json:"id"`
	TokenCipher       string    `json:"tokenCipher"`
	PrivateKeyCipher  string    `json:"privateKeyCipher"`
	LicenseCipher     string    `json:"licenseCipher,omitempty"`
	PublicKey         string    `json:"publicKey"`
	PeerPublicKey     string    `json:"peerPublicKey"`
	AddressV4         string    `json:"addressV4"`
	AddressV6         string    `json:"addressV6,omitempty"`
	ClientID          string    `json:"clientId,omitempty"`
	AccountType       string    `json:"accountType,omitempty"`
	WarpPlus          bool      `json:"warpPlus"`
	LicenseUnverified bool      `json:"licenseUnverified,omitempty"`
	Imported          bool      `json:"imported,omitempty"`
	CreatedAt         time.Time `json:"createdAt"`
}

// tunnelAccountDisk — учётная запись, заведённая под один туннель.
type tunnelAccountDisk struct {
	accountDisk
	TunnelMode TargetMode `json:"tunnelMode"`
	TunnelID   string     `json:"tunnelId"`
}

type masqueAccountDisk struct {
	ID               string    `json:"id"`
	TokenCipher      string    `json:"tokenCipher"`
	PrivateKeyCipher string    `json:"privateKeyCipher"`
	LicenseCipher    string    `json:"licenseCipher,omitempty"`
	EndpointPubKey   string    `json:"endpointPubKey"`
	EndpointV4       string    `json:"endpointV4"`
	EndpointV6       string    `json:"endpointV6,omitempty"`
	EndpointH2V4     string    `json:"endpointH2V4"`
	EndpointH2V6     string    `json:"endpointH2V6,omitempty"`
	AddressV4        string    `json:"addressV4"`
	AddressV6        string    `json:"addressV6,omitempty"`
	AccountType      string    `json:"accountType,omitempty"`
	WarpPlus         bool      `json:"warpPlus"`
	CreatedAt        time.Time `json:"createdAt"`
}

type masqueTunnelDisk struct {
	ID           string            `json:"id"`
	Name         string            `json:"name"`
	Enabled      bool              `json:"enabled"`
	DefaultRoute *bool             `json:"defaultRoute,omitempty"`
	OpkgIndex    int               `json:"opkgIndex"`
	Iface        string            `json:"iface"`
	NDMSName     string            `json:"ndmsName"`
	NDMSDesc     string            `json:"ndmsDesc"`
	AddressV4    string            `json:"addressV4"`
	Endpoint     string            `json:"endpoint"`
	Masque       MasqueParams      `json:"masque"`
	Account      masqueAccountDisk `json:"account"`
	CreatedAt    time.Time         `json:"createdAt"`
}

type fileState struct {
	SchemaVersion int          `json:"schemaVersion"`
	Account       *accountDisk `json:"account,omitempty"`
	InnerAccount  *accountDisk `json:"innerAccount,omitempty"`
	// TunnelAccounts — по записи на каждый созданный туннель: общий ключ
	// у нескольких туннелей Cloudflare не обслуживает (#1192).
	TunnelAccounts []tunnelAccountDisk     `json:"tunnelAccounts,omitempty"`
	MasqueAccount  *masqueAccountDisk      `json:"masqueAccount,omitempty"`
	MasqueTunnels  []masqueTunnelDisk      `json:"masqueTunnels,omitempty"`
	Config         Config                  `json:"config"`
	History        []SwapEvent             `json:"history,omitempty"`
	Stats          map[string]ProfileStats `json:"stats,omitempty"`
	Proton         *protonDisk             `json:"proton,omitempty"`
}

// Store — атомарное хранилище модуля.
type Store struct {
	path   string
	cipher Cipher

	// Frozen — «на диск сейчас писать нельзя»: каталог данных заменён (или
	// заменяется) восстановлением из резервной копии, и запись из памяти
	// затёрла бы восстановленный файл. nil — запись разрешена всегда.
	Frozen func() bool

	mu        sync.Mutex
	state     fileState
	acct      *Account // расшифрованная копия основного аккаунта
	innerAcct *Account // расшифрованная копия 2-го слота для WARP-in-WARP
	// tunnelAccts — расшифрованные записи туннелей; нерасшифрованные
	// остаются только на диске (как и основная после смены секрета).
	tunnelAccts   []TunnelAccount
	proton        *ProtonAccount // расшифрованная копия; nil при сменившемся секрете
	masqueAcct    *MasqueAccount
	masqueTunnels []MasqueTunnel
	testSaveHook  func() error
}

// ErrFrozen — запись отклонена: идёт восстановление из резервной копии.
var ErrFrozen = errors.New("warpscout: восстановление из резервной копии — запись отложена до перезапуска")

// NewStore открывает (или создаёт пустым) файл в dataDir.
func NewStore(dataDir string, cipher Cipher) (*Store, error) {
	s := &Store{path: filepath.Join(dataDir, FileName), cipher: cipher}
	if err := s.load(); err != nil {
		return nil, err
	}
	return s, nil
}

func (s *Store) load() error {
	s.state = fileState{SchemaVersion: 1, Config: DefaultConfig()}
	data, err := os.ReadFile(s.path)
	if err != nil {
		if errors.Is(err, os.ErrNotExist) {
			return nil
		}
		return fmt.Errorf("warpscout: read %s: %w", s.path, err)
	}
	var st fileState
	if err := json.Unmarshal(data, &st); err != nil {
		storage.QuarantineCorrupt(s.path, err)
		return nil
	}
	st.Config = normalizeConfig(st.Config)
	s.state = st
	if st.Account != nil {
		acct, err := s.decryptAccount(st.Account)
		if err != nil {
			// Секрет устройства сменился (восстановление на другом роутере):
			// учётка непригодна, но файл не трогаем — пусть перерегистрируют.
			s.acct = nil
		} else {
			s.acct = acct
		}
	}
	if st.InnerAccount != nil {
		inner, err := s.decryptAccount(st.InnerAccount)
		if err != nil {
			s.innerAcct = nil
		} else {
			s.innerAcct = inner
		}
	}
	s.proton = s.decryptProton(st.Proton)
	for i := range st.TunnelAccounts {
		d := &st.TunnelAccounts[i]
		if a, err := s.decryptAccount(&d.accountDisk); err == nil {
			s.tunnelAccts = append(s.tunnelAccts, TunnelAccount{Account: *a, TunnelMode: d.TunnelMode, TunnelID: d.TunnelID})
		}
	}
	if st.MasqueAccount != nil {
		if ma, err := s.decryptMasqueAccount(st.MasqueAccount); err == nil {
			s.masqueAcct = ma
		}
	}
	for i := range st.MasqueTunnels {
		d := &st.MasqueTunnels[i]
		defRoute := true
		if d.DefaultRoute != nil {
			defRoute = *d.DefaultRoute
		}
		ma, err := s.decryptMasqueAccount(&d.Account)
		if err != nil {
			// Ключ устройства (.warpscout-key) сменился или запись перенесена из бэкапа:
			// туннель оставляем видимым как «нечитаемый», чтобы его номер OpkgTun
			// удерживался в пуле и пользователь/cleanup могли удалить запись и NDMS OpkgTunN.
			s.masqueTunnels = append(s.masqueTunnels, MasqueTunnel{
				ID: d.ID, Name: d.Name, Enabled: false, DefaultRoute: defRoute, Unreadable: true,
				OpkgIndex: d.OpkgIndex, Iface: d.Iface, NDMSName: d.NDMSName, NDMSDesc: d.NDMSDesc,
				AddressV4: d.AddressV4, Endpoint: d.Endpoint, Masque: d.Masque,
				Account: MasqueAccount{
					ID:             d.Account.ID,
					EndpointPubKey: d.Account.EndpointPubKey,
					EndpointV4:     d.Account.EndpointV4,
					EndpointV6:     d.Account.EndpointV6,
					EndpointH2V4:   d.Account.EndpointH2V4,
					EndpointH2V6:   d.Account.EndpointH2V6,
					AddressV4:      d.Account.AddressV4,
					AddressV6:      d.Account.AddressV6,
					AccountType:    d.Account.AccountType,
					WarpPlus:       d.Account.WarpPlus,
					CreatedAt:      d.Account.CreatedAt,
				},
				CreatedAt: d.CreatedAt,
			})
			continue
		}
		s.masqueTunnels = append(s.masqueTunnels, MasqueTunnel{
			ID: d.ID, Name: d.Name, Enabled: d.Enabled, DefaultRoute: defRoute,
			OpkgIndex: d.OpkgIndex, Iface: d.Iface, NDMSName: d.NDMSName, NDMSDesc: d.NDMSDesc,
			AddressV4: d.AddressV4, Endpoint: d.Endpoint, Masque: d.Masque,
			Account: *ma, CreatedAt: d.CreatedAt,
		})
	}
	return nil
}

func (s *Store) decryptAccount(d *accountDisk) (*Account, error) {
	tok, err := s.cipher.Decrypt(d.TokenCipher)
	if err != nil {
		return nil, err
	}
	pk, err := s.cipher.Decrypt(d.PrivateKeyCipher)
	if err != nil {
		return nil, err
	}
	lic := ""
	if d.LicenseCipher != "" {
		lic, _ = s.cipher.Decrypt(d.LicenseCipher)
	}
	return &Account{
		ID: d.ID, Token: tok, PrivateKey: pk, License: lic,
		PublicKey: d.PublicKey, PeerPublicKey: d.PeerPublicKey,
		AddressV4: d.AddressV4, AddressV6: d.AddressV6, ClientID: d.ClientID,
		AccountType: d.AccountType, WarpPlus: d.WarpPlus,
		LicenseUnverified: d.LicenseUnverified,
		HasToken:          d.ID != "" && tok != "", Imported: d.Imported,
		CreatedAt: d.CreatedAt,
	}, nil
}

func (s *Store) setTestSaveHook(fn func() error) {
	s.mu.Lock()
	s.testSaveHook = fn
	s.mu.Unlock()
}

func (s *Store) saveLocked() error {
	if s.Frozen != nil && s.Frozen() {
		return ErrFrozen
	}
	if s.testSaveHook != nil {
		if err := s.testSaveHook(); err != nil {
			return err
		}
	}
	data, err := json.MarshalIndent(s.state, "", "  ")
	if err != nil {
		return err
	}
	return storage.AtomicWritePerm(s.path, data, 0o600)
}

// Account — копия учётной записи или nil.
func (s *Store) Account() *Account {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.acct == nil {
		return nil
	}
	c := *s.acct
	return &c
}

// AccountUnreadable — запись на диске есть, но не расшифровывается.
func (s *Store) AccountUnreadable() bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.state.Account != nil && s.acct == nil
}

func (s *Store) encryptAccount(a *Account) (*accountDisk, error) {
	tok, err := s.cipher.Encrypt(a.Token)
	if err != nil {
		return nil, fmt.Errorf("encrypt token: %w", err)
	}
	pk, err := s.cipher.Encrypt(a.PrivateKey)
	if err != nil {
		return nil, fmt.Errorf("encrypt private key: %w", err)
	}
	lic := ""
	if a.License != "" {
		if lic, err = s.cipher.Encrypt(a.License); err != nil {
			return nil, fmt.Errorf("encrypt license: %w", err)
		}
	}
	return &accountDisk{
		ID: a.ID, TokenCipher: tok, PrivateKeyCipher: pk, LicenseCipher: lic,
		PublicKey: a.PublicKey, PeerPublicKey: a.PeerPublicKey,
		AddressV4: a.AddressV4, AddressV6: a.AddressV6, ClientID: a.ClientID,
		AccountType: a.AccountType, WarpPlus: a.WarpPlus, LicenseUnverified: a.LicenseUnverified, Imported: a.Imported, CreatedAt: a.CreatedAt,
	}, nil
}

// SetAccount шифрует и сохраняет учётную запись (nil — удалить).
func (s *Store) SetAccount(a *Account) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if a == nil {
		s.state.Account = nil
		s.acct = nil
		return s.saveLocked()
	}
	c := *a
	c.HasToken = c.ID != "" && c.Token != ""
	d, err := s.encryptAccount(&c)
	if err != nil {
		return err
	}
	s.state.Account = d
	s.acct = &c
	return s.saveLocked()
}

// InnerAccount — копия второго слота WARP (для WARP-in-WARP) или nil.
func (s *Store) InnerAccount() *Account {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.innerAcct == nil {
		return nil
	}
	c := *s.innerAcct
	return &c
}

// SetInnerAccount шифрует и сохраняет второй слот WARP для WARP-in-WARP (nil — удалить).
func (s *Store) SetInnerAccount(a *Account) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if a == nil {
		s.state.InnerAccount = nil
		s.innerAcct = nil
		return s.saveLocked()
	}
	c := *a
	c.HasToken = c.ID != "" && c.Token != ""
	d, err := s.encryptAccount(&c)
	if err != nil {
		return err
	}
	s.state.InnerAccount = d
	s.innerAcct = &c
	return s.saveLocked()
}

// TunnelAccounts — копии учётных записей, заведённых под туннели.
func (s *Store) TunnelAccounts() []TunnelAccount {
	s.mu.Lock()
	defer s.mu.Unlock()
	return append([]TunnelAccount(nil), s.tunnelAccts...)
}

// AddTunnelAccount шифрует и сохраняет учётную запись туннеля.
func (s *Store) AddTunnelAccount(ta TunnelAccount) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	d, err := s.encryptAccount(&ta.Account)
	if err != nil {
		return err
	}
	s.state.TunnelAccounts = append(s.state.TunnelAccounts,
		tunnelAccountDisk{accountDisk: *d, TunnelMode: ta.TunnelMode, TunnelID: ta.TunnelID})
	s.tunnelAccts = append(s.tunnelAccts, ta)
	return s.saveLocked()
}

// RemoveTunnelAccount забывает учётную запись туннеля по её публичному ключу.
func (s *Store) RemoveTunnelAccount(publicKey string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	disk := s.state.TunnelAccounts[:0]
	for _, d := range s.state.TunnelAccounts {
		if d.PublicKey != publicKey {
			disk = append(disk, d)
		}
	}
	s.state.TunnelAccounts = disk
	mem := s.tunnelAccts[:0]
	for _, a := range s.tunnelAccts {
		if a.PublicKey != publicKey {
			mem = append(mem, a)
		}
	}
	s.tunnelAccts = mem
	return s.saveLocked()
}

// DataDir возвращает каталог хранения warpscout.json.
func (s *Store) DataDir() string {
	return filepath.Dir(s.path)
}

func (s *Store) encryptMasqueAccount(a *MasqueAccount) (*masqueAccountDisk, error) {
	tok, err := s.cipher.Encrypt(a.Token)
	if err != nil {
		return nil, fmt.Errorf("encrypt masque token: %w", err)
	}
	pk, err := s.cipher.Encrypt(a.PrivateKey)
	if err != nil {
		return nil, fmt.Errorf("encrypt masque private key: %w", err)
	}
	lic := ""
	if a.License != "" {
		if lic, err = s.cipher.Encrypt(a.License); err != nil {
			return nil, fmt.Errorf("encrypt masque license: %w", err)
		}
	}
	return &masqueAccountDisk{
		ID: a.ID, TokenCipher: tok, PrivateKeyCipher: pk, LicenseCipher: lic,
		EndpointPubKey: a.EndpointPubKey, EndpointV4: a.EndpointV4, EndpointV6: a.EndpointV6,
		EndpointH2V4: a.EndpointH2V4, EndpointH2V6: a.EndpointH2V6,
		AddressV4: a.AddressV4, AddressV6: a.AddressV6,
		AccountType: a.AccountType, WarpPlus: a.WarpPlus, CreatedAt: a.CreatedAt,
	}, nil
}

func (s *Store) decryptMasqueAccount(d *masqueAccountDisk) (*MasqueAccount, error) {
	tok, err := s.cipher.Decrypt(d.TokenCipher)
	if err != nil {
		return nil, err
	}
	pk, err := s.cipher.Decrypt(d.PrivateKeyCipher)
	if err != nil {
		return nil, err
	}
	lic := ""
	if d.LicenseCipher != "" {
		lic, _ = s.cipher.Decrypt(d.LicenseCipher)
	}
	return &MasqueAccount{
		ID: d.ID, Token: tok, PrivateKey: pk, License: lic,
		EndpointPubKey: d.EndpointPubKey, EndpointV4: d.EndpointV4, EndpointV6: d.EndpointV6,
		EndpointH2V4: d.EndpointH2V4, EndpointH2V6: d.EndpointH2V6,
		AddressV4: d.AddressV4, AddressV6: d.AddressV6,
		AccountType: d.AccountType, WarpPlus: d.WarpPlus,
		HasToken: d.ID != "" && tok != "", CreatedAt: d.CreatedAt,
	}, nil
}

// MasqueAccount — копия основной учётной записи MASQUE (или nil).
func (s *Store) MasqueAccount() *MasqueAccount {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.masqueAcct == nil {
		return nil
	}
	c := *s.masqueAcct
	return &c
}

// MasqueAccountUnreadable — основная запись MASQUE на диске есть, но не расшифровывается.
func (s *Store) MasqueAccountUnreadable() bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.state.MasqueAccount != nil && s.masqueAcct == nil
}

// SaveMasqueAccount шифрует и сохраняет основную учётную запись MASQUE (nil — удалить).
func (s *Store) SaveMasqueAccount(a *MasqueAccount) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	prevDisk := s.state.MasqueAccount
	prevMem := s.masqueAcct
	if a == nil {
		s.state.MasqueAccount = nil
		s.masqueAcct = nil
		if err := s.saveLocked(); err != nil {
			s.state.MasqueAccount = prevDisk
			s.masqueAcct = prevMem
			return err
		}
		return nil
	}
	c := *a
	c.HasToken = c.ID != "" && c.Token != ""
	d, err := s.encryptMasqueAccount(&c)
	if err != nil {
		return err
	}
	s.state.MasqueAccount = d
	s.masqueAcct = &c
	if err := s.saveLocked(); err != nil {
		s.state.MasqueAccount = prevDisk
		s.masqueAcct = prevMem
		return err
	}
	return nil
}

// MasqueTunnels возвращает копию всех сохранённых MASQUE-туннелей.
func (s *Store) MasqueTunnels() []MasqueTunnel {
	s.mu.Lock()
	defer s.mu.Unlock()
	return append([]MasqueTunnel(nil), s.masqueTunnels...)
}

// GetMasqueTunnel возвращает копию MASQUE-туннеля по ID.
func (s *Store) GetMasqueTunnel(id string) (*MasqueTunnel, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	for _, t := range s.masqueTunnels {
		if t.ID == id {
			c := t
			return &c, true
		}
	}
	return nil, false
}

// SaveMasqueTunnel создаёт или обновляет запись MASQUE-туннеля.
func (s *Store) SaveMasqueTunnel(t MasqueTunnel) error {
	if t.Unreadable {
		return fmt.Errorf("%w: секреты MASQUE-туннеля %q не расшифрованы — удалите и создайте его заново", ErrInvalidInput, t.ID)
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	acctCopy := t.Account
	acctCopy.HasToken = acctCopy.ID != "" && acctCopy.Token != ""
	dAcct, err := s.encryptMasqueAccount(&acctCopy)
	if err != nil {
		return err
	}
	defRoute := t.DefaultRoute
	diskRec := masqueTunnelDisk{
		ID: t.ID, Name: t.Name, Enabled: t.Enabled, DefaultRoute: &defRoute,
		OpkgIndex: t.OpkgIndex, Iface: t.Iface, NDMSName: t.NDMSName, NDMSDesc: t.NDMSDesc,
		AddressV4: t.AddressV4, Endpoint: t.Endpoint, Masque: t.Masque,
		Account: *dAcct, CreatedAt: t.CreatedAt,
	}
	t.Account = acctCopy
	prevDisk := append([]masqueTunnelDisk(nil), s.state.MasqueTunnels...)
	prevMem := append([]MasqueTunnel(nil), s.masqueTunnels...)

	updated := false
	for i := range s.state.MasqueTunnels {
		if s.state.MasqueTunnels[i].ID == t.ID {
			s.state.MasqueTunnels[i] = diskRec
			updated = true
			break
		}
	}
	if !updated {
		s.state.MasqueTunnels = append(s.state.MasqueTunnels, diskRec)
	}
	memUpdated := false
	for i := range s.masqueTunnels {
		if s.masqueTunnels[i].ID == t.ID {
			s.masqueTunnels[i] = t
			memUpdated = true
			break
		}
	}
	if !memUpdated {
		s.masqueTunnels = append(s.masqueTunnels, t)
	}
	if err := s.saveLocked(); err != nil {
		s.state.MasqueTunnels = prevDisk
		s.masqueTunnels = prevMem
		return err
	}
	return nil
}

// DeleteMasqueTunnel удаляет запись MASQUE-туннеля.
func (s *Store) DeleteMasqueTunnel(id string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	prevDisk := append([]masqueTunnelDisk(nil), s.state.MasqueTunnels...)
	prevMem := append([]MasqueTunnel(nil), s.masqueTunnels...)

	disk := s.state.MasqueTunnels[:0]
	for _, d := range s.state.MasqueTunnels {
		if d.ID != id {
			disk = append(disk, d)
		}
	}
	s.state.MasqueTunnels = disk
	mem := s.masqueTunnels[:0]
	for _, t := range s.masqueTunnels {
		if t.ID != id {
			mem = append(mem, t)
		}
	}
	s.masqueTunnels = mem
	if err := s.saveLocked(); err != nil {
		s.state.MasqueTunnels = prevDisk
		s.masqueTunnels = prevMem
		return err
	}
	return nil
}

// Config — копия конфигурации.
func (s *Store) Config() Config {
	s.mu.Lock()
	defer s.mu.Unlock()
	return cloneConfig(s.state.Config)
}

// SetConfig транзакционно сохраняет уже провалидированную конфигурацию,
// откатывая состояние в памяти при ошибке записи на диск.
func (s *Store) SetConfig(c Config) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	prev := cloneConfig(s.state.Config)
	s.state.Config = cloneConfig(normalizeConfig(c))
	if err := s.saveLocked(); err != nil {
		s.state.Config = prev
		return err
	}
	return nil
}

// SetAWG транзакционно обновляет только параметры обфускации Config.AWG,
// не затрагивая параллельно изменённые профили, режим или маршрут сканера.
func (s *Store) SetAWG(awg AWGParams) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	prev := s.state.Config.AWG
	s.state.Config.AWG = normalizeAWGParams(awg)
	if err := s.saveLocked(); err != nil {
		s.state.Config.AWG = prev
		return err
	}
	return nil
}

// SyncProfileTargetName обновляет имя профиля автопилота, если оно совпадало
// со старым названием целевого туннеля (не перезапуская горутины сторожей).
func (s *Store) SyncProfileTargetName(mode TargetMode, targetID, oldName, newName string) (bool, error) {
	if oldName == "" || newName == "" || oldName == newName {
		return false, nil
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	changed := false
	for i := range s.state.Config.Profiles {
		p := &s.state.Config.Profiles[i]
		if p.TargetMode == mode && p.TargetID == targetID && p.Name == oldName {
			p.Name = newName
			changed = true
		}
	}
	if !changed {
		return false, nil
	}
	return true, s.saveLocked()
}

// History — копия журнала автоподмен (новые первыми).
func (s *Store) History() []SwapEvent {
	s.mu.Lock()
	defer s.mu.Unlock()
	return append([]SwapEvent(nil), s.state.History...)
}

// AppendHistory добавляет запись в начало журнала.
func (s *Store) AppendHistory(ev SwapEvent) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.state.History = append([]SwapEvent{ev}, s.state.History...)
	if len(s.state.History) > maxHistory {
		s.state.History = s.state.History[:maxHistory]
	}
	return s.saveLocked()
}

// ClearHistory транзакционно очищает журнал автоподмен, откатывая память при сбое записи.
func (s *Store) ClearHistory() error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.state.History) == 0 {
		return nil
	}
	prev := s.state.History
	s.state.History = nil
	if err := s.saveLocked(); err != nil {
		s.state.History = prev
		return err
	}
	return nil
}

// Stats — копия сохранённой статистики профилей с диска.
func (s *Store) Stats() map[string]ProfileStats {
	s.mu.Lock()
	defer s.mu.Unlock()
	out := make(map[string]ProfileStats, len(s.state.Stats))
	for k, v := range s.state.Stats {
		out[k] = cloneProfileStats(v, false)
	}
	return out
}

// SaveStats сохраняет на диск агрегированную статистику профилей (без живых Samples).
func (s *Store) SaveStats(stats map[string]ProfileStats) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(stats) == 0 {
		s.state.Stats = nil
		return s.saveLocked()
	}
	clean := make(map[string]ProfileStats, len(stats))
	for k, v := range stats {
		if k == "" {
			continue
		}
		clean[k] = cloneProfileStats(v, false)
	}
	s.state.Stats = clean
	return s.saveLocked()
}

func cloneProfileStats(in ProfileStats, withSamples bool) ProfileStats {
	out := in
	if len(in.Colos) > 0 {
		out.Colos = make(map[string]int, len(in.Colos))
		for k, v := range in.Colos {
			out.Colos[k] = v
		}
	} else {
		out.Colos = nil
	}
	if withSamples && len(in.Samples) > 0 {
		out.Samples = append([]CheckSample(nil), in.Samples...)
	} else {
		out.Samples = nil
	}
	return out
}

// DefaultConfig — стартовая конфигурация.
func DefaultConfig() Config {
	autoRename := true
	return Config{
		ProfileMode: ProfileModeSingle,
		AutoRename:  &autoRename,
		Profiles:    []Profile{},
		AWG: AWGParams{
			SignatureProfile: "quic_initial",
			Jc:               4,
			Jmin:             40,
			Jmax:             70,
		},
	}
}

// DefaultFilters — фильтры по умолчанию: без московских узлов.
func DefaultFilters() Filters {
	return Filters{
		Protocol:         ProtocolAWG,
		ExcludeColos:     []string{"DME", "LED"},
		AllowedCountries: []string{},
		MaxRTTMs:         0,
	}
}

// maxFilterPorts — потолок списка портов фильтра: штатный набор WARP — 54.
const maxFilterPorts = 256

// maxProfileSec — потолок интервала проверки и cooldown (сутки); тот же, что
// у полей формы. Без него значение из API переполняло time.Duration.
const maxProfileSec = 86400

func normalizeFilters(f Filters) Filters {
	switch f.Protocol {
	case ProtocolWG, ProtocolMasque:
		f.Adaptive = false
	default:
		f.Protocol = ProtocolAWG
	}
	if !f.Adaptive {
		f.SearchSeconds = 0
	} else {
		f.SearchSeconds = adaptiveSearchSeconds(f)
	}
	switch strings.ToLower(strings.TrimSpace(f.MasqueTransport)) {
	case MasqueTransportHTTP3:
		f.MasqueTransport = MasqueTransportHTTP3
	case MasqueTransportHTTP2:
		f.MasqueTransport = MasqueTransportHTTP2
	case MasqueTransportAuto:
		f.MasqueTransport = MasqueTransportAuto
	default:
		f.MasqueTransport = ""
	}
	if strings.TrimSpace(f.MasqueSNIPreset) != "" {
		c := signature.CanonicalHostPreset(f.MasqueSNIPreset)
		if c == "" || c == signature.HostPresetDefault {
			f.MasqueSNIPreset = ""
		} else {
			f.MasqueSNIPreset = c
		}
	} else {
		f.MasqueSNIPreset = ""
	}
	f.MasqueSNI = strings.TrimSpace(f.MasqueSNI)
	f.ExcludeColos = normCodes(f.ExcludeColos)
	f.AllowedCountries = normCodes(f.AllowedCountries)
	if f.MaxRTTMs < 0 {
		f.MaxRTTMs = 0
	}
	if f.MaxCandidates < 0 {
		f.MaxCandidates = 0
	}
	ports := f.Ports[:0:0]
	for _, p := range f.Ports {
		if p > 0 && p < 65536 {
			ports = append(ports, p)
		}
	}
	if len(ports) > maxFilterPorts {
		ports = ports[:maxFilterPorts]
	}
	f.Ports = ports
	return f
}

func normalizeProfile(p Profile) Profile {
	p.Name = strings.TrimSpace(p.Name)
	p.TargetID = strings.TrimSpace(p.TargetID)
	p.Filters = normalizeFilters(p.Filters)
	if p.CheckIntervalSec <= 0 {
		p.CheckIntervalSec = 60
	}
	if p.CheckIntervalSec < 15 {
		p.CheckIntervalSec = 15
	}
	if p.CheckIntervalSec > maxProfileSec {
		p.CheckIntervalSec = maxProfileSec
	}
	if p.FailThreshold <= 0 {
		p.FailThreshold = 2
	}
	if p.CooldownSec <= 0 {
		p.CooldownSec = 120
	}
	if p.CooldownSec > maxProfileSec {
		p.CooldownSec = maxProfileSec
	}
	if p.Provider == ProviderProton {
		p.Filters.ExcludeColos = nil // дата-центры Cloudflare к Proton не относятся
	}
	if p.Provider != ProviderProton {
		p.Provider = ""
	}
	return p
}

func normalizeAWGParams(a AWGParams) AWGParams {
	if a.Jc < 0 {
		a.Jc = 0
	}
	if a.Jc > 128 {
		a.Jc = 128
	}
	if a.Jmin < 0 {
		a.Jmin = 0
	}
	if a.Jmax < a.Jmin {
		a.Jmax = a.Jmin
	}
	if a.Jmax > 1280 {
		a.Jmax = 1280
	}
	if a.SignatureProfile == "" {
		a.SignatureProfile = "none"
	}
	return a
}

func normalizeConfig(c Config) Config {
	if c.ProfileMode != ProfileModeMulti {
		c.ProfileMode = ProfileModeSingle
	}
	c.ScanInterface = sanitizeIfaceName(c.ScanInterface)
	autoRename := c.TunnelAutoRename()
	c.AutoRename = &autoRename
	if c.Profiles == nil {
		c.Profiles = []Profile{}
	}
	for i := range c.Profiles {
		c.Profiles[i] = normalizeProfile(c.Profiles[i])
	}
	c.AWG = normalizeAWGParams(c.AWG)
	// Режим single: включённым может остаться только активный профиль.
	if c.ProfileMode == ProfileModeSingle {
		active := c.ActiveProfileID
		if active == "" {
			for _, p := range c.Profiles {
				if p.Enabled {
					active = p.ID
					break
				}
			}
		}
		found := false
		for i := range c.Profiles {
			if c.Profiles[i].ID == active {
				found = true
			} else {
				c.Profiles[i].Enabled = false
			}
		}
		if !found {
			active = ""
		}
		c.ActiveProfileID = active
	}
	return c
}

func cloneConfig(c Config) Config {
	out := c
	if c.AutoRename != nil {
		b := *c.AutoRename
		out.AutoRename = &b
	}
	out.Profiles = make([]Profile, len(c.Profiles))
	for i, p := range c.Profiles {
		cp := p
		cp.Filters.ExcludeColos = append([]string{}, p.Filters.ExcludeColos...)
		cp.Filters.AllowedCountries = append([]string{}, p.Filters.AllowedCountries...)
		cp.Filters.Ports = append([]int(nil), p.Filters.Ports...)
		out.Profiles[i] = cp
	}
	return out
}

func normCodes(in []string) []string {
	out := []string{}
	seen := map[string]bool{}
	for _, v := range in {
		v = strings.ToUpper(strings.TrimSpace(v))
		if v == "" || len(v) > 8 || seen[v] {
			continue
		}
		seen[v] = true
		out = append(out, v)
	}
	return out
}

func sanitizeIfaceName(s string) string {
	s = strings.TrimSpace(s)
	if len(s) == 0 || len(s) > 32 {
		return ""
	}
	for _, r := range s {
		ok := (r >= 'a' && r <= 'z') || (r >= 'A' && r <= 'Z') || (r >= '0' && r <= '9') || r == '-' || r == '_' || r == '.'
		if !ok {
			return ""
		}
	}
	return s
}

func decodeB64(s string) []byte {
	b, err := base64.StdEncoding.DecodeString(strings.TrimSpace(s))
	if err != nil {
		return nil
	}
	return b
}
