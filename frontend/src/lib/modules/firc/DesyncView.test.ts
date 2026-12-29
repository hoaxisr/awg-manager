import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { invalidateResource } from '$lib/stores/storeRegistry';
import type { FircStatus } from './api';
import { checkRes, fircStatus, flush, live, memoryRow, tunnel, way } from './fixtures.test-helper';

const h = vi.hoisted(() => ({ getStatus: vi.fn(), get: vi.fn(), put: vi.fn(), post: vi.fn(), del: vi.fn() }));
vi.mock('./api', async (orig) => ({
	...(await orig<typeof import('./api')>()),
	getStatus: h.getStatus,
	v1: { get: h.get, put: h.put, post: h.post, del: h.del },
}));
vi.mock('$lib/api/tunnels', () => ({ list: async () => [] }));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn(), afterNavigate: vi.fn() }));

import DesyncView from './DesyncView.svelte';

const bypass = tunnel('d', { description: 'Обход', device: 'tunvless1', desync: true, desyncFallback: 'n' });
const other = tunnel('n', { description: 'Нидерланды', device: 'tunvless0' });

/** `fircd`: чтения по путям, записи удаются. */
function server(over: Record<string, unknown> = {}) {
	const data: Record<string, unknown> = {
		'/tunnels': { tunnels: [bypass, other] },
		'/tunnels/state': { tunnels: [live('d', { desyncKeys: 2 })] },
		'/tunnels/d/desync': { keys: [memoryRow('telegram.org', { wins: 48, losses: 1 }), memoryRow('telegra.ph', { wins: 0, via: 'fallback', at: 1 })], full: true },
		'/tunnels/d/desync?all=1': { keys: [memoryRow('all.example')] },
		'/strategies': { strategies: [way('golden:1', { parts: [{ kind: 'split' }] }), way('quic:1'), way('user:my', { name: 'my', text: 'MY', stats: { won: 2, tried: 3, names: ['a.com'] } })] },
		'/strategy-files': { files: [{ name: 'x.bin', size: 3, at: 1, usedBy: ['my'] }] },
		'/strategy-check': checkRes({ state: 'idle', id: 0 }),
		'/strategy-finds': { id: 0, site: '', set: '', found: [] },
		'/system/interfaces': { interfaces: [{ id: 'ppp0', role: 'wan' }] },
		...over,
	};
	h.get.mockImplementation(async (path: string) => data[path]);
	h.put.mockResolvedValue({});
	h.post.mockImplementation(async (path: string) => (path === '/strategy-check' ? { id: 7 } : {}));
	h.del.mockResolvedValue({});
	return data;
}

async function open(status: FircStatus = fircStatus()) {
	h.getStatus.mockResolvedValue(status);
	render(DesyncView, { props: { id: 'd' } });
	await flush();
}
const click = async (name: string) => {
	await fireEvent.click(screen.getByRole('button', { name }));
	await flush();
};
const type = async (label: string, value: string) => {
	await fireEvent.input(screen.getByLabelText(label), { target: { value } });
	await flush();
};
const confirm = async (label: string) => {
	await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: label }));
	await flush();
};
const openWays = (name: () => string) => click(m.m_firc_open_named({ name: name() }));
const card = (id: string) => document.querySelector<HTMLElement>(`[data-card="${id}"]`)!;

afterEach(() => {
	cleanup();
	vi.resetAllMocks();
});

describe('страница обхода без сервера', () => {
	it('shows what worked, the ways and the fallback', async () => {
		server();
		await open();
		expect(card('memory')).toHaveTextContent('telegram.org');
		expect(card('memory')).toHaveTextContent(m.m_firc_row_lost_via({ name: 'Нидерланды' }));
		expect(card('ways')).toHaveTextContent(m.m_firc_ways_builtin_count({ sites: 1, quic: 1 }));
		expect(card('ways')).toHaveTextContent(m.m_firc_files_count({ count: 1 }));
		expect(card('uplink')).toHaveTextContent('Нидерланды');
	});

	// Мутация: писать набор из памяти, а не из свежего чтения; терять соседний туннель.
	it('switches the bypass on a fresh set', async () => {
		const data = server();
		await open();
		data['/tunnels'] = { tunnels: [bypass, { ...other, description: 'Чужая правка' }] };
		await fireEvent.click(screen.getByRole('checkbox', { name: m.m_firc_desync_toggle() }));
		await flush();
		expect(h.put).toHaveBeenCalledWith('/tunnels', { tunnels: [{ ...bypass, enable: false }, { ...other, description: 'Чужая правка' }] });
	});

	// Мутация: не убирать поле, когда запасного пути нет; писать выход не тем видом.
	it('writes the uplink and drops the fallback', async () => {
		server();
		await open();
		const choose = async (field: () => string, option: string) => {
			await click(field());
			await fireEvent.click(screen.getByRole('option', { name: new RegExp(option) }));
			await flush();
		};
		await choose(m.m_firc_uplink, 'ppp0');
		expect(h.put.mock.calls[0][1].tunnels[0].uplink).toEqual({ kind: 'iface', ref: 'ppp0' });
		await choose(m.m_firc_fallback, m.m_firc_fallback_none());
		expect(h.put.mock.calls[1][1].tunnels[0]).not.toHaveProperty('desyncFallback');
	});

	// Мутации: забыть без вопроса; забыть не тот протокол; «забыть всё» не той ручкой.
	it('forgets one row or everything only after a question', async () => {
		server();
		await open();
		await click(m.m_firc_row_menu({ name: 'telegram.org' }));
		await fireEvent.click(screen.getByRole('menuitem', { name: m.m_firc_search_again() }));
		await flush();
		expect(h.post).not.toHaveBeenCalled();
		await confirm(m.m_firc_search_again());
		expect(h.post).toHaveBeenLastCalledWith('/tunnels/d/desync/forget', { key: 'telegram.org', proto: 'tcp' });
		await click(m.m_firc_clear());
		expect(h.post).toHaveBeenCalledTimes(1);
		await confirm(m.m_firc_clear());
		expect(h.post).toHaveBeenLastCalledWith('/tunnels/d/desync/clear');
	});

	// Мутации: не просить все строки по кнопке или при поиске.
	it('asks for every row when told to or when searching a full table', async () => {
		server();
		await open();
		await click(m.m_firc_show_all());
		expect(card('memory')).toHaveTextContent('all.example');
		await click(m.m_firc_show_less());
		expect(card('memory')).toHaveTextContent('telegram.org');
		await type(m.m_firc_memory_find(), 'all');
		expect(card('memory')).toHaveTextContent('all.example');
	});

	// Мутация: потерять прочитанное при отказе полного чтения.
	it('keeps the rows when the full read fails', async () => {
		const data = server();
		await open();
		h.get.mockImplementation(async (path: string) => {
			if (path.endsWith('all=1')) throw new Error('504');
			return data[path];
		});
		await click(m.m_firc_show_all());
		expect(card('memory')).toHaveTextContent(m.m_firc_memory_lost());
		expect(card('memory')).toHaveTextContent('telegram.org');
	});

	// Мутация: оставить кнопки отдельной службе.
	it('read only: nothing to change', async () => {
		server();
		await open(fircStatus({ owner: 'user' }));
		for (const name of [m.m_firc_find_open(), m.m_firc_add_open(), m.m_firc_clear(), m.m_firc_row_menu({ name: 'telegram.org' })])
			expect(screen.queryByRole('button', { name })).toBeNull();
		expect(screen.getByRole('checkbox', { name: m.m_firc_desync_toggle() })).toBeDisabled();
		await openWays(m.m_firc_ways_own);
		expect(screen.queryByRole('button', { name: m.m_firc_own_delete_named({ name: 'my' }) })).toBeNull();
	});

	it('says that there is no such bypass', async () => {
		server({ '/tunnels': { tunnels: [other] } });
		await open();
		expect(screen.getByText(m.m_firc_desync_gone())).toBeInTheDocument();
	});
});

describe('окна способов', () => {
	// Мутация: удалить без вопроса или чужой способ.
	it('lists own ways and deletes one after a question', async () => {
		server();
		await open();
		await openWays(m.m_firc_ways_own);
		expect(screen.getByRole('dialog')).toHaveTextContent(m.m_firc_own_opens({ names: 'a.com', count: 2 }));
		await click(m.m_firc_own_delete_named({ name: 'my' }));
		expect(h.del).not.toHaveBeenCalled();
		const asked = screen.getAllByRole('dialog').at(-1)!;
		await fireEvent.click(within(asked).getByRole('button', { name: m.common_delete() }));
		await flush();
		expect(h.del).toHaveBeenCalledWith('/strategies/my');
	});

	const own = (name: string, over = {}) => way(`user:${name}`, { name, text: name, ...over });
	const ordered = (order?: { above: string[]; below: string[] }) => ({ strategies: [own('a'), own('b'), own('c')], order });

	// Мутации: порядок не из ответа; встроенные не на месте; сдвиг не пишется или пишется не в ту сторону.
	it('shows own ways in the order they are tried and moves one', async () => {
		server({ '/strategies': ordered({ above: ['b'], below: ['a'] }) });
		await open();
		await openWays(m.m_firc_ways_own);
		// `c` в порядке не назван: `fircd` пробует его первым.
		expect(screen.getByRole('dialog').textContent!.replace(/\s+/g, ' ')).toMatch(new RegExp(`c .*b .*${m.m_firc_own_builtin_here()}.*a `));
		expect(screen.getByRole('button', { name: m.m_firc_own_up({ name: 'c' }) })).toBeDisabled();
		expect(screen.getByRole('button', { name: m.m_firc_own_down({ name: 'a' }) })).toBeDisabled();
		await click(m.m_firc_own_down({ name: 'b' }));
		expect(h.put).toHaveBeenLastCalledWith('/strategies/order', { above: ['c'], below: ['b', 'a'] });
		await click(m.m_firc_own_up({ name: 'b' }));
		expect(h.put).toHaveBeenLastCalledWith('/strategies/order', { above: ['b', 'c'], below: ['a'] });
		await click(m.m_firc_own_auto());
		expect(h.put).toHaveBeenLastCalledWith('/strategies/order', { above: [], below: [] });
	});

	it('starts its own order from the automatic one', async () => {
		server({ '/strategies': ordered() });
		await open();
		await openWays(m.m_firc_ways_own);
		expect(screen.getByRole('dialog')).toHaveTextContent(m.m_firc_own_order_auto());
		expect(screen.queryByRole('button', { name: m.m_firc_own_auto() })).toBeNull();
		await click(m.m_firc_own_down({ name: 'c' }));
		expect(h.put).toHaveBeenLastCalledWith('/strategies/order', { above: ['a', 'b'], below: ['c'] });
	});

	// Мутации: английский текст в строке; слова незнакомой причины потеряны.
	it('says why an own way cannot run, the daemon words only under details', async () => {
		server({
			'/strategies': {
				strategies: [own('a', { code: 'file', arg: 'x.bin', error: 'the file x.bin is missing' }), own('b', { code: 'brand_new', error: 'odd words' })],
			},
		});
		await open();
		await openWays(m.m_firc_ways_own);
		const dialog = screen.getByRole('dialog');
		expect(dialog).toHaveTextContent(m.m_firc_found_refused({ reason: `${m.m_firc_why_file()}: x.bin` }));
		expect(dialog).not.toHaveTextContent('is missing');
		expect(dialog).toHaveTextContent(m.m_firc_found_unknown());
		expect(dialog.querySelector('details code')).toHaveTextContent('odd words');
	});

	// Мутации: ход не по части `strategies`.
	it('follows a running search by the daemon notices', async () => {
		const data = server({ '/strategy-check': checkRes({ id: 7, mode: 'find', done: 5, total: 100 }) });
		await open();
		await click(m.m_firc_find_open());
		data['/strategy-check'] = checkRes({ id: 7, mode: 'find', done: 9, total: 100 });
		invalidateResource('firc.data', 'strategies');
		await vi.waitFor(() => expect(screen.getByRole('dialog')).toHaveTextContent(m.m_firc_run_progress({ done: 9, total: 100 })));
	});

	// Мутации: перезапуск без вопроса; после «Отмена»; согласие не перезапускает.
	it('restarts the bypass only after a question', async () => {
		server();
		await open();
		await click(m.m_firc_restart());
		expect(screen.getByRole('dialog')).toHaveTextContent(m.m_firc_restart_text());
		await confirm(m.common_cancel());
		expect(h.post).not.toHaveBeenCalled();
		await click(m.m_firc_restart());
		await confirm(m.m_firc_restart());
		expect(h.post).toHaveBeenCalledWith('/tunnels/d/restart');
	});

	// Мутации: грузить не в base64 или не под именем файла.
	it('uploads a file and shows the built-in ways', async () => {
		server();
		await open();
		await openWays(m.m_firc_ways_files);
		expect(screen.getByRole('dialog')).toHaveTextContent(m.m_firc_file_used({ names: 'my' }));
		const input = document.querySelector<HTMLInputElement>('[data-testid="file-link"]')!;
		Object.defineProperty(input, 'files', { value: [new File(['hi'], 'y.bin')] });
		await fireEvent.change(input);
		await flush();
		expect(h.put).toHaveBeenCalledWith('/strategy-files/y.bin', { data: 'aGk=' });
		await click(m.common_close());
		await openWays(m.m_firc_ways_builtin);
		expect(screen.getByRole('dialog')).toHaveTextContent(m.m_firc_way_golden({ n: '1' }));
		expect(screen.getByRole('dialog')).toHaveTextContent('Разбивка');
	});

	const parsed = {
		found: [
			{ n: 1, state: 'ok', proto: 'tcp', name: 'strategy-1', text: 'A', parts: [{ kind: 'fake' }] },
			{ n: 2, state: 'known', proto: 'tcp', name: 'strategy-2', text: 'B', same: 'golden:1' },
			{ n: 3, state: 'refused', proto: 'tcp', name: 'strategy-3', text: 'C', error: 'no' },
		],
		free: 9,
		freeQuic: 3,
	};
	const add = async () => {
		h.post.mockImplementation(async (path: string) => (path === '/strategies/parse' ? parsed : path === '/strategy-check' ? { id: 7 } : {}));
		await click(m.m_firc_add_open());
		await type(m.m_firc_paste(), 'paste');
		await click(m.m_firc_parse());
	};

	// Мутации: сохранять известный и отвергнутый; не брать изменённое имя; не закрывать окно.
	it('parses a paste and saves only what can be saved', async () => {
		server();
		await open();
		await add();
		await type(m.m_firc_pick_name({ label: m.m_firc_found_number({ n: 1 }) }), 'mine');
		h.post.mockClear();
		await click(m.m_firc_add_chosen({ count: 1 }));
		expect(h.post).toHaveBeenCalledWith('/strategies', { strategies: [{ name: 'mine', text: 'A' }] });
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	// Мутации: проверять не выбранное или без туннеля; показывать строки чужой проверки.
	it('checks the chosen ones on the sites and shows the table of its own check only', async () => {
		const data = server();
		await open();
		await add();
		await type(m.m_firc_sites(), 'a.com b.com');
		const cells = [{ state: 'end', opened: 3, tried: 3 }, { state: 'run', opened: 0, tried: 1 }];
		const sites = ['a.com', 'b.com'].map((host) => ({ host, tcp: { state: 'closed' as const, opened: 0, tried: 3 } }));
		data['/strategy-check'] = checkRes({ id: 7, sites, pick: [1, 2], rows: [{ n: 1, proto: 'tcp', cells: cells as never }] });
		await click(m.m_firc_check_start());
		expect(h.post).toHaveBeenCalledWith('/strategy-check', { tunnel: 'd', sites: ['a.com', 'b.com'], text: 'paste', pick: [1, 2] });
		const table = screen.getByRole('table');
		expect(table).toHaveTextContent(m.m_firc_cell_opened({ opened: 3, tried: 3 }));
		expect(table).toHaveTextContent('strategy-1');
		await click(m.m_firc_stop());
		expect(h.del).toHaveBeenCalledWith('/strategy-check?id=7');
		await type(m.m_firc_paste(), 'paste 2');
		await click(m.m_firc_parse());
		expect(screen.queryByRole('table')).toBeNull();
	});

	// Мутация: проверять сохранённый способ без его текста.
	it('opens the check of an own way with its text parsed', async () => {
		server();
		await open();
		h.post.mockResolvedValue(parsed);
		await openWays(m.m_firc_ways_own);
		await click(m.m_firc_own_check_named({ name: 'my' }));
		expect(h.post).toHaveBeenCalledWith('/strategies/parse', { text: 'MY' });
	});

	const finds = {
		id: 7,
		site: 'a.com',
		set: 'full',
		found: [
			{ family: 1, ms: 40, opened: 3, tried: 3, name: 'strategy-1', text: 'F1' },
			{ family: 1, ms: 90, opened: 3, tried: 3, name: 'strategy-2', text: 'F2' },
		],
	};

	// Мутации: не тот набор или сайт; добавлять, пока идёт; не показывать ход.
	it('searches for a site, stops and adds the best find', async () => {
		const data = server();
		await open();
		await click(m.m_firc_find_open());
		await type(m.m_firc_find_site(), 'https://A.com/x');
		await click(m.m_firc_set_full());
		data['/strategy-check'] = checkRes({ id: 7, mode: 'find', done: 5, total: 100 });
		data['/strategy-finds'] = finds;
		await click(m.m_firc_find_start());
		expect(h.post).toHaveBeenCalledWith('/strategy-check', { tunnel: 'd', sites: ['a.com'], find: 'full' });
		expect(screen.getByRole('dialog')).toHaveTextContent(m.m_firc_run_progress({ done: 5, total: 100 }));
		expect(screen.getByRole('button', { name: m.m_firc_add_chosen({ count: 1 }) })).toBeDisabled();
		data['/strategy-check'] = checkRes({ id: 7, mode: 'find', state: 'stopped' });
		await click(m.m_firc_stop());
		expect(h.del).toHaveBeenCalledWith('/strategy-check?id=7');
		expect(screen.getByRole('button', { name: m.m_firc_find_alike({ count: 1 }) })).toBeInTheDocument();
		await click(m.m_firc_add_chosen({ count: 1 }));
		expect(h.post).toHaveBeenLastCalledWith('/strategies', { strategies: [{ name: 'strategy-1', text: 'F1' }] });
	});
});
