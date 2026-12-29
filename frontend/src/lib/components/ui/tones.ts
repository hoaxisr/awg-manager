/** Слова состояния, общие для Badge и StatusDot: смысл и цветовые токены одни. */
export type StateTone = 'success' | 'error' | 'warning' | 'info' | 'muted';

/** Точка состояния по тону, которым его называет ядро или модуль. */
export const DOT = { ok: 'success', err: 'error', warn: 'warning', off: 'muted' } as const satisfies Record<string, StateTone>;
