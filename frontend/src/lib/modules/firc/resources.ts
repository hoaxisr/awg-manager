// Ключи событий модуля. Тест resources.test.ts сверяет их с resources манифеста
// rust/crates/awgm-mod-firc/manifest.json в обе стороны.
export const FIRC_RESOURCES = ['firc.status', 'firc.data'] as const;

/**
 * Части данных `fircd`, об изменении которых он говорит; название — причина события `firc.data`. Тот же список —
 * `PARTS` в rust/crates/awgm-mod-firc/src/watch.rs (сверяет `b42_parts_match_the_panel`).
 */
export const FIRC_PARTS = ['groups', 'tunnels', 'autolist', 'journal', 'capture', 'speedtest', 'strategies', 'settings'] as const;
export type FircPart = (typeof FIRC_PARTS)[number];
