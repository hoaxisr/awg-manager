// Ключи событий модуля. Тест resources.test.ts сверяет их с resources/streams
// манифеста rust/crates/awgm-mod-shoes/manifest.json в обе стороны.
export const SHOES_RESOURCES = ['shoes.model', 'shoes.state', 'shoes.card', 'shoes.proxies', 'shoes.ifaces'] as const;
