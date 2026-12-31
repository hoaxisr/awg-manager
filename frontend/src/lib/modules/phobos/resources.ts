// Ключи событий модуля. Тест resources.test.ts сверяет их с resources/streams
// манифеста rust/crates/awgm-mod-phobos/manifest.json в обе стороны.
export const PHOBOS_STATE = 'phobos.state';
export const PHOBOS_DOWNLOAD = 'phobos.download';
export const PHOBOS_RESOURCES = [PHOBOS_STATE, PHOBOS_DOWNLOAD] as const;
