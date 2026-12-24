package updater

import (
	"errors"
	"time"
)

// UpdateInfo holds the result of an update check.
type UpdateInfo struct {
	Available      bool   `json:"available"`
	CurrentVersion string `json:"currentVersion"`
	LatestVersion  string `json:"latestVersion,omitempty"`
	DownloadURL    string `json:"downloadUrl,omitempty"`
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

var ErrUpgradeInProgress = errors.New("upgrade already in progress")

// ErrRestoreInProgress — идёт восстановление из резервной копии или снимка.
var ErrRestoreInProgress = errors.New("идёт восстановление из резервной копии — обновление отложено")

// ErrVersionChanged — подтверждена не та версия, что нашла последняя проверка.
var ErrVersionChanged = errors.New("доступна уже другая версия — проверьте её и подтвердите обновление ещё раз")

// ErrCheckRequired — ставить нечего: проверка обновлений упала, ещё не шла или
// пакета не нашла.
var ErrCheckRequired = errors.New("версия для установки ещё не найдена — сначала проверьте обновления")
