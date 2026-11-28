package firc

import (
	"context"
	"errors"
	"fmt"
	"maps"
	"strings"
)

// MaxGroupIconURLLength caps stored custom group icon values in awgm-ext.json (in bytes).
const MaxGroupIconURLLength = 256 * 1024

// ErrInvalidGroupIcon is returned when a group icon identifier or URL fails validation.
var ErrInvalidGroupIcon = errors.New("firc: invalid group icon")

func validateGroupID(raw string) (string, error) {
	clean := strings.TrimSpace(raw)
	if clean == "" {
		return "", fmt.Errorf("%w: groupId is required", ErrInvalidGroupIcon)
	}
	for i := 0; i < len(clean); i++ {
		if clean[i] < 0x20 || clean[i] == 0x7f {
			return "", fmt.Errorf("%w: groupId contains control characters", ErrInvalidGroupIcon)
		}
	}
	return clean, nil
}

func validateGroupIconURL(raw string) (string, error) {
	clean := strings.TrimSpace(raw)
	if clean == "" {
		return "", nil
	}
	if len(clean) > MaxGroupIconURLLength {
		return "", fmt.Errorf("%w: iconUrl exceeds %d bytes", ErrInvalidGroupIcon, MaxGroupIconURLLength)
	}
	for i := 0; i < len(clean); i++ {
		if clean[i] < 0x20 || clean[i] == 0x7f {
			return "", fmt.Errorf("%w: iconUrl contains control characters", ErrInvalidGroupIcon)
		}
	}
	return clean, nil
}

func validateSubmittedGroupIcons(groups []Group) error {
	for _, g := range groups {
		if g.IconURL != nil {
			if _, err := validateGroupIconURL(*g.IconURL); err != nil {
				return err
			}
		}
	}
	return nil
}

func normalizeGroupIcons(src map[string]string) map[string]string {
	if src == nil {
		return nil
	}
	cleaned := make(map[string]string, len(src))
	for id, rawURL := range src {
		cleanID, idErr := validateGroupID(id)
		cleanURL, urlErr := validateGroupIconURL(rawURL)
		if idErr == nil && urlErr == nil && cleanURL != "" {
			cleaned[cleanID] = cleanURL
		}
	}
	return cleaned
}

func cloneGroupIcons(src map[string]string) map[string]string {
	if len(src) == 0 {
		return nil
	}
	return maps.Clone(src)
}

func stripGroupIcons(groups []Group) []Group {
	if groups == nil {
		return nil
	}
	out := cloneGroups(groups)
	for i := range out {
		out[i].IconURL = nil
	}
	return out
}

func applyGroupIcons(groups []Group, icons map[string]string) []Group {
	out := cloneGroups(groups)
	for i := range out {
		out[i].IconURL = nil
		if len(icons) == 0 {
			continue
		}
		if icon, ok := icons[strings.TrimSpace(out[i].ID)]; ok && icon != "" {
			v := icon
			out[i].IconURL = &v
		}
	}
	return out
}

// GroupIconsMap returns a shallow copy of configured custom group icons keyed by group ID.
func (op *Operator) GroupIconsMap() map[string]string {
	return cloneGroupIcons(op.LoadExtConfig().GroupIcons)
}

// EnrichGroupsWithIcons clones groups and attaches saved custom iconUrl values from awgm-ext.json.
func (op *Operator) EnrichGroupsWithIcons(groups []Group) []Group {
	return applyGroupIcons(groups, op.GroupIconsMap())
}

// SetGroupIcon updates or clears the custom icon URL for a single routing group in awgm-ext.json
// without modifying groups.yaml or restarting fircd.
func (op *Operator) SetGroupIcon(_ context.Context, groupID, iconURL string) error {
	cleanID, err := validateGroupID(groupID)
	if err != nil {
		return err
	}
	cleanURL, err := validateGroupIconURL(iconURL)
	if err != nil {
		return err
	}

	op.mutationMu.Lock()
	defer op.mutationMu.Unlock()
	if err := op.checkMutationAllowed(); err != nil {
		return err
	}

	op.extConfigMu.Lock()
	defer op.extConfigMu.Unlock()

	ext, _ := op.loadExtConfigUnlocked()
	prevIcons := cloneGroupIcons(ext.GroupIcons)
	nextIcons := cloneGroupIcons(prevIcons)
	if nextIcons == nil {
		nextIcons = make(map[string]string)
	}
	if cleanURL == "" {
		delete(nextIcons, cleanID)
	} else {
		nextIcons[cleanID] = cleanURL
	}
	nextIcons = normalizeGroupIcons(nextIcons)
	if len(nextIcons) == 0 {
		nextIcons = nil
	}
	if maps.Equal(prevIcons, nextIcons) {
		return nil
	}
	ext.GroupIcons = nextIcons
	if err := op.writeExtConfigLocked(ext); err != nil {
		return err
	}
	op.extConfigGen.Add(1)
	return nil
}

// syncGroupIconsLocked updates awgm-ext.json GroupIcons after a successful group mutation.
// Caller must hold op.mutationMu.
func (op *Operator) syncGroupIconsLocked(submitted, updated []Group) (map[string]string, error) {
	op.extConfigMu.Lock()
	defer op.extConfigMu.Unlock()

	ext, _ := op.loadExtConfigUnlocked()
	prevIcons := cloneGroupIcons(ext.GroupIcons)
	nextIcons := cloneGroupIcons(prevIcons)
	if nextIcons == nil {
		nextIcons = make(map[string]string)
	}

	updatedIDs := make(map[string]bool, len(updated))
	nameCounts := make(map[string]int, len(updated))
	nameToID := make(map[string]string, len(updated))
	for _, g := range updated {
		id := strings.TrimSpace(g.ID)
		if id != "" {
			updatedIDs[id] = true
		}
		name := strings.TrimSpace(g.Name)
		if name != "" && id != "" {
			nameCounts[name]++
			nameToID[name] = id
		}
	}

	for id := range nextIcons {
		if !updatedIDs[id] {
			delete(nextIcons, id)
		}
	}

	for _, sg := range submitted {
		if sg.IconURL == nil {
			continue
		}
		targetID := strings.TrimSpace(sg.ID)
		if targetID == "" {
			name := strings.TrimSpace(sg.Name)
			if nameCounts[name] == 1 {
				targetID = nameToID[name]
			}
		}
		if targetID == "" || !updatedIDs[targetID] {
			continue
		}
		val, err := validateGroupIconURL(*sg.IconURL)
		if err != nil {
			return prevIcons, err
		}
		if val == "" {
			delete(nextIcons, targetID)
		} else {
			nextIcons[targetID] = val
		}
	}

	nextIcons = normalizeGroupIcons(nextIcons)
	if len(nextIcons) == 0 {
		nextIcons = nil
	}
	if maps.Equal(prevIcons, nextIcons) {
		return prevIcons, nil
	}
	ext.GroupIcons = nextIcons
	if err := op.writeExtConfigLocked(ext); err != nil {
		return prevIcons, err
	}
	op.extConfigGen.Add(1)
	return nextIcons, nil
}
