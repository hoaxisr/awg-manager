// Ключи событий модуля. Тест resources.test.ts сверяет их с resources/streams
// манифеста rust/crates/awgm-mod-telegram/manifest.json в обе стороны.
export const TELEGRAM_STATUS_RESOURCE = 'telegram.status';
export const TELEGRAM_CONFIG_RESOURCE = 'telegram.config';
export const TELEGRAM_RESOURCES = [TELEGRAM_STATUS_RESOURCE, TELEGRAM_CONFIG_RESOURCE] as const;
export type TelegramResource = (typeof TELEGRAM_RESOURCES)[number];
