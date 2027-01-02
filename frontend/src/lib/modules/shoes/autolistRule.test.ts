import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { autolistRule, destinations } from '$lib/components/routing/shoesRule';
import type { Model, Rule, ShoesState } from './api';
import { model, rule, shoesState } from './fixtures.test-helper';
import { draftOf, emptyRule, problems } from './model';
import RulesTable from './RulesTable.svelte';
import { done, list, sent, show } from './rule/rule.test-helper';
import { ruleContent, whatNote, whatText } from './ruleWords';
import { ruleRow } from './view';

vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/engine/shoes?rule=0') }) };
});

const TUNNELS = [{ id: 't-1', name: 'Хельсинки', enabled: true, state: 'running' as const }];
const AUTO = rule({ autolist: true, target: { tunnel: 't-1' } });
const PLAIN = rule({ domainSuffixes: ['a.example'] });
const M = model({ ruleSets: [list('tg', 'Мой Телеграм')], rules: [PLAIN, AUTO] });
const at = (sites: number, absent = false) => shoesState({ autolist: { sites, absent } });
const rowOf = (r: Rule, s: ShoesState | null, m: Model = M) => ruleRow(r, m, s, null, TUNNELS);

const table = (s: ShoesState) =>
	render(RulesTable, {
		props: { draft: draftOf(M), rows: M.rules.map((r) => rowOf(r, s)), live: true, unrouted: new Map(), listTitle: (x: string) => x, onmove: vi.fn(), onopen: vi.fn() },
	});

afterEach(cleanup);

describe('shoes: the rule of the autolist', () => {
	it('is not empty and is found among the others', () => {
		expect([emptyRule(AUTO), emptyRule(rule())]).toEqual([false, true]);
		expect(problems(M)).toEqual([]);
		expect(autolistRule(M.rules)).toBe(AUTO);
		expect(autolistRule([PLAIN])).toBeUndefined();
		expect(destinations(AUTO, [])).toEqual([{ kind: 'autolist', values: ['Автосписок'] }]);
	});

	it('is called by its name, with the number of its sites and what else is in it', () => {
		const words = (r: Rule, s: ShoesState | null) => [whatText(rowOf(r, s)), whatNote(rowOf(r, s))];
		expect(words(AUTO, at(3))).toEqual(['Автосписок', '3 сайта']);
		expect(words({ ...AUTO, domainSuffixes: ['a.example'] }, at(3))).toEqual(['Автосписок', '3 сайта · ещё 1 условие']);
		expect(words(AUTO, null)).toEqual(['Автосписок', '']);
		expect(ruleContent(rowOf(AUTO, at(3)))).toBe('Автосписок · 3 сайта');
		// Об удалённом компоненте число говорит красная строка, второй раз его нет.
		expect(words(AUTO, at(3, true))).toEqual(['Автосписок', '']);
	});

	it('in the table leads to its page; with the component removed says what goes on', () => {
		table(at(2));
		expect(screen.getByRole('link', { name: 'Открыть автосписок' })).toHaveAttribute('href', '/autolist');
		expect(screen.queryByText(/удалён/)).toBeNull();
		cleanup();
		table(at(5, true));
		expect(screen.getByText('Компонент «Автосписок» удалён: 5 сайтов идут по последнему списку')).toBeInTheDocument();
		expect(screen.queryByRole('link', { name: 'Открыть автосписок' })).toBeNull();
	});

	it('in the rule window stands first and survives an edit of the target', async () => {
		const { ondone } = show({ ...AUTO, ruleSets: ['tg'] }, { state: at(4) });
		expect(screen.getAllByRole('button', { name: /^Убрать список/ }).map((b) => b.getAttribute('aria-label'))).toEqual(['Убрать список «Автосписок»', 'Убрать список «Мой Телеграм»']);
		expect(screen.getByText('4 сайта')).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('radio', { name: /Напрямую/ }));
		await fireEvent.click(done());
		expect(sent(ondone)[0]).toMatchObject({ autolist: true, ruleSets: ['tg'], target: 'direct' });
	});

	it('in the rule window is taken out by its cross; alone, it leaves the rule empty', async () => {
		const { ondone } = show({ ...AUTO, ruleSets: ['tg'] }, { state: at(4) });
		await fireEvent.click(screen.getByRole('button', { name: 'Убрать список «Автосписок»' }));
		await vi.waitFor(() => expect(screen.getByRole('button', { name: 'Убрать список «Мой Телеграм»' })).toHaveFocus());
		await fireEvent.click(done());
		expect(sent(ondone)[0].autolist).toBeFalsy();
		cleanup();
		show(AUTO, { state: at(4, true) });
		expect(screen.getByText(/^Компонент «Автосписок» удалён: 4 сайта/)).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: 'Убрать список «Автосписок»' }));
		expect(done()).toBeDisabled();
	});
});
