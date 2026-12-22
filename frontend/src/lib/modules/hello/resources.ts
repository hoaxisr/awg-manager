// Ключи событий модуля. Тест resources.test.ts сверяет их с resources/streams
// манифеста rust/crates/awgm-mod-hello/manifest.json в обе стороны.
export const HELLO_RESOURCES = ['hello.note'] as const;
export type HelloResource = (typeof HELLO_RESOURCES)[number];
