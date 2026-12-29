// Страница обхода без сервера: перезапуск процесса, окна, открытые заново, и отказы.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, screen } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { invalidateResource } from '$lib/stores/storeRegistry';
import { bypass, card, click, confirm, h, open, server, openWays, other, type } from './desyncPage.test-helper';
import { flush } from '$lib/test-utils/flush';
import { checkRes, fircStatus, group, live, memoryRow, tunnel, way } from './fixtures.test-helper';

const dialog = () => screen.getByRole('dialog');
const changed = async (part: 'tunnels' | 'strategies', done: () => void) => {
	invalidateResource('firc.data', part);
	await vi.waitFor(done);
	await flush();
};
const paths = () => h.get.mock.calls.map(([path]) => path as string);
const pickFile = async (name: string) => {
	const input = document.querySelector<HTMLInputElement>('[data-testid="file-link"]')!;
	Object.defineProperty(input, 'files', { configurable: true, value: [new File(['hi'], name)] });
	await fireEvent.change(input);
	await flush();
};

const parsed = {
	found: [
		{ n: 1, state: 'ok', proto: 'tcp', name: 'strategy-1', text: 'A' },
		{ n: 2, state: 'ok', proto: 'quic', name: 'strategy-2', text: 'B' },
		{ n: 3, state: 'file', proto: 'tcp', name: 'strategy-3', text: 'C', arg: 'y.bin' },
	],
	free: 9,
	freeQuic: 3,
};
const posts = (res: unknown = parsed) =>
	h.post.mockImplementation(async (path: string) => (path === '/strategies/parse' ? res : path === '/strategy-check' ? { id: 7 } : {}));
const parse = async (res?: unknown) => {
	posts(res);
	await click(m.m_firc_add_open());
	await type(m.m_firc_paste(), 'paste');
	await click(m.m_firc_parse());
};
const nameField = (n: number) => m.m_firc_pick_name({ label: m.m_firc_found_number({ n }) });
const addButton = (count: number) => screen.getByRole('button', { name: m.m_firc_add_chosen({ count }) });
const cells = [{ state: 'end', opened: 3, tried: 3 }];
const running = () => checkRes({ id: 7, sites: [{ host: 'a.com' }], pick: [1], rows: [{ n: 1, proto: 'tcp', cells: cells as never }] });

describe('память после перезапуска процесса', () => {
	// Мутация: не перечитывать память по части `tunnels`.
	it('reads the snapshot again when the tunnel changes', async () => {
		const data = server({ '/tunnels/d/desync': { keys: [] } });
		await open();
		data['/tunnels/d/desync'] = { keys: [memoryRow('back.example')] };
		await changed('tunnels', () => expect(card('memory')).toHaveTextContent('back.example'));
	});

	// Мутации: просить все строки у лежащего; не перечитать после смены состояния; не сбрасывать «все» с очисткой поиска.
	it('asks for every row only while the bypass runs', async () => {
		const data = server();
		await open();
		await type(m.m_firc_memory_find(), 'all');
		await type(m.m_firc_memory_find(), '');
		expect(card('memory')).toHaveTextContent('telegram.org');
		await click(m.m_firc_show_all());
		data['/tunnels/state'] = { tunnels: [live('d', { status: 'starting' })] };
		h.get.mockClear();
		// Одно событие: память читается вместе с состоянием и ещё раз, когда оно пришло.
		await changed('tunnels', () => expect(paths()).toContain('/tunnels/d/desync'));
		expect(paths().filter((p) => p.startsWith('/tunnels/d/desync')).at(-1)).toBe('/tunnels/d/desync');
	});

	// Мутации: «Искать заново» без процесса; «Забыть всё» спрятано у выключенного с пустым снимком.
	it('offers only what works without the process', async () => {
		server({ '/tunnels/state': { tunnels: [live('d', { status: 'starting' })] } });
		await open();
		await click(m.m_firc_row_menu({ name: 'telegram.org' }));
		expect(screen.getByRole('menuitem', { name: m.m_firc_search_again() })).toBeDisabled();
		cleanup();
		server({ '/tunnels': { tunnels: [{ ...bypass, enable: false }, other] }, '/tunnels/d/desync': { keys: [] } });
		await open();
		expect(screen.getByRole('button', { name: m.m_firc_clear() })).toBeEnabled();
	});

	// Мутация: «не найден» о закреплённом без побед.
	it('names the pinned way that has not won yet', async () => {
		server({ '/tunnels/d/desync': { keys: [memoryRow('p.example', { wins: 0, pinned: 'golden:1', strategy: undefined })] } });
		await open();
		expect(card('memory')).not.toHaveTextContent(m.m_firc_row_lost());
		expect(card('memory')).toHaveTextContent(m.m_firc_row_pinned({ way: 'Разбивка' }));
	});
});

describe('окно добавления, открытое заново', () => {
	// Мутации: проверка живёт в окне; ход спрятан без разбора; номер не переживает перезагрузку.
	it('finds its running check after being closed and after a reload', async () => {
		const data = server();
		await open();
		await parse();
		data['/strategy-check'] = running();
		await click(m.m_firc_check_start());
		await click(m.common_cancel());
		await click(m.m_firc_add_open());
		expect(screen.getByRole('table')).toHaveTextContent('strategy-1');
		await type(m.m_firc_paste(), 'paste!');
		expect(screen.queryByRole('table')).toBeNull();
		expect(screen.getByRole('button', { name: m.m_firc_stop() })).toBeInTheDocument();
		cleanup();
		server({ '/strategy-check': running() });
		posts();
		await open();
		await click(m.m_firc_add_open());
		expect(screen.getByLabelText(m.m_firc_paste())).toHaveValue('paste');
		expect(screen.getByRole('table')).toBeInTheDocument();
	});

	// Мутации: сайты не запоминаются.
	it('remembers the sites to check on', async () => {
		server();
		await open();
		await parse();
		await type(m.m_firc_sites(), 'b.com');
		await click(m.m_firc_check_start());
		cleanup();
		server();
		await open();
		await parse();
		expect(screen.getByLabelText(m.m_firc_sites())).toHaveValue('b.com');
	});

	// Мутация: повторный разбор того же текста стирает имена и галочки.
	it('keeps names and marks when a missing file is uploaded', async () => {
		server();
		await open();
		await parse();
		await type(nameField(1), 'mine');
		await fireEvent.click(screen.getByRole('checkbox', { name: m.m_firc_found_number({ n: 2 }) }));
		await pickFile('other.bin');
		expect(h.put).toHaveBeenCalledWith('/strategy-files/y.bin', { data: 'aGk=' });
		expect(screen.getByLabelText(nameField(1))).toHaveValue('mine');
		expect(screen.getByRole('checkbox', { name: m.m_firc_found_number({ n: 2 }) })).not.toBeChecked();
	});

	// Мутация: ответ на старый текст ложится под новый.
	it('drops the answer about a text that was changed meanwhile', async () => {
		server();
		await open();
		let answer!: (v: unknown) => void;
		h.post.mockImplementation(() => new Promise((done) => (answer = done)));
		await click(m.m_firc_add_open());
		await type(m.m_firc_paste(), 'old');
		await click(m.m_firc_parse());
		await type(m.m_firc_paste(), 'new');
		answer(parsed);
		await flush();
		expect(dialog()).not.toHaveTextContent(m.m_firc_found_number({ n: 1 }));
	});

	// Мутации: не считать лишних; забыть отдельный предел QUIC.
	it('does not offer more than fircd will take', async () => {
		server();
		await open();
		await parse({ ...parsed, freeQuic: 0 });
		expect(addButton(2)).toBeDisabled();
		expect(dialog()).toHaveTextContent(m.m_firc_over_room({ count: 1 }));
		await fireEvent.click(screen.getByRole('checkbox', { name: m.m_firc_found_number({ n: 2 }) }));
		expect(addButton(1)).toBeEnabled();
	});

	// Мутация: число лишних из отказа потеряно.
	it('says how many are too many when fircd refuses', async () => {
		server();
		await open();
		await parse();
		h.post.mockRejectedValue(new ApiError('firc.daemon', 'over', 409, { code: 'room', arg: '3' }));
		await click(m.m_firc_add_chosen({ count: 2 }));
		expect(dialog()).toHaveTextContent(m.m_firc_over_by({ count: '3' }));
	});
});

describe('подбор', () => {
	const done = () => checkRes({ id: 9, mode: 'find', state: 'done', end: 'enough', sites: [{ host: 'a.com' }] });
	const finds = { id: 9, site: 'a.com', set: 'quick', found: [{ family: 1, ms: 1, opened: 3, tried: 3, name: 'strategy-1', text: 'F' }] };
	const note = () => screen.queryByText(m.m_firc_find_news({ site: 'a.com' }));

	// Мутации: нет пометки; пометка не гаснет после просмотра или возвращается после перезагрузки.
	it('tells on the page about a finished search until it is looked at', async () => {
		server({ '/strategy-check': done(), '/strategy-finds': finds });
		await open();
		expect(note()).toBeInTheDocument();
		await click(m.m_firc_find_news_open());
		expect(dialog()).toHaveTextContent(m.m_firc_find_result({ site: 'a.com', count: 1 }));
		await fireEvent.click(screen.getAllByRole('button', { name: m.common_close() }).at(-1)!);
		await flush();
		expect(note()).toBeNull();
		cleanup();
		server({ '/strategy-check': done(), '/strategy-finds': finds });
		await open();
		expect(note()).toBeNull();
	});

	// Мутация: запуск не забывает просмотренный номер.
	it('tells again when a restarted fircd reuses the number', async () => {
		const data = server({ '/strategy-check': done(), '/strategy-finds': finds });
		await open();
		await click(m.m_firc_find_news_open());
		await fireEvent.click(screen.getAllByRole('button', { name: m.common_close() }).at(-1)!);
		await flush();
		h.post.mockImplementation(async (path: string) => (path === '/strategy-check' ? { id: 9 } : { nodes: [] }));
		data['/strategy-check'] = checkRes({ id: 9, mode: 'find', sites: [{ host: 'a.com' }] });
		await click(m.m_firc_find_open());
		await type(m.m_firc_find_site(), 'a.com');
		await click(m.m_firc_find_start());
		await fireEvent.click(screen.getAllByRole('button', { name: m.common_close() }).at(-1)!);
		await flush();
		data['/strategy-check'] = done();
		await changed('strategies', () => expect(note()).toBeInTheDocument());
	});

	// Мутации: пометка о чужой проверке или идущем подборе.
	it('keeps quiet about a check and a running search', async () => {
		server({ '/strategy-check': checkRes({ id: 9, state: 'done', sites: [{ host: 'a.com' }] }) });
		await open();
		expect(note()).toBeNull();
		cleanup();
		server({ '/strategy-check': checkRes({ id: 9, mode: 'find', sites: [{ host: 'a.com' }] }) });
		await open();
		expect(note()).toBeNull();
	});

	// Мутации: «перебраны все способы», когда не перебиралось ничего.
	it.each([
		['open', () => m.m_firc_end_open()],
		['no_address', () => m.m_firc_end_no_address()],
		['no_dns', () => m.m_firc_end_no_dns()],
	] as const)('says nothing was tried: %s', async (state, words) => {
		server({ '/strategy-check': checkRes({ id: 9, mode: 'find', state: 'done', end: 'none', sites: [{ host: 'a.com', tcp: { state, opened: 0, tried: 0 } }] }) });
		await open();
		await click(m.m_firc_find_open());
		expect(dialog()).toHaveTextContent(words());
		expect(dialog()).not.toHaveTextContent(m.m_firc_end_none());
	});

	// Мутация: не считать свои способы против предела QUIC.
	it('does not add more quic finds than there is room for', async () => {
		const own = Array.from({ length: 21 }, (_, i) => way(`user:q${i}`, { name: `q${i}`, proto: 'quic' }));
		server({ '/strategies': { strategies: own }, '/strategy-finds': { ...finds, set: 'quic' } });
		await open();
		await click(m.m_firc_find_open());
		expect(addButton(1)).toBeDisabled();
		expect(dialog()).toHaveTextContent(m.m_firc_over_room({ count: 1 }));
	});
});

describe('свои способы и файлы', () => {
	// Мутация: порядок из прочитанного раньше.
	it('moves a way in the order as it is now', async () => {
		const own = (name: string) => way(`user:${name}`, { name, text: name });
		const data = server({ '/strategies': { strategies: [own('a'), own('b'), own('c')], order: { above: ['a', 'b', 'c'], below: [] } } });
		await open();
		await openWays(m.m_firc_ways_own);
		data['/strategies'] = { strategies: [own('a'), own('b'), own('c')], order: { above: ['c', 'a', 'b'], below: [] } };
		await click(m.m_firc_own_down({ name: 'a' }));
		expect(h.put).toHaveBeenLastCalledWith('/strategies/order', { above: ['c', 'b', 'a'], below: [] });
	});

	// Мутации: удалённый соседом способ пишется в порядок или роняет фокус.
	it('writes no order for a way that is gone', async () => {
		const own = (name: string) => way(`user:${name}`, { name, text: name });
		const data = server({ '/strategies': { strategies: [own('a'), own('b')] } });
		await open();
		await openWays(m.m_firc_ways_own);
		data['/strategies'] = { strategies: [own('b')] };
		await click(m.m_firc_own_down({ name: 'a' }));
		expect(h.put).not.toHaveBeenCalled();
		expect(screen.queryByRole('button', { name: m.m_firc_own_down({ name: 'a' }) })).toBeNull();
	});

	// Мутация: стрелки не гаснут на время записи.
	it('locks the arrows while the order is being written', async () => {
		const own = (name: string) => way(`user:${name}`, { name, text: name });
		server({ '/strategies': { strategies: [own('a'), own('b')] } });
		h.put.mockImplementation(() => new Promise(() => {}));
		await open();
		await openWays(m.m_firc_ways_own);
		await click(m.m_firc_own_down({ name: 'a' }));
		expect(screen.getByRole('button', { name: m.m_firc_own_up({ name: 'b' }) })).toBeDisabled();
		expect(screen.getByRole('button', { name: m.m_firc_own_down({ name: 'a' }) })).toBeDisabled();
	});

	// Мутации: один отказ роняет оба чтения; «пока нет» о непрочитанном.
	it('reads ways and files apart and does not call unread empty', async () => {
		const data = server();
		h.get.mockImplementation(async (path: string) => {
			if (path === '/strategies') throw new Error('500');
			return data[path];
		});
		await open();
		await openWays(m.m_firc_ways_own);
		expect(dialog()).not.toHaveTextContent(m.m_firc_own_empty());
		expect(dialog()).toHaveTextContent(m.m_firc_ways_failed());
		await click(m.common_close());
		await openWays(m.m_firc_ways_files);
		expect(dialog()).toHaveTextContent('x.bin');
	});

	// Мутации: отказ окна виден на странице и в соседнем окне.
	it('keeps a refusal to its own window', async () => {
		server();
		await open(fircStatus());
		h.put.mockRejectedValue(new ApiError('firc.daemon', 'nope', 409, { code: 'shipped', arg: 'z.bin' }));
		await openWays(m.m_firc_ways_files);
		await pickFile('z.bin');
		await click(m.m_firc_file_upload());
		expect(dialog()).toHaveTextContent(m.m_firc_why_shipped());
		// Имя остаётся для правки.
		expect(screen.getByLabelText(m.m_firc_file_name())).toHaveValue('z.bin');
		await click(m.common_close());
		expect(screen.queryByText(m.m_firc_why_shipped(), { exact: false })).toBeNull();
		await openWays(m.m_firc_ways_own);
		expect(dialog()).not.toHaveTextContent(m.m_firc_why_shipped());
	});

	// Мутации: заменить молча; отправить имя, которое fircd не примет.
	it('asks before replacing a file and takes only a name fircd accepts', async () => {
		server();
		await open();
		await openWays(m.m_firc_ways_files);
		await pickFile('x.bin');
		expect(h.put).not.toHaveBeenCalled();
		expect(dialog()).toHaveTextContent(m.m_firc_file_replaces());
		for (const bad of ['мой.bin', '.hidden', '0xab', 'reasm_data', 'a b']) {
			await type(m.m_firc_file_name(), bad);
			expect(screen.getByRole('button', { name: m.m_firc_file_upload() }), bad).toBeDisabled();
		}
		await type(m.m_firc_file_name(), 'x.bin');
		await click(m.m_firc_file_replace());
		expect(h.put).toHaveBeenCalledWith('/strategy-files/x.bin', { data: 'aGk=' });
	});

	// Мутации: состав не назван или не теми словами.
	it('spells out what each way is made of', async () => {
		const parts = [{ kind: 'fake', arg: 'a.com' }, { kind: 'disorder', arg: '1,midsld' }, { kind: 'times', arg: '2' }];
		server({ '/strategies': { strategies: [way('golden:1', { parts }), way('user:my', { name: 'my', text: 'MY', parts })] } });
		await open();
		const words = 'поддельное приветствие a.com, разрез в начале и в домене сайта, в обратном порядке, 2 раза подряд';
		await openWays(m.m_firc_ways_builtin);
		expect(dialog().querySelector('details')).toHaveTextContent(words);
		await click(m.common_close());
		await openWays(m.m_firc_ways_own);
		expect(dialog().querySelector('details')).toHaveTextContent(words);
	});
});

describe('обход на общем адресе прокси', () => {
	const second = tunnel('e', { description: 'Второй', device: 'tunvless2', desync: true });
	const two = () => ({
		'/tunnels': { tunnels: [bypass, other, second] },
		'/tunnels/e/desync': { keys: [memoryRow('second.example')] },
	});
	const go = async (id: string) => {
		h.page!.set({ params: { id } });
		await flush();
	};

	// Мутации: без `{#key id}` остаётся память прежнего обхода; вид выбран не по `desync`.
	it('reads the other bypass anew and switches the view with the id', async () => {
		server(two());
		await open();
		await go('e');
		expect(card('memory')).toHaveTextContent('second.example');
		expect(card('memory')).not.toHaveTextContent('telegram.org');
		await go('n');
		expect(screen.queryByRole('checkbox', { name: m.m_firc_desync_toggle() })).toBeNull();
		expect(card('memory')).toBeNull();
		await go('d');
		expect(card('memory')).toHaveTextContent('telegram.org');
		await go('нет');
		expect(screen.getByText(m.m_proxy_missing())).toBeInTheDocument();
	});

	// Мутация: выключить занятый группами без вопроса.
	it('asks before turning off a bypass that groups use', async () => {
		server({ '/groups': { groups: [group('g', { name: 'Видео', interface: 'tunvless1' })] } });
		await open();
		await fireEvent.click(screen.getByRole('checkbox', { name: m.m_firc_desync_toggle() }));
		await flush();
		expect(h.put).not.toHaveBeenCalled();
		expect(dialog()).toHaveTextContent('Видео');
		await confirm(m.m_firc_proxy_off_do());
		expect(h.put.mock.calls[0][1].tunnels[0]).toMatchObject({ id: 'd', enable: false });
	});
});
