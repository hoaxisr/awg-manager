import { NAV_SECTIONS, byId, type NavSection } from './navMenu';
import { createPersistedStore } from '$lib/stores/persisted';
import { writable } from 'svelte/store';

// Pages with remembered tabs publish the selected view when the URL is bare.
export const selectedView = writable<{ path: string; view: string } | null>(null);
export const preferenceKey = 'awg-manager-nav-preferences-v1';
export type Group = { id: string; items: string[] };
export type Preferences = { version: 1; groups: Group[]; expanded: string[]; favorites: string[] };
export function defaults(): Preferences {
	return {
		version: 1,
		groups: NAV_SECTIONS.map((s) => ({ id: s.id, items: s.items.map((i) => i.id) })),
		expanded: ['status', 'internet', 'rules', 'favorites'],
		favorites: [],
	};
}
function strings(value: unknown) {
	return Array.isArray(value) ? [...new Set(value.filter((x): x is string => typeof x === 'string'))] : [];
}
export function normalize(raw: unknown): Preferences {
	const base = defaults();
	if (!raw || typeof raw !== 'object' || !('version' in raw) || raw.version !== 1) return base;
	const input = raw as Partial<Preferences>;
	const groups: Group[] = [],
		seen = new Set<string>();
	const valid = new Set(base.groups.map((g) => g.id));
	for (const g of Array.isArray(input.groups) ? input.groups : []) {
		if (!g || !valid.delete(g.id)) continue;
		const items = strings(g.items).filter((i) => byId.has(i) && !seen.has(i));
		items.forEach((i) => seen.add(i));
		groups.push({ id: g.id, items });
	}
	for (const g of base.groups) {
		let dest = groups.find((d) => d.id === g.id);
		if (!dest) {
			dest = { id: g.id, items: [] };
			groups.push(dest);
		}
		dest.items.push(...g.items.filter((i) => !seen.has(i)));
	}
	return {
		version: 1,
		groups,
		expanded: Array.isArray(input.expanded)
			? strings(input.expanded).filter((k) => k === 'favorites' || groups.some((g) => g.id === k))
			: base.expanded,
		favorites: strings(input.favorites).filter((i) => byId.has(i)),
	};
}
export function sections(p: Preferences): NavSection[] {
	return p.groups.map((g) => ({
		...NAV_SECTIONS.find((s) => s.id === g.id)!,
		items: g.items.map((i) => byId.get(i)!),
	}));
}
export function reorder<T>(items: T[], index: number, delta: number) {
	const target = index + delta;
	if (target >= 0 && target < items.length && index >= 0 && index < items.length) {
		const [item] = items.splice(index, 1);
		items.splice(target, 0, item);
	}
}
export function toggle(list: string[], value: string) {
	return list.includes(value) ? list.filter((x) => x !== value) : [...list, value];
}
export const preferences = createPersistedStore<Preferences>(preferenceKey, {
	defaultValue: defaults(),
	deserialize: (raw) => normalize(JSON.parse(raw)),
	serialize: JSON.stringify,
});
