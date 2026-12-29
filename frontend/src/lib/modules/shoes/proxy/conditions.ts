// Условия «Оставить» / «Убрать» (P50, P53): страны, слова и отдельные серверы. «Убрать» сильнее.
import type { Condition, Conditions } from './api';

/** Столько узлов помещается в прокси (P54). */
export const NODE_LIMIT = 200;

/** Примет ли прокси источник: взято `taken`, у прочих источников уже `others`. */
export const fits = (taken: number, others: number) => taken > 0 && taken + others <= NODE_LIMIT;

export type CountryChoice = 'none' | 'keep' | 'drop';

const countryIs = (code: string) => (c: Condition) => 'country' in c && c.country === code;
const serverIs = (name: string) => (c: Condition) => 'server' in c && c.server === name;
const isWord = (c: Condition): c is { word: string } => 'word' in c;
const isServer = (c: Condition): c is { server: string } => 'server' in c;

export const countryChoice = ({ keep, drop }: Conditions, code: string): CountryChoice =>
	drop.some(countryIs(code)) ? 'drop' : keep.some(countryIs(code)) ? 'keep' : 'none';

/** Нажатие по стране: «оставить» → «убрать» → никак. */
export function cycleCountry({ keep, drop }: Conditions, code: string): Conditions {
	const choice = countryChoice({ keep, drop }, code);
	const rest = (list: Condition[]) => list.filter((c) => !countryIs(code)(c));
	if (choice === 'none') return { keep: [...keep, { country: code }], drop: rest(drop) };
	return { keep: rest(keep), drop: choice === 'keep' ? [...drop, { country: code }] : rest(drop) };
}

/** Слова списка — через запятую, как их вводят. */
export const wordsText = (list: Condition[]) => list.filter(isWord).map((c) => c.word).join(', ');

export function withWords(list: Condition[], text: string): Condition[] {
	const words = text.split(',').map((w) => w.trim()).filter(Boolean);
	return [...list.filter((c) => !isWord(c)), ...words.map((word) => ({ word }))];
}

/** Галочка сервера. `names` — все имена подписки: по ним видно, что сняты все. */
export function toggleServer({ keep, drop }: Conditions, name: string, on: boolean, names: string[]): Conditions {
	const without = (list: Condition[]) => list.filter((c) => !serverIs(name)(c));
	const allOff = keep.length === 0 && names.every((n) => drop.some(serverIs(n)));
	// После «снять все» отмеченные — это «Оставить»: новые серверы подписки сами не появятся.
	if (on && allOff) return { keep: [{ server: name }], drop: drop.filter((c) => !isServer(c)) };
	if (on) return { keep: keep.length ? [...without(keep), { server: name }] : keep, drop: without(drop) };
	if (keep.length && keep.every(isServer)) {
		const left = without(keep);
		return left.length ? { keep: left, drop: without(drop) } : dropAll({ keep: [], drop }, names);
	}
	return { keep: without(keep), drop: [...without(drop), { server: name }] };
}

/** «Снять все»: прежние отметки серверов уходят, страны и слова остаются. */
export function dropAll({ keep, drop }: Conditions, names: string[]): Conditions {
	return { keep: keep.filter((c) => !isServer(c)), drop: [...drop.filter((c) => !isServer(c)), ...names.map((server) => ({ server }))] };
}

/** «Отметить все»: ни одного условия о серверах. */
export const takeAll = ({ keep, drop }: Conditions): Conditions => ({
	keep: keep.filter((c) => !isServer(c)),
	drop: drop.filter((c) => !isServer(c)),
});
