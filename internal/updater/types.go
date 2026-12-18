package updater

import (
	"errors"
	"time"
)

// UpdateInfo holds the result of an update check.
type UpdateInfo struct {
	CandidateID    string `json:"candidateId,omitempty"`
	channel        string
	generation     uint64
	Available      bool   `json:"available"`
	CurrentVersion string `json:"currentVersion"`
	LatestVersion  string `json:"latestVersion,omitempty"`
	DownloadURL    string `json:"downloadUrl,omitempty"`
	packageSize    int64  // compressed Size from the package index, not public API
	// SHA256 is the expected ipk checksum from the repo Packages index.
	// The repo is served over plain HTTP, so verifying it before handing the
	// file to a root opkg install is the only integrity check we get.
	SHA256    string    `json:"sha256,omitempty"`
	CheckedAt time.Time `json:"checkedAt"`
	Checking  bool      `json:"checking"`
	Error     string    `json:"error,omitempty"`
	Warning   string    `json:"warning,omitempty"`
}

// UpgradeFailure — почему opkg не установил обновление. Reason — строки ошибок
// из лога opkg как есть; Hint — код подсказки для UI: "dns", "space", "lock"
// или пусто.
type UpgradeFailure struct {
	Reason string
	Hint   string
	At     time.Time
}

var errPolicyChanged = errors.New("update policy changed; check again")
var ErrMaintenanceBusy = errors.New("package maintenance in progress; retry later")
var ErrUpgradeInProgress = errors.New("upgrade already in progress")

// ErrRestoreInProgress — идёт восстановление из резервной копии или снимка.
var ErrRestoreInProgress = errors.New("идёт восстановление из резервной копии — обновление отложено")

var ErrCandidateChanged = errors.New("update candidate changed; check again")

type Accepted struct {
	CandidateID string
	OperationID string
	Version     string
}
