// Поля PhobosWG на вкладке «Маскировка»: строка состояния → поля, поля → тело `PUT`. Значения — строки: пустая —
// «не задано».
import { m } from '$lib/i18n';
import type { ParamName, Row, Save } from './api';

/** Числовые параметры и пределы, которые называет отказ у поля (B21). */
export const RANGES: Record<ParamName | 'relayPort', () => string> = {
	relayPort: () => m.m_phobos_range({ min: 1024, max: 65535 }),
	idleTimeout: () => m.m_phobos_range({ min: 1, max: 2147483 }),
	inTimeout: m.m_phobos_range_in_timeout,
	maxDummy: () => m.m_phobos_range({ min: 0, max: 1024 }),
	obfuscateBytes: () => m.m_phobos_range({ min: 0, max: 1500 }),
	mediaPt: () => m.m_phobos_range({ min: 0, max: 127 }),
	mediaSsrc: m.m_phobos_range_ssrc,
	mediaClock: () => m.m_phobos_range({ min: 0, max: 1000 }),
};

const NUMBERS = ['idleTimeout', 'inTimeout', 'maxDummy', 'obfuscateBytes', 'mediaPt', 'mediaSsrc', 'mediaClock'] as const;

const text = (v: number | null) => (v === null ? '' : String(v));

export function formOf(r: Row) {
	return {
		/** Из компонента не приходит: пусто — прежний. */
		key: '',
		masking: r.masking ?? 'AUTO',
		relayPort: String(r.relayPort),
		idleTimeout: text(r.idleTimeout),
		inTimeout: text(r.inTimeout),
		maxDummy: text(r.maxDummy),
		obfuscateBytes: text(r.obfuscateBytes),
		mediaPt: text(r.mediaPt),
		mediaSsrc: text(r.mediaSsrc),
		mediaClock: text(r.mediaClock),
	};
}

export type Form = ReturnType<typeof formOf>;
export type FieldName = keyof Form | 'server';

/** Целое или `null`; не число — `undefined`. `0x…` годится. */
function whole(v: string): number | null | undefined {
	if (!v.trim()) return null;
	const n = Number(v);
	return Number.isSafeInteger(n) && n >= 0 ? n : undefined;
}

/** Тело запроса или поле, которое в него не годится. Пределы проверяет компонент. */
export function bodyOf(f: Form, row: Row, server: string): { body: Save } | { field: FieldName } {
	const relayPort = whole(f.relayPort);
	if (relayPort === undefined || relayPort === null) return { field: 'relayPort' };
	const numbers = {} as Record<ParamName, number | null>;
	for (const name of NUMBERS) {
		const n = whole(f[name]);
		if (n === undefined) return { field: name };
		numbers[name] = n;
	}
	if (!f.key && !row.hasKey) return { field: 'key' };
	return {
		body: {
			server,
			relayPort,
			...(f.key && { key: f.key }),
			// «Автоматически» у туннеля без заданной маскировки — по-прежнему не задана.
			masking: row.masking === null && f.masking === 'AUTO' ? null : f.masking,
			...numbers,
		},
	};
}
