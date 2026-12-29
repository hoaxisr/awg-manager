// Ключи событий модуля. Тест resources.test.ts сверяет их с resources/streams
// манифеста rust/crates/awgm-mod-awgserver/manifest.json в обе стороны.
export const AWGSERVER_RESOURCES = ['awgserver.servers', 'awgserver.card', 'awgserver.peers'] as const;
