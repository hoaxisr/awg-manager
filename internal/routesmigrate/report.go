package routesmigrate

import (
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"

	"github.com/hoaxisr/awg-manager/internal/storage"
)

const reportFile = "routes-migration-report.json"

// RuleResult — итог (или прогноз) по одному правилу NDMS.
type RuleResult struct {
	Kind      string `json:"kind"` // "dns" | "static"
	Name      string `json:"name"`
	GroupName string `json:"groupName,omitempty"`
	// Interfaces — имена ядра выходов группы, по порядку.
	Interfaces []string `json:"interfaces"`
	Moved      bool     `json:"moved"`
	Reason     string   `json:"reason,omitempty"` // почему правило осталось в NDMS
	Losses     []string `json:"losses,omitempty"`
	Stricter   bool     `json:"stricter,omitempty"`
}

// Report — итог переноса или отказа.
type Report struct {
	Outcome string       `json:"outcome"` // "moved" | "declined"
	At      string       `json:"at"`      // RFC3339 UTC
	Rules   []RuleResult `json:"rules"`
}

func writeReport(dataDir string, rep Report) error {
	raw, err := json.MarshalIndent(rep, "", "  ")
	if err != nil {
		return err
	}
	return storage.AtomicWrite(filepath.Join(dataDir, reportFile), raw)
}

// LastReport — сохранённый отчёт; nil, если переноса ещё не было.
func (r *Runner) LastReport() (*Report, error) {
	raw, err := os.ReadFile(filepath.Join(r.dataDir, reportFile))
	if os.IsNotExist(err) {
		return nil, nil
	}
	if err != nil {
		return nil, fmt.Errorf("read %s: %w", reportFile, err)
	}
	var rep Report
	if err := json.Unmarshal(raw, &rep); err != nil {
		return nil, fmt.Errorf("parse %s: %w", reportFile, err)
	}
	return &rep, nil
}
