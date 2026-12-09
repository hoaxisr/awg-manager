package main

import (
	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// migrateCacheFileToTmp — шаг загрузки 2.22.0 до NewOperator: cache.db в RAM
// по умолчанию. Источник правды — настройка, поэтому шаг ставит её в "tmp"
// (а не правит путь в 00-base.json): путь переносит и кэш на флеше сносит
// стартовое примирение оператора. Явная настройка и рукописный путь остаются
// (singbox.CacheFileMovesToTmp). Повтор — no-op: настройка уже задана.
func migrateCacheFileToTmp(singboxDir string, settings *storage.SettingsStore, log func(string)) (bool, error) {
	if !singbox.CacheFileMovesToTmp(singboxDir, settings.GetSingboxCacheFileLocation()) {
		return false, nil
	}
	if err := settings.Update(func(s *storage.Settings) error {
		s.SingboxRouter.CacheFileLocation = storage.CacheFileLocationTmp
		return nil
	}); err != nil {
		return false, err
	}
	log("cache.db sing-box перенесён в RAM (/tmp): записи кэша больше не изнашивают флеш")
	return true, nil
}
