// Окно «Новая группа» на настоящем сторе; подменены только запросы.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { flush } from '$lib/test-utils/flush';
import { catalog, group, openGroups } from './fixtures.test-helper';
import type { Group } from './groupTypes';
import NewGroupDrawer from './NewGroupDrawer.svelte';

const h = vi.hoisted(() => ({ get: vi.fn(), post: vi.fn(), put: vi.fn() }));
vi.mock('./api', () => ({ v1: h }));

let server: Group[];
beforeEach(() => {
	vi.resetAllMocks();
	server = [group('old', { name: 'Старая' })];
	h.get.mockImplementation(async (path: string) => {
		if (path === '/groups/list/catalog') return catalog();
		if (path.startsWith('/groups')) return { groups: server };
		return { interfaces: [{ id: 'nwg0', role: 'tunnel' }], tunnels: [] };
	});
	h.post.mockImplementation(async (_: string, body: Group) => {
		server = [...server, { ...body, id: 'new' }];
		return server.at(-1);
	});
	h.put.mockImplementation(async (path: string, body: { groups: Group[] }) => {
		if (path.startsWith('/groups?')) server = body.groups;
	});
});
afterEach(cleanup);

async function open() {
	const ondone = vi.fn();
	render(NewGroupDrawer, { props: { store: await openGroups(), ondone, onclose: vi.fn() } });
	await flush();
	return ondone;
}
const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const create = () => button(m.m_firc_new_create());
const press = async (el: Element) => {
	await fireEvent.click(el);
	await flush();
};
const direct = async (name = /^nwg0/) => {
	await press(screen.getByLabelText(m.m_firc_card_target()));
	await press(screen.getByRole('option', { name }));
};
const tile = (name: string) => screen.getByRole('checkbox', { name });
const name = () => screen.getByLabelText<HTMLInputElement>(m.m_proxy_new_name());
const type = async (field: Element, value: string) => {
	await fireEvent.input(field, { target: { value } });
	await flush();
};

describe('новая группа', () => {
	// Мутации: создать без состава; подставить первый туннель; затирать введённое название; не переставить в начало.
	it('takes its name from the tiles until one is typed, and is put first', async () => {
		await open();
		// Название есть, а состава нет.
		await type(name(), 'Пусто');
		expect(create()).toBeDisabled();
		cleanup();
		const ondone = await open();
		await press(tile('Netflix'));
		await press(tile('Spotify'));
		// Туннель сам не выбирается.
		expect(create()).toBeDisabled();
		await direct();
		expect(create()).toBeEnabled();
		expect(name()).toHaveValue('Netflix и Spotify');
		await type(name(), 'Кино');
		await press(tile('Spotify'));
		expect(name()).toHaveValue('Кино');
		await press(create());
		expect(h.post).toHaveBeenCalledExactlyOnceWith('/groups?save=true', {
			name: 'Кино',
			interface: 'nwg0',
			enable: true,
			lists: [{ id: expect.stringMatching(/^[0-9a-f]{8}$/), url: 'https://repo.hoaxisr.ru/rulesets/srs/netflix.srs', interval: 86400, fetchVia: 'wan' }],
			rules: [],
		});
		expect(h.put.mock.calls[0][0]).toBe('/groups?save=true');
		expect(h.put.mock.calls[0][1].groups.map((g: Group) => g.id)).toEqual(['new', 'old']);
		expect(ondone).toHaveBeenCalledExactlyOnceWith(false);
	});

	it('says the group stayed at the bottom when the order was refused', async () => {
		const ondone = await open();
		h.put.mockRejectedValue(new ApiError('firc.daemon', 'нет', 400));
		await press(tile('Netflix'));
		await direct();
		await press(create());
		expect(ondone).toHaveBeenCalledExactlyOnceWith(true);
	});

	it('at the bottom: nothing to reorder', async () => {
		await open();
		await press(tile('Netflix'));
		await direct();
		await press(screen.getByLabelText(m.m_firc_new_place()));
		await press(screen.getByRole('option', { name: m.m_firc_new_last() }));
		await press(create());
		expect(h.put).not.toHaveBeenCalled();
	});

	// Мутации: пустить без названия; потерять свои сайты; показать адрес в отказе.
	it('own sites and a list by link; a refusal keeps the link to itself', async () => {
		await open();
		await press(button(m.m_firc_card_rules()));
		await type(screen.getByLabelText(m.m_firc_lines_label()), 'a.example');
		await direct();
		expect(create()).toBeDisabled();
		await type(name(), 'Своё');
		expect(create()).toBeEnabled();
		await press(button(m.m_firc_list_by_url()));
		await type(screen.getByLabelText(m.m_firc_list_url()), 'x.example/SECRET');
		expect(create()).toBeDisabled();
		await type(screen.getByLabelText(m.m_firc_list_url()), 'https://x.example/l?key=SECRET');
		h.post.mockRejectedValueOnce(new ApiError('firc.daemon', 'bad https://x.example/l?key=SECRET', 400));
		await press(create());
		expect(h.post.mock.calls[0][1]).toMatchObject({
			rules: [{ rule: 'a.example', type: 'namespace', enable: true }],
			lists: [{ url: 'https://x.example/l?key=SECRET' }],
		});
		const alert = screen.getByRole('alert');
		expect(alert).toHaveTextContent('bad …');
		expect(alert).not.toHaveTextContent('SECRET');
	});

	it('a set of the catalog is found by search', async () => {
		await open();
		expect(screen.queryByRole('checkbox', { name: 'habr · sagernet' })).toBeNull();
		await type(screen.getByRole('searchbox', { name: m.m_firc_service_search() }), 'habr');
		await press(tile('habr · sagernet'));
		await type(screen.getByRole('searchbox', { name: m.m_firc_service_search() }), '');
		expect(tile('habr · sagernet')).toBeChecked();
		expect(name()).toHaveValue('habr');
		expect(within(document.body).queryByRole('checkbox', { name: 'rkn · hoaxisr' })).toBeNull();
	});
});
