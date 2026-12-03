package singbox

import (
	"encoding/json"
	"maps"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync"
)

const tunnelCascadesFilename = "tunnel-cascades.json"

// cascadeStore хранит желаемые каскадные цели (tunnelTag → targetOutboundTag)
// для одиночных туннелей из 10-tunnels.json, чтобы при временной остановке
// целевого AWG-туннеля 10-tunnels.json безопасно деградировал в "block", а после
// запуска туннеля автоматически восстанавливал исходный detour.
type cascadeStore struct {
	mu      sync.RWMutex
	path    string
	targets map[string]string
}

func openCascadeStore(dir string) *cascadeStore {
	s := &cascadeStore{
		targets: map[string]string{},
	}
	if strings.TrimSpace(dir) != "" {
		s.path = filepath.Join(dir, tunnelCascadesFilename)
		_ = s.loadFromDisk()
	}
	return s
}

func (s *cascadeStore) loadFromDisk() error {
	if s.path == "" {
		return nil
	}
	data, err := os.ReadFile(s.path)
	if err != nil {
		if os.IsNotExist(err) {
			return nil
		}
		return err
	}
	var m map[string]string
	if err := json.Unmarshal(data, &m); err != nil {
		return err
	}
	cleaned := make(map[string]string, len(m))
	for k, v := range m {
		kt := strings.TrimSpace(k)
		vt := strings.TrimSpace(v)
		if kt != "" && vt != "" && vt != "block" {
			cleaned[kt] = vt
		}
	}
	s.targets = cleaned
	return nil
}

func (s *cascadeStore) persistLocked() error {
	if s.path == "" {
		return nil
	}
	if len(s.targets) == 0 {
		if err := os.Remove(s.path); err != nil && !os.IsNotExist(err) {
			return err
		}
		return nil
	}
	return writeJSONFile(s.path, s.targets)
}

func (s *cascadeStore) get(tag string) string {
	s.mu.RLock()
	defer s.mu.RUnlock()
	return s.targets[strings.TrimSpace(tag)]
}

func (s *cascadeStore) all() map[string]string {
	s.mu.RLock()
	defer s.mu.RUnlock()
	return maps.Clone(s.targets)
}

func (s *cascadeStore) set(tag, detour string) error {
	tag = strings.TrimSpace(tag)
	detour = strings.TrimSpace(detour)
	if tag == "" {
		return nil
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if detour == "" || detour == "block" {
		if _, ok := s.targets[tag]; !ok {
			return nil
		}
		delete(s.targets, tag)
		return s.persistLocked()
	}
	if s.targets[tag] == detour {
		return nil
	}
	s.targets[tag] = detour
	return s.persistLocked()
}

func (s *cascadeStore) remove(tag string) error {
	return s.set(tag, "")
}

func (s *cascadeStore) snapshot() map[string]string {
	return s.all()
}

func (s *cascadeStore) restore(snap map[string]string) error {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.targets = maps.Clone(snap)
	if s.targets == nil {
		s.targets = map[string]string{}
	}
	return s.persistLocked()
}

func (s *cascadeStore) renameTagAndTarget(oldTag, newTag string) error {
	oldTag = strings.TrimSpace(oldTag)
	newTag = strings.TrimSpace(newTag)
	if oldTag == "" || newTag == "" || oldTag == newTag {
		return nil
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	changed := false
	if v, ok := s.targets[oldTag]; ok {
		delete(s.targets, oldTag)
		if v != newTag {
			s.targets[newTag] = v
		}
		changed = true
	}
	for k, v := range s.targets {
		if v == oldTag {
			if k == newTag {
				delete(s.targets, k)
			} else {
				s.targets[k] = newTag
			}
			changed = true
		}
	}
	if !changed {
		return nil
	}
	return s.persistLocked()
}

func (s *cascadeStore) referencing(target string) []string {
	target = strings.TrimSpace(target)
	if target == "" {
		return nil
	}
	s.mu.RLock()
	defer s.mu.RUnlock()
	var refs []string
	for k, v := range s.targets {
		if v == target && k != target {
			refs = append(refs, k)
		}
	}
	slices.Sort(refs)
	return refs
}

func (s *cascadeStore) reset() error {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.targets = map[string]string{}
	return s.persistLocked()
}

func (s *cascadeStore) reload() error {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.targets = map[string]string{}
	return s.loadFromDisk()
}
