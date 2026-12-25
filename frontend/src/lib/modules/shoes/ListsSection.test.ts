import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { CoreTunnel, Model, RuleSet, ShoesState } from './api';
import { model, rule, shoesState } from './fixtures.test-helper';
import ListsSection from './ListsSection.svelte';
import { draftOf } from './model';

const TUNNELS: CoreTunnel[] = [{ id: 't-1', name: 'Хельсинки', enabled: false, state: 'stopped' }];
const L = (tag: string, title: string, changes: Partial<RuleSet> = {}): RuleSet => ({
	tag,
	title,
	url: `https://e.example/${tag}.srs`,
	format: 'srs',
	updateInterval: '1d',
	via: null,
	...changes,
});
const M = model({
	ruleSets: [L('tg', 'Telegram', { via: 't-1' }), L('ads', 'Реклама', { updateInterval: '1h' }), L('old', 'Старый'), L('big', 'Большой')],
	rules: [rule({ ruleSets: ['tg', 'ads', 'big'] })],
});
const loaded = (tag: string, ranges: number): ShoesState['ruleLists'][number] => ({ tag, ranges, unrouted: 0, omitted: 0, routes: ranges, overLimit: false });
const S = shoesState({
	ruleLists: [loaded('tg', 3), loaded('big', 0)],
	listsOverLimit: [{ tag: 'big', routes: 3000 }],
	lastError: { code: 'shoes.rule_list', message: 'm', ruleList: { tag: 'ads', url: 'https://e.example/ads.srs', via: null } },
});

function show(m: Model = M, changes: Record<string, unknown> = {}) {
	const onopen = vi.fn();
	const onsets = vi.fn();
	const props = { draft: draftOf(m), base: M, state: S, tunnels: TUNNELS, onopen, onsets, ...changes };
	return { onopen, onsets, ...render(ListsSection, { props }) };
}
const rows = () => screen.getAllByRole('row').slice(1).map((r) => r.textContent!.replace(/\s+/g, ' ').trim());

afterEach(cleanup);

describe('shoes lists', () => {
	it('each list says how it is downloaded, how often and whether it is there', async () => {
		const { onopen, onsets } = show();
		expect(rows()).toEqual([
			'Telegram через «Хельсинки», туннель остановлен Обновление: Раз в сутки Состояние: Скачан · 3 адреса',
			'Реклама напрямую Обновление: 1h Состояние: Не скачался',
			'Старый напрямую Обновление: Раз в сутки Состояние: Не используется',
			'Большой напрямую Обновление: Раз в сутки Состояние: Скачан Слишком большой: его адреса идут мимо туннеля',
		]);
		await fireEvent.click(screen.getByRole('button', { name: 'Реклама' }));
		await fireEvent.click(screen.getByRole('button', { name: 'Добавить по ссылке' }));
		expect(onopen.mock.calls).toEqual([['ads'], [null]]);
		await fireEvent.click(screen.getByRole('button', { name: 'Добавить из готовых' }));
		expect(onsets).toHaveBeenCalledTimes(1);
	});

	it('the tunnel of a list is told as it is', () => {
		const through = (state: CoreTunnel['state']) => {
			show(M, { tunnels: [{ ...TUNNELS[0], state }], state: { ...S, unavailableTunnels: ['t-1'] } });
			const row = rows()[0];
			cleanup();
			return /через «Хельсинки», (.+?) Обновление/.exec(row)?.[1];
		};
		expect([through('starting'), through('error'), through('stopped')]).toEqual([
			'туннель подключается',
			'туннель не работает',
			'туннель остановлен',
		]);
	});

	it('a list that updates too often is marked only while copies are kept', () => {
		show({ ...M, ruleCacheDir: 'shoes-rules' });
		expect(rows().map((r) => r.includes('не чаще раза в 6 часов'))).toEqual([false, true, false, false]);
	});

	it('without the state nothing is claimed; a refusal of the save is told in its row', () => {
		show(M, { state: null, error: { index: 0, text: 'Проверьте ссылку' } });
		expect(rows()[0]).toContain('Проверьте ссылку');
		expect(rows()[0]).toMatch(/Состояние: —$/);
		expect(rows()[1]).not.toContain('Проверьте ссылку');
	});

	it('says when the lists are not followed', () => {
		show(M, { state: shoesState({ ruleListsError: { code: 'x', message: 'why' } }) });
		expect(screen.getByText('Изменения адресов в списках не отслеживаются')).toBeInTheDocument();
	});
});
