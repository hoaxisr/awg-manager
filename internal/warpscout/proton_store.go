package warpscout

import (
	"encoding/json"
	"fmt"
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
