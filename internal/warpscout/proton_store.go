package warpscout

import (
	"encoding/json"
	"fmt"
	"strings"
	"time"
)

type protonAccountDisk struct {
	ID               string    `json:"id"`
	PrivateKeyCipher string    `json:"privateKeyCipher"`
	SessionCipher    string    `json:"sessionCipher,omitempty"`
	PublicKey        string    `json:"publicKey"`
	AddressV4        string    `json:"addressV4"`
	DNSV4            string    `json:"dnsV4"`
	SessionCreatedAt time.Time `json:"sessionCreatedAt,omitempty"`
	CertExpiration   time.Time `json:"certExpiration,omitempty"`
	CertRefresh      time.Time `json:"certRefresh,omitempty"`
	CreatedAt        time.Time `json:"createdAt"`
}

func (s *Store) encryptProtonAccount(a *ProtonAccount) (*protonAccountDisk, error) {
	pk, err := s.cipher.Encrypt(a.PrivateKey)
	if err != nil {
		return nil, fmt.Errorf("encrypt proton private key: %w", err)
	}
	sess := ""
	if len(a.Session) > 0 {
		sess, err = s.cipher.Encrypt(string(a.Session))
		if err != nil {
			return nil, fmt.Errorf("encrypt proton session: %w", err)
		}
	}
	return &protonAccountDisk{
		ID:               a.ID,
		PrivateKeyCipher: pk,
		SessionCipher:    sess,
		PublicKey:        a.PublicKey,
		AddressV4:        a.AddressV4,
		DNSV4:            a.DNSV4,
		SessionCreatedAt: a.SessionCreatedAt,
		CertExpiration:   a.CertExpiration,
		CertRefresh:      a.CertRefresh,
		CreatedAt:        a.CreatedAt,
	}, nil
}

func (s *Store) decryptProtonAccount(d *protonAccountDisk) (*ProtonAccount, error) {
	pk, err := s.cipher.Decrypt(d.PrivateKeyCipher)
	if err != nil {
		return nil, err
	}
	var sess json.RawMessage
	if d.SessionCipher != "" {
		raw, err := s.cipher.Decrypt(d.SessionCipher)
		if err != nil {
			return nil, err
		}
		sess = json.RawMessage(raw)
	}
	addr := d.AddressV4
	if addr == "" {
		addr = ProtonDefaultIPv4
	}
	dns := d.DNSV4
	if dns == "" {
		dns = ProtonDefaultDNS
	}
	return &ProtonAccount{
		ID:               d.ID,
		PrivateKey:       pk,
		PublicKey:        d.PublicKey,
		AddressV4:        addr,
		DNSV4:            dns,
		Session:          sess,
		SessionCreatedAt: d.SessionCreatedAt,
		CertExpiration:   d.CertExpiration,
		CertRefresh:      d.CertRefresh,
		CreatedAt:        d.CreatedAt,
	}, nil
}

func cloneProtonAccount(a *ProtonAccount) *ProtonAccount {
	if a == nil {
		return nil
	}
	cp := *a
	if len(a.Session) > 0 {
		cp.Session = append(json.RawMessage(nil), a.Session...)
	}
	return &cp
}

// ProtonAccount возвращает копию учётной записи ProtonVPN или nil.
func (s *Store) ProtonAccount() *ProtonAccount {
	s.mu.Lock()
	defer s.mu.Unlock()
	return cloneProtonAccount(s.protonAcct)
}

// ProtonAccountUnreadable сообщает, что запись на диске есть, но не расшифровывается.
func (s *Store) ProtonAccountUnreadable() bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.state.ProtonAccount != nil && s.protonAcct == nil
}

// SetProtonAccount шифрует и сохраняет учётную запись ProtonVPN (nil — удалить).
func (s *Store) SetProtonAccount(a *ProtonAccount) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	if a == nil {
		prevDisk, prevMem := s.state.ProtonAccount, s.protonAcct
		s.state.ProtonAccount = nil
		s.protonAcct = nil
		if err := s.saveLocked(); err != nil {
			s.state.ProtonAccount, s.protonAcct = prevDisk, prevMem
			return err
		}
		return nil
	}
	d, err := s.encryptProtonAccount(a)
	if err != nil {
		return err
	}
	prevDisk, prevMem := s.state.ProtonAccount, s.protonAcct
	s.state.ProtonAccount = d
	s.protonAcct = cloneProtonAccount(a)
	if err := s.saveLocked(); err != nil {
		s.state.ProtonAccount, s.protonAcct = prevDisk, prevMem
		return err
	}
	return nil
}

// ProtonServers возвращает кэшированный список серверов ProtonVPN и время обновления.
func (s *Store) ProtonServers() ([]ProtonServer, time.Time) {
	servers, at, _, _ := s.ProtonServersWithPing()
	return servers, at
}

// ProtonServersWithPing возвращает кэшированный список серверов ProtonVPN,
// время загрузки списка, интерфейс и время последнего замера пинга.
func (s *Store) ProtonServersWithPing() ([]ProtonServer, time.Time, string, time.Time) {
	s.mu.Lock()
	defer s.mu.Unlock()
	out := make([]ProtonServer, len(s.state.ProtonServers))
	copy(out, s.state.ProtonServers)
	return out, s.state.ProtonServersAt, s.state.ProtonPingIface, s.state.ProtonPingAt
}

// SetProtonServers сохраняет кэш серверов ProtonVPN и сбрасывает метаданные замера пинга.
func (s *Store) SetProtonServers(servers []ProtonServer, at time.Time) error {
	return s.SetProtonServersWithPing(servers, at, "", time.Time{})
}

// SetProtonServersWithPing атомарно сохраняет кэш серверов ProtonVPN и метаданные замера пинга.
func (s *Store) SetProtonServersWithPing(servers []ProtonServer, at time.Time, pingIface string, pingAt time.Time) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	prev, prevAt := s.state.ProtonServers, s.state.ProtonServersAt
	prevPingIface, prevPingAt := s.state.ProtonPingIface, s.state.ProtonPingAt
	cp := make([]ProtonServer, len(servers))
	copy(cp, servers)
	s.state.ProtonServers = cp
	s.state.ProtonServersAt = at
	s.state.ProtonPingIface = pingIface
	s.state.ProtonPingAt = pingAt
	if err := s.saveLocked(); err != nil {
		s.state.ProtonServers, s.state.ProtonServersAt = prev, prevAt
		s.state.ProtonPingIface, s.state.ProtonPingAt = prevPingIface, prevPingAt
		return err
	}
	return nil
}

// ApplyProtonPings применяет результаты замера RTT к текущему кэшу серверов,
// пересортировывает его по рейтингу и сохраняет на диск. Если кэш пуст или
// список серверов успел обновиться (expectedServersAt не совпал), возвращает applied=false.
func (s *Store) ApplyProtonPings(pings map[string]int, pingIface string, pingAt, expectedServersAt time.Time) (bool, error) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if len(s.state.ProtonServers) == 0 {
		return false, nil
	}
	if !expectedServersAt.IsZero() && !s.state.ProtonServersAt.Equal(expectedServersAt) {
		return false, nil
	}
	prev := s.state.ProtonServers
	prevPingIface, prevPingAt := s.state.ProtonPingIface, s.state.ProtonPingAt
	cp := make([]ProtonServer, len(s.state.ProtonServers))
	copy(cp, s.state.ProtonServers)
	if applyProtonPingMap(cp, pings) == 0 {
		return false, nil
	}
	sortProtonServers(cp)
	s.state.ProtonServers = cp
	s.state.ProtonPingIface = pingIface
	s.state.ProtonPingAt = pingAt
	if err := s.saveLocked(); err != nil {
		s.state.ProtonServers = prev
		s.state.ProtonPingIface, s.state.ProtonPingAt = prevPingIface, prevPingAt
		return false, err
	}
	return true, nil
}

// ProtonTunnels возвращает копию записей о созданных ProtonVPN-туннелях.
func (s *Store) ProtonTunnels() []ProtonTunnelRecord {
	s.mu.Lock()
	defer s.mu.Unlock()
	out := make([]ProtonTunnelRecord, len(s.state.ProtonTunnels))
	copy(out, s.state.ProtonTunnels)
	return out
}

// FindProtonTunnel ищет запись ProtonVPN-туннеля по (mode, id).
func (s *Store) FindProtonTunnel(mode TargetMode, id string) (ProtonTunnelRecord, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	for _, rec := range s.state.ProtonTunnels {
		if rec.TunnelMode == mode && rec.TunnelID == id {
			return rec, true
		}
	}
	return ProtonTunnelRecord{}, false
}

// UpsertProtonTunnel добавляет или обновляет запись о ProtonVPN-туннеле.
func (s *Store) UpsertProtonTunnel(rec ProtonTunnelRecord) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	prev := append([]ProtonTunnelRecord(nil), s.state.ProtonTunnels...)
	updated := false
	for i := range s.state.ProtonTunnels {
		if s.state.ProtonTunnels[i].TunnelMode == rec.TunnelMode && s.state.ProtonTunnels[i].TunnelID == rec.TunnelID {
			s.state.ProtonTunnels[i] = rec
			updated = true
			break
		}
	}
	if !updated {
		s.state.ProtonTunnels = append(s.state.ProtonTunnels, rec)
	}
	if err := s.saveLocked(); err != nil {
		s.state.ProtonTunnels = prev
		return err
	}
	return nil
}

// RemoveProtonTunnel удаляет метаданные ProtonVPN для указанного туннеля.
func (s *Store) RemoveProtonTunnel(mode TargetMode, id string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	prev := append([]ProtonTunnelRecord(nil), s.state.ProtonTunnels...)
	kept := s.state.ProtonTunnels[:0]
	removed := false
	for _, rec := range s.state.ProtonTunnels {
		if rec.TunnelMode == mode && rec.TunnelID == id {
			removed = true
			continue
		}
		kept = append(kept, rec)
	}
	if !removed {
		return nil
	}
	s.state.ProtonTunnels = kept
	if err := s.saveLocked(); err != nil {
		s.state.ProtonTunnels = prev
		return err
	}
	return nil
}

type protonCustomConfigDisk struct {
	ID                 string    `json:"id"`
	Name               string    `json:"name"`
	ServerName         string    `json:"serverName,omitempty"`
	ExitCountry        string    `json:"exitCountry,omitempty"`
	PrivateKeyCipher   string    `json:"privateKeyCipher"`
	PresharedKeyCipher string    `json:"presharedKeyCipher,omitempty"`
	PublicKey          string    `json:"publicKey"`
	AddressV4          string    `json:"addressV4"`
	DNSV4              string    `json:"dnsV4,omitempty"`
	PeerPublicKey      string    `json:"peerPublicKey"`
	Endpoint           string    `json:"endpoint"`
	EntryIP            string    `json:"entryIp"`
	Port               int       `json:"port"`
	AllowedIPs         []string  `json:"allowedIps,omitempty"`
	Keepalive          int       `json:"keepalive,omitempty"`
	CreatedAt          time.Time `json:"createdAt"`
}

func (s *Store) encryptProtonCustomConfig(c ProtonCustomConfig) (protonCustomConfigDisk, error) {
	if s.cipher == nil {
		return protonCustomConfigDisk{}, fmt.Errorf("encrypt proton custom: cipher is nil")
	}
	pk, err := s.cipher.Encrypt(c.PrivateKey)
	if err != nil {
		return protonCustomConfigDisk{}, fmt.Errorf("encrypt proton custom private key: %w", err)
	}
	psk := ""
	if c.PresharedKey != "" {
		psk, err = s.cipher.Encrypt(c.PresharedKey)
		if err != nil {
			return protonCustomConfigDisk{}, fmt.Errorf("encrypt proton custom preshared key: %w", err)
		}
	}
	return protonCustomConfigDisk{
		ID:                 c.ID,
		Name:               c.Name,
		ServerName:         c.ServerName,
		ExitCountry:        c.ExitCountry,
		PrivateKeyCipher:   pk,
		PresharedKeyCipher: psk,
		PublicKey:          c.PublicKey,
		AddressV4:          c.AddressV4,
		DNSV4:              c.DNSV4,
		PeerPublicKey:      c.PeerPublicKey,
		Endpoint:           c.Endpoint,
		EntryIP:            c.EntryIP,
		Port:               c.Port,
		AllowedIPs:         append([]string(nil), c.AllowedIPs...),
		Keepalive:          c.Keepalive,
		CreatedAt:          c.CreatedAt,
	}, nil
}

func (s *Store) decryptProtonCustomConfig(d *protonCustomConfigDisk) (ProtonCustomConfig, error) {
	if s.cipher == nil {
		return ProtonCustomConfig{}, fmt.Errorf("decrypt proton custom: cipher is nil")
	}
	pk, err := s.cipher.Decrypt(d.PrivateKeyCipher)
	if err != nil {
		return ProtonCustomConfig{}, err
	}
	psk := ""
	if d.PresharedKeyCipher != "" {
		psk, err = s.cipher.Decrypt(d.PresharedKeyCipher)
		if err != nil {
			return ProtonCustomConfig{}, err
		}
	}
	addr := d.AddressV4
	if addr == "" {
		addr = ProtonDefaultIPv4
	}
	return ProtonCustomConfig{
		ID:              d.ID,
		Name:            d.Name,
		ServerName:      d.ServerName,
		ExitCountry:     d.ExitCountry,
		PrivateKey:      pk,
		PresharedKey:    psk,
		HasPresharedKey: psk != "",
		PublicKey:       d.PublicKey,
		AddressV4:       addr,
		DNSV4:           d.DNSV4,
		PeerPublicKey:   d.PeerPublicKey,
		Endpoint:        d.Endpoint,
		EntryIP:         d.EntryIP,
		Port:            validProtonPort(d.Port),
		AllowedIPs:      append([]string(nil), d.AllowedIPs...),
		Keepalive:       d.Keepalive,
		CreatedAt:       d.CreatedAt,
	}, nil
}

func cloneProtonCustomConfig(c ProtonCustomConfig) ProtonCustomConfig {
	cp := c
	if c.AllowedIPs != nil {
		cp.AllowedIPs = append([]string(nil), c.AllowedIPs...)
	}
	return cp
}

// ProtonCustomConfigs возвращает копию сохранённых личных конфигураций ProtonVPN.
func (s *Store) ProtonCustomConfigs() []ProtonCustomConfig {
	s.mu.Lock()
	defer s.mu.Unlock()
	out := make([]ProtonCustomConfig, len(s.protonCustom))
	for i := range s.protonCustom {
		out[i] = cloneProtonCustomConfig(s.protonCustom[i])
	}
	return out
}

// ProtonCustomUnreadable сообщает, что часть личных конфигов не удалось расшифровать.
func (s *Store) ProtonCustomUnreadable() bool {
	s.mu.Lock()
	defer s.mu.Unlock()
	return s.protonCustomBadCount > 0
}

// FindProtonCustomConfig ищет личный конфиг ProtonVPN по его ID.
func (s *Store) FindProtonCustomConfig(id string) (ProtonCustomConfig, bool) {
	s.mu.Lock()
	defer s.mu.Unlock()
	for i := range s.protonCustom {
		if s.protonCustom[i].ID == id {
			return cloneProtonCustomConfig(s.protonCustom[i]), true
		}
	}
	return ProtonCustomConfig{}, false
}

// FindProtonCustomByPublicKey ищет личный конфиг ProtonVPN по публичному ключу клиента.
func (s *Store) FindProtonCustomByPublicKey(pubKey string) (ProtonCustomConfig, bool) {
	return s.FindProtonCustomByKeyAndAddress(pubKey, "")
}

// FindProtonCustomByKeyAndAddress ищет личный конфиг по публичному ключу и опциональному IPv4
// туннеля — чтобы при общем ключе под разными конфигами находить правильный конфиг.
func (s *Store) FindProtonCustomByKeyAndAddress(pubKey, addrV4 string) (ProtonCustomConfig, bool) {
	if pubKey == "" {
		return ProtonCustomConfig{}, false
	}
	wantIP, _, _ := strings.Cut(strings.TrimSpace(addrV4), "/")
	s.mu.Lock()
	defer s.mu.Unlock()
	for i := range s.protonCustom {
		c := s.protonCustom[i]
		if c.PublicKey != pubKey {
			continue
		}
		cfgIP, _, _ := strings.Cut(strings.TrimSpace(c.AddressV4), "/")
		if wantIP == "" || cfgIP == "" || cfgIP == wantIP {
			return cloneProtonCustomConfig(c), true
		}
	}
	return ProtonCustomConfig{}, false
}

// MatchProtonCustomConfig подбирает сохранённый личный конфиг по текущим параметрам туннеля.
// specific=true означает однозначное совпадение конфигурации сервера/адреса (можно брать PSK/DNS/Keepalive);
// specific=false при ok=true возвращает только PrivateKey (так как PublicKey однозначно задаёт PrivateKey).
func (s *Store) MatchProtonCustomConfig(localPubKey, peerPubKey, endpoint, addrV4 string) (ProtonCustomConfig, bool, bool) {
	if localPubKey == "" {
		return ProtonCustomConfig{}, false, false
	}
	wantIP, _, _ := strings.Cut(strings.TrimSpace(addrV4), "/")
	wantHost := endpointHost(endpoint)
	wantPeer := strings.TrimSpace(peerPubKey)

	s.mu.Lock()
	defer s.mu.Unlock()
	var keyMatches []ProtonCustomConfig
	for i := range s.protonCustom {
		if s.protonCustom[i].PublicKey == localPubKey {
			keyMatches = append(keyMatches, s.protonCustom[i])
		}
	}
	if len(keyMatches) == 0 {
		return ProtonCustomConfig{}, false, false
	}

	matchAddr := func(c ProtonCustomConfig) bool {
		cfgIP, _, _ := strings.Cut(strings.TrimSpace(c.AddressV4), "/")
		return wantIP == "" || cfgIP == "" || cfgIP == wantIP
	}
	sameSecrets := func(items []ProtonCustomConfig) bool {
		if len(items) == 1 {
			return true
		}
		first := items[0]
		for _, it := range items[1:] {
			if it.PresharedKey != first.PresharedKey ||
				it.AddressV4 != first.AddressV4 ||
				it.DNSV4 != first.DNSV4 ||
				it.Keepalive != first.Keepalive {
				return false
			}
		}
		return true
	}

	var tier1, tier2, tier3 []ProtonCustomConfig
	for _, c := range keyMatches {
		if !matchAddr(c) {
			continue
		}
		peerMatch := wantPeer != "" && c.PeerPublicKey == wantPeer
		hostMatch := wantHost != "" && c.EntryIP == wantHost
		switch {
		case peerMatch && hostMatch:
			tier1 = append(tier1, c)
		case peerMatch:
			tier2 = append(tier2, c)
		case wantPeer == "" && hostMatch:
			tier3 = append(tier3, c)
		}
	}
	for _, tier := range [][]ProtonCustomConfig{tier1, tier2, tier3} {
		if len(tier) > 0 && sameSecrets(tier) {
			return cloneProtonCustomConfig(tier[0]), true, true
		}
	}
	if wantPeer == "" && wantIP != "" {
		var addrOnly []ProtonCustomConfig
		for _, c := range keyMatches {
			cfgIP, _, _ := strings.Cut(strings.TrimSpace(c.AddressV4), "/")
			if cfgIP == wantIP {
				addrOnly = append(addrOnly, c)
			}
		}
		if len(addrOnly) > 0 && sameSecrets(addrOnly) {
			return cloneProtonCustomConfig(addrOnly[0]), true, true
		}
	}
	return ProtonCustomConfig{
		PublicKey:  localPubKey,
		PrivateKey: keyMatches[0].PrivateKey,
	}, false, true
}

func (s *Store) recomputeProtonCustomBadLocked() {
	known := make(map[string]bool, len(s.protonCustom))
	for _, c := range s.protonCustom {
		known[c.ID] = true
	}
	bad := 0
	for _, d := range s.state.ProtonCustomConfigs {
		if !known[d.ID] {
			bad++
		}
	}
	s.protonCustomBadCount = bad
}

// UpsertProtonCustomConfigs добавляет новые или обновляет совпадающие личные конфиги ProtonVPN.
func (s *Store) UpsertProtonCustomConfigs(items []ProtonCustomConfig) ([]ProtonCustomConfig, error) {
	if len(items) == 0 {
		return nil, nil
	}
	s.mu.Lock()
	defer s.mu.Unlock()

	prevDisk := append([]protonCustomConfigDisk(nil), s.state.ProtonCustomConfigs...)
	prevMem := make([]ProtonCustomConfig, len(s.protonCustom))
	for i := range s.protonCustom {
		prevMem[i] = cloneProtonCustomConfig(s.protonCustom[i])
	}
	prevBad := s.protonCustomBadCount

	nextDisk := append([]protonCustomConfigDisk(nil), s.state.ProtonCustomConfigs...)
	nextMem := make([]ProtonCustomConfig, len(s.protonCustom))
	for i := range s.protonCustom {
		nextMem[i] = cloneProtonCustomConfig(s.protonCustom[i])
	}

	result := make([]ProtonCustomConfig, 0, len(items))
	for _, raw := range items {
		item := cloneProtonCustomConfig(raw)
		if item.ID == "" {
			item.ID = newID()
		}
		item.HasPresharedKey = item.PresharedKey != ""
		item.Port = validProtonPort(item.Port)

		matchedIdx := -1
		for i := range nextMem {
			if nextMem[i].ID == item.ID ||
				(nextMem[i].PublicKey == item.PublicKey &&
					nextMem[i].PeerPublicKey == item.PeerPublicKey &&
					nextMem[i].EntryIP == item.EntryIP) {
				matchedIdx = i
				break
			}
		}
		if matchedIdx >= 0 {
			item.ID = nextMem[matchedIdx].ID
			if item.CreatedAt.IsZero() {
				item.CreatedAt = nextMem[matchedIdx].CreatedAt
			}
		} else {
			// Если ранее конфиг не расшифровался, его открытые метаданные (PublicKey/Endpoint)
			// остались в nextDisk — заменяем битую запись при повторном импорте вместо дубля.
			memIDs := make(map[string]bool, len(nextMem))
			for _, m := range nextMem {
				memIDs[m.ID] = true
			}
			for j := range nextDisk {
				if memIDs[nextDisk[j].ID] {
					continue
				}
				sameKey := item.PublicKey != "" && nextDisk[j].PublicKey == item.PublicKey &&
					(nextDisk[j].EntryIP == item.EntryIP || nextDisk[j].Endpoint == item.Endpoint)
				sameEndpoint := item.Endpoint != "" && nextDisk[j].Endpoint == item.Endpoint
				if nextDisk[j].ID == item.ID || sameKey || sameEndpoint {
					item.ID = nextDisk[j].ID
					if item.CreatedAt.IsZero() && !nextDisk[j].CreatedAt.IsZero() {
						item.CreatedAt = nextDisk[j].CreatedAt
					}
					break
				}
			}
		}
		disk, err := s.encryptProtonCustomConfig(item)
		if err != nil {
			return nil, err
		}
		if matchedIdx >= 0 {
			nextMem[matchedIdx] = cloneProtonCustomConfig(item)
		} else {
			nextMem = append(nextMem, cloneProtonCustomConfig(item))
		}
		placed := false
		for j := range nextDisk {
			if nextDisk[j].ID == item.ID {
				nextDisk[j] = disk
				placed = true
				break
			}
		}
		if !placed {
			nextDisk = append(nextDisk, disk)
		}
		result = append(result, cloneProtonCustomConfig(item))
	}

	s.state.ProtonCustomConfigs = nextDisk
	s.protonCustom = nextMem
	s.recomputeProtonCustomBadLocked()
	if err := s.saveLocked(); err != nil {
		s.state.ProtonCustomConfigs = prevDisk
		s.protonCustom = prevMem
		s.protonCustomBadCount = prevBad
		return nil, err
	}
	return result, nil
}

// UpdateProtonCustomConfig обновляет имя/метку и код страны личного конфига ProtonVPN.
func (s *Store) UpdateProtonCustomConfig(id, name, exitCountry string, setCountry bool) (ProtonCustomConfig, error) {
	s.mu.Lock()
	defer s.mu.Unlock()

	memIdx := -1
	for i := range s.protonCustom {
		if s.protonCustom[i].ID == id {
			memIdx = i
			break
		}
	}
	if memIdx < 0 {
		return ProtonCustomConfig{}, ErrNotFound
	}
	prevDisk := append([]protonCustomConfigDisk(nil), s.state.ProtonCustomConfigs...)
	prevItem := cloneProtonCustomConfig(s.protonCustom[memIdx])

	updated := cloneProtonCustomConfig(prevItem)
	if name != "" {
		updated.Name = name
	}
	if setCountry {
		updated.ExitCountry = exitCountry
	}
	disk, err := s.encryptProtonCustomConfig(updated)
	if err != nil {
		return ProtonCustomConfig{}, err
	}
	s.protonCustom[memIdx] = cloneProtonCustomConfig(updated)
	for j := range s.state.ProtonCustomConfigs {
		if s.state.ProtonCustomConfigs[j].ID == id {
			s.state.ProtonCustomConfigs[j] = disk
			break
		}
	}
	if err := s.saveLocked(); err != nil {
		s.state.ProtonCustomConfigs = prevDisk
		s.protonCustom[memIdx] = prevItem
		return ProtonCustomConfig{}, err
	}
	return cloneProtonCustomConfig(updated), nil
}

// DeleteProtonCustomConfig удаляет личный конфиг ProtonVPN по ID.
func (s *Store) DeleteProtonCustomConfig(id string) error {
	s.mu.Lock()
	defer s.mu.Unlock()

	prevDisk := append([]protonCustomConfigDisk(nil), s.state.ProtonCustomConfigs...)
	prevMem := make([]ProtonCustomConfig, len(s.protonCustom))
	for i := range s.protonCustom {
		prevMem[i] = cloneProtonCustomConfig(s.protonCustom[i])
	}
	prevBad := s.protonCustomBadCount

	memOut := make([]ProtonCustomConfig, 0, len(s.protonCustom))
	removed := false
	for _, c := range s.protonCustom {
		if c.ID == id {
			removed = true
			continue
		}
		memOut = append(memOut, c)
	}
	diskOut := make([]protonCustomConfigDisk, 0, len(s.state.ProtonCustomConfigs))
	for _, d := range s.state.ProtonCustomConfigs {
		if d.ID == id {
			removed = true
			continue
		}
		diskOut = append(diskOut, d)
	}
	if !removed {
		return nil
	}
	s.protonCustom = memOut
	s.state.ProtonCustomConfigs = diskOut
	s.recomputeProtonCustomBadLocked()
	if err := s.saveLocked(); err != nil {
		s.state.ProtonCustomConfigs = prevDisk
		s.protonCustom = prevMem
		s.protonCustomBadCount = prevBad
		return err
	}
	return nil
}

// ClearUnreadableProtonCustomConfigs удаляет записи личных конфигов, не поддающиеся расшифровке текущим ключом устройства.
func (s *Store) ClearUnreadableProtonCustomConfigs() error {
	s.mu.Lock()
	defer s.mu.Unlock()

	known := make(map[string]bool, len(s.protonCustom))
	for _, c := range s.protonCustom {
		known[c.ID] = true
	}
	prevDisk := append([]protonCustomConfigDisk(nil), s.state.ProtonCustomConfigs...)
	prevBad := s.protonCustomBadCount

	diskOut := make([]protonCustomConfigDisk, 0, len(s.protonCustom))
	for _, d := range s.state.ProtonCustomConfigs {
		if known[d.ID] {
			diskOut = append(diskOut, d)
		}
	}
	if len(diskOut) == len(s.state.ProtonCustomConfigs) && s.protonCustomBadCount == 0 {
		return nil
	}
	s.state.ProtonCustomConfigs = diskOut
	s.protonCustomBadCount = 0
	if err := s.saveLocked(); err != nil {
		s.state.ProtonCustomConfigs = prevDisk
		s.protonCustomBadCount = prevBad
		return err
	}
	return nil
}
