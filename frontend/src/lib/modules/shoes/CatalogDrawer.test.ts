import '@testing-library/jest-dom/vitest';
import { tick as tickFocus } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { CoreTunnel } from './api';
import { CATALOG, POPULAR } from '$lib/components/routing/sets/sets';
import CatalogDrawer from './CatalogDrawer.svelte';
import { model } from './fixtures.test-helper';

const TUNNELS: CoreTunnel[] = [{ id: 't-1', name: 'Хельсинки', enabled: true, state: 'running' }];

function show(changes: Record<string, unknown> = {}) {
	const ondone = vi.fn();
	const props = { model: model(), state: null, tunnels: TUNNELS, ondone, onclose: vi.fn(), onnewgroup: vi.fn(), ...changes };
	return { ondone, ...render(CatalogDrawer, { props }) };
}
const add = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Добавить' });
const unfold = () => fireEvent.click(screen.getByRole('button', { name: /^Все наборы/ }));
const box = (name: string) => screen.getByLabelText<HTMLInputElement>(name);
const tick = (name: string) => fireEvent.click(box(name));
const pick = async (name: string, option: string) => {
	await fireEvent.click(screen.getByLabelText(name));
	await fireEvent.click(screen.getByRole('option', { name: option }));
};

afterEach(cleanup);

describe('shoes ready sets window', () => {
	it('chosen sets go with their direction and the tunnel to download them', async () => {
		const { ondone } = show();
		expect(add()).toBeDisabled();
		expect(screen.queryByLabelText('Направление')).toBeNull();
		await tick('Telegram');
		await tick('YouTube');
		expect(add()).toBeDisabled();
		await pick('Направление', 'Хельсинки');
		await pick('Скачивать через', 'Хельсинки');
		expect(add()).toBeEnabled();
		await tick('YouTube');
		await fireEvent.click(add());
		expect(ondone.mock.calls).toEqual([[['telegram'], { tunnel: 't-1' }, 't-1']]);
	});

	it('a covered set is disabled while its composite is chosen', async () => {
		const { ondone } = show();
		await unfold();
		await tick('YouTube');
		await tick('Google');
		expect(box('YouTube')).toBeDisabled();
		expect(box('YouTube')).toHaveAccessibleDescription('Входит в «Google»');
		await pick('Направление', 'Напрямую');
		await fireEvent.click(add());
		expect(ondone.mock.calls[0][0]).toEqual(['google']);
		await tick('Google');
		expect([box('YouTube').disabled, box('YouTube').checked]).toEqual([false, true]);
	});

	it('blocking and lists for a rule need no direction', async () => {
		show();
		await tick('Реклама и трекеры');
		expect(screen.queryByLabelText('Направление')).toBeNull();
		expect(add()).toBeEnabled();
		cleanup();
		const { ondone } = show({ listsOnly: true });
		await tick('Telegram');
		expect(screen.queryByLabelText('Направление')).toBeNull();
		await fireEvent.click(add());
		expect(ondone.mock.calls[0][0]).toEqual(['telegram']);
	});

	it('the blocking set says how it is blocked, except in the lists of a rule', () => {
		show();
		expect(box('Реклама и трекеры')).toHaveAccessibleDescription('Заблокируется отдельным правилом');
		cleanup();
		show({ listsOnly: true });
		expect(box('Реклама и трекеры')).not.toHaveAccessibleDescription();
	});

	it('opening the window puts the focus inside it, not into the search', async () => {
		show();
		// Окно забирает фокус после отрисовки.
		await tickFocus();
		expect(screen.getByRole('dialog')).toContainElement(document.activeElement as HTMLElement);
		expect(document.activeElement).not.toBe(screen.getByLabelText('Найти набор'));
	});

	it('what is blocked is apart from what is restricted', async () => {
		show();
		await unfold();
		const names = (title: string) =>
			[...screen.getByRole('group', { name: title }).querySelectorAll('input')].map((x) => x.labels![0].textContent!.trim());
		// Реклама и «Заблокировано в России» — из частых; в разделах они не повторяются.
		expect(names('Часто выбирают').slice(-2)).toEqual([expect.stringMatching(/^Заблокировано в России/), expect.stringMatching(/^Реклама и трекеры/)]);
		expect(names('Ограничения')).toEqual(['Для взрослых (18+)', 'Недоступно из России']);
		expect(screen.queryByRole('group', { name: 'Реклама' })).toBeNull();
	});

	it('search keeps what is ticked and hides empty headings', async () => {
		show();
		await tick('Telegram');
		await fireEvent.input(screen.getByLabelText('Найти набор'), { target: { value: 'NETF' } });
		expect(screen.getAllByRole('checkbox')).toHaveLength(1);
		expect(screen.getAllByRole('heading', { level: 3 }).map((h) => h.textContent)).toEqual(['Готовые наборы', 'Часто выбирают']);
		await fireEvent.input(screen.getByLabelText('Найти набор'), { target: { value: 'нет такого' } });
		expect(screen.getByText('Ничего не нашлось')).toBeInTheDocument();
		await fireEvent.input(screen.getByLabelText('Найти набор'), { target: { value: '' } });
		expect(screen.getAllByRole('checkbox')).toHaveLength(POPULAR.length);
		expect(box('Telegram')).toBeChecked();
	});

	it('a set whose list is already there says so and takes no tunnel to download it', async () => {
		const { url } = CATALOG.find((x) => x.id === 'telegram')!;
		show({ model: model({ ruleSets: [{ tag: 'x', title: 'Мой', url, format: 'srs', updateInterval: null, via: null }] }) });
		expect(box('Telegram')).toHaveAccessibleDescription('Такой список уже есть, его настройки не изменятся');
		expect(box('Telegram')).toBeEnabled();
		// «Скачивать через» — только для новых.
		await tick('Telegram');
		expect([screen.queryByLabelText('Направление') !== null, screen.queryByLabelText('Скачивать через')]).toEqual([true, null]);
		await tick('YouTube');
		expect(screen.getByLabelText('Скачивать через')).toBeInTheDocument();
	});

	// Мутация: не запирать отмеченное в правиле или прятать его под «Все наборы» → красный.
	it('what the rule already has is ticked, locked and on screen, and is not added again', async () => {
		const folded = CATALOG.find((x) => !POPULAR.includes(x.id))!;
		const { ondone } = show({ listsOnly: true, taken: ['youtube', folded.id] });
		for (const name of ['YouTube', folded.name.ru]) {
			expect([box(name).checked, box(name).disabled]).toEqual([true, true]);
			expect(box(name)).toHaveAccessibleDescription('Уже в правиле');
		}
		expect(add()).toBeDisabled();
		await tick('Discord');
		await fireEvent.click(add());
		expect(ondone.mock.calls[0][0]).toEqual(['discord']);
	});
});
