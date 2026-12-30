// Поля группы, которые правят: в одном виде с умолчаниями `fircd` и без того, что он дописывает сам.
import type { GroupEdit } from './groupsApi';
import { isKnown } from './ruleWords';

export type Field = keyof GroupEdit;

/** Номер новому списку или правилу: 8 шестнадцатеричных знаков, как у `fircd`. У правила он свой заменит. */
export const newId = () => crypto.getRandomValues(new Uint32Array(1))[0].toString(16).padStart(8, '0');

const RULE = ['id', 'type', 'rule', 'enable', 'comment', 'proto', 'ports', 'answer', 'strategy'] as const;
const LIST = ['id', 'url', 'interval', 'fetchVia'] as const;

function pick<T extends object>(from: T, keys: readonly (keyof T)[]): Partial<T> {
	return Object.fromEntries(keys.flatMap((k) => (from[k] === undefined || from[k] === '' ? [] : [[k, from[k]]]))) as Partial<T>;
}

const SHAPES: { [K in Field]-?: (v: GroupEdit[K]) => GroupEdit[K] } = {
	name: (v = '') => v,
	icon: (v = '') => v,
	interface: (v = '') => (typeof v !== 'string' && v.length === 1 ? v[0] : v),
	block: (v = 'null') => v,
	devices: (v) => ({ allow: v?.allow ?? [], deny: v?.deny ?? [] }),
	resolve: (v) => ({ tunnel: v?.tunnel ?? true, server: v?.server ?? '', fallback: v?.fallback ?? true }),
	check: (v = '') => v,
	cloudflare: (v = false) => v,
	// Незнакомый вид уходит как пришёл: какие поля ему нужны, панель не знает.
	rules: (v = []) => v.map((r) => (isKnown(r.type) ? (pick(r, RULE) as typeof r) : r)),
	lists: (v = []) => v.map((l) => ({ ...(pick(l, LIST) as typeof l), interval: l.interval ?? 0, fetchVia: l.fetchVia || 'wan' })),
};

export const FIELDS = Object.keys(SHAPES) as Field[];

export function shape<K extends Field>(field: K, value: GroupEdit[K]): GroupEdit[K] {
	return (SHAPES[field] as (v: GroupEdit[K]) => GroupEdit[K])(value);
}

export const same = <K extends Field>(field: K, a: GroupEdit[K], b: GroupEdit[K]) =>
	JSON.stringify(shape(field, a)) === JSON.stringify(shape(field, b));

/** Названные поля, готовые к записи. */
export const wireOf = (edit: GroupEdit, fields: Field[]): GroupEdit =>
	Object.fromEntries(fields.map((f) => [f, shape(f, edit[f])]));
