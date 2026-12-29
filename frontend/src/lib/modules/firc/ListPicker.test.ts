// Окно выбора списков FIRC: плитки без каталога, один набор — один список, предел группы.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { flush } from '$lib/test-utils/flush';
import { group, list } from './fixtures.test-helper';
import ListDrawer from './ListDrawer.svelte';
import { listCatalog } from './groupsApi';

vi.mock('./groupsApi', () => ({ listCatalog: vi.fn() }));

beforeEach(() => {
	vi.mocked(listCatalog).mockReturnValue(new Promise(() => {}));
});
afterEach(cleanup);

async function open(lists = [] as ReturnType<typeof list>[]) {
	const ondone = vi.fn();
	render(ListDrawer, { props: { group: group('a', { lists }), names: { interfaces: [], tunnels: [], states: [], coreTunnels: [] }, ondone, onclose: vi.fn() } });
	await flush();
	return ondone;
}
const box = (name: string) => screen.getByRole<HTMLInputElement>('checkbox', { name });
const press = async (el: Element) => {
	await fireEvent.click(el);
	await flush();
};
const find = async (value: string) => {
	await fireEvent.input(screen.getByRole('searchbox'), { target: { value } });
	await flush();
};
const add = () => screen.getByRole<HTMLButtonElement>('button', { name: m.common_add() });
const filled = (count: number) => Array.from({ length: count }, (_, i) => list(`l${i}`));

describe('выбор списков', () => {
	it('the ready sets work while the catalog is loading or has failed', async () => {
		const ondone = await open();
		// Без поиска о каталоге ни слова: плитки не сдвинутся, когда он придёт.
		expect(screen.queryByText(m.m_firc_catalog_loading())).toBeNull();
		await find('you');
		expect(screen.getByText(m.m_firc_catalog_loading())).toBeInTheDocument();
		await press(box('YouTube'));
		await press(add());
		expect(ondone.mock.calls[0][0].map((l: { url: string }) => l.url)).toEqual(['https://repo.hoaxisr.ru/rulesets/srs/youtube.srs']);
		cleanup();
		vi.mocked(listCatalog).mockRejectedValue(new Error('нет сети'));
		await open();
		await find('you');
		expect(screen.getByRole('alert')).toHaveTextContent(m.m_firc_catalog_failed());
		expect(box('YouTube')).toBeEnabled();
	});

	it('a set the group has under another address is marked and not added again', async () => {
		await open([list('y', { url: 'https://raw.githubusercontent.com/hoaxisr/rulesets/master/srs/youtube.srs' })]);
		expect(box('YouTube').closest('.tile')).toHaveTextContent(m.m_sets_there());
		await press(box('YouTube'));
		expect(add()).toBeDisabled();
	});

	it('the block notice names the direction', async () => {
		await open();
		await press(box('Реклама и трекеры'));
		expect(box('Реклама и трекеры')).toHaveAccessibleDescription('Подойдёт группе, где «Что делать» — «Заблокировать»');
	});

	it('more than a group takes cannot be added, and the extra is counted', async () => {
		await open(filled(15));
		await press(box('Instagram'));
		expect(add()).toBeEnabled();
		await press(box('Telegram'));
		expect(add()).toBeDisabled();
		expect(screen.getByText(m.m_firc_lists_excess({ max: 16, count: 1 }))).toBeInTheDocument();
		// Вошедшее в выбранный набор не считается.
		await press(box('Telegram'));
		await press(screen.getByRole('button', { name: /^Все наборы/ }));
		await press(box('Meta — все сервисы'));
		expect(add()).toBeEnabled();
	});

	it('a group already over the limit is not told off before a choice', async () => {
		await open(filled(17));
		expect(screen.queryByText(m.m_firc_lists_excess({ max: 16, count: 1 }))).toBeNull();
	});
});
