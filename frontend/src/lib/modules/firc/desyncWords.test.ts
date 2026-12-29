import { describe, expect, it } from 'vitest';
import { m } from '$lib/i18n';
import { baseOf, cellOf, runText } from './checkWords';
import { rowsOf } from './desyncRows';
import { fallbackName, fallbackOptions, uplinkOptions } from './desyncUplink';
import { familiesOf, picked } from './findRows';
import { checkRes, memoryRow, tunnel, way } from './fixtures.test-helper';
import { fileData, namesFit, siteOf, sitesOf } from './strategyInput';
import { playable, whyNot } from './strategyNotes';
import { partWords, wordsOf } from './strategyWords';

const ways = [way('golden:1', { parts: [{ kind: 'split' }, { kind: 'fake' }, { kind: 'split' }] }), way('user:my', { name: 'my', parts: [{ kind: 'fake' }] })];

describe('строки памяти обхода', () => {
	// Мутация: короткий адрес Telegram остаётся с общим значком.
	it('knows Telegram by its short address too', () => {
		const icons = rowsOf([memoryRow('t.me'), memoryRow('web.telegram.org'), memoryRow('not.me')], [], undefined, '').map((r) => r.icon);
		expect(icons).toEqual(['telegram', 'telegram', 'globe']);
	});

	const line = (over: Parameters<typeof memoryRow>[1], fallback?: string) => rowsOf([memoryRow('t.me', over)], ways, fallback, '')[0];

	// Мутация: называть встроенный номером, а не составом; свой — составом, а не именем.
	it('names a built-in by what it does and an own one by its name', () => {
		expect(wordsOf('golden:1', ways)).toBe('Разбивка + подделка');
		expect(wordsOf('user:my', ways)).toBe('my');
		expect(wordsOf('silver:9', ways)).toBe(m.m_firc_way_silver({ n: '9' }));
		expect(partWords([{ kind: 'raw', arg: 'luaexec' }])).toBe('Luaexec');
		expect(partWords(undefined)).toBe('');
	});

	// Мутации: не отличать строку без побед; молчать про запасной путь.
	it('says where a site without a way goes', () => {
		expect(line({ wins: 0, via: 'fallback' }, 'Нидерланды')).toMatchObject({ note: m.m_firc_row_lost_via({ name: 'Нидерланды' }), bad: true });
		expect(line({ wins: 0 })).toMatchObject({ note: m.m_firc_row_lost(), bad: true });
		expect(line({ wins: 2, via: 'fallback' }, 'X').note).toBe(m.m_firc_row_way_via({ way: 'Разбивка + подделка', name: 'X' }));
		expect(line({ wins: 0, learning: true, via: 'fallback' }, 'X').note).toBe(m.m_firc_row_learning_via({ name: 'X' }));
		expect(line({ proto: 'quic', closed: true }).note).toBe(m.m_firc_row_closed());
		expect(line({ pinned: 'golden:1' }).note).toBe(m.m_firc_row_pinned({ way: 'Разбивка + подделка' }));
		expect(line({ pinned: '' })).toMatchObject({ note: m.m_firc_row_pinned_differ(), bad: true });
	});

	// Мутации: не сортировать; не искать; значок по первой части имени.
	it('puts the latest first, finds by part of the name and picks the icon', () => {
		const rows = [memoryRow('old.example', { at: 1 }), memoryRow('web.telegram.org', { at: 5 })];
		expect(rowsOf(rows, [], undefined, '').map((r) => [r.key, r.icon])).toEqual([
			['web.telegram.org', 'telegram'],
			['old.example', 'globe'],
		]);
		expect(rowsOf(rows, [], undefined, ' GRAM ').map((r) => r.key)).toEqual(['web.telegram.org']);
	});
});

describe('подключение обхода', () => {
	const self = tunnel('d', { desync: true, device: 'tunvless1', uplink: { kind: 'iface', ref: 'ppp0' } } as never);
	const ctx = {
		interfaces: [{ id: 'br0', role: 'lan' as const }, { id: 'ppp0', role: 'wan' as const }, { id: 'tunvless0' }, { id: 'tunvless1' }, { id: 'block' }],
		tunnels: [self, tunnel('n', { description: 'Нидерланды', device: 'tunvless0' })],
		states: [],
		coreTunnels: [],
	};

	// Мутации: предлагать своё устройство, «блокировать» или выход самого обхода запасным.
	it('offers real interfaces, the provider first, and never the bypass itself', () => {
		expect(uplinkOptions(self, ctx).map((o) => o.value)).toEqual(['auto', 'iface:ppp0', 'iface:br0']);
		expect(fallbackOptions(self, ctx).map((o) => o.value)).toEqual(['', 'n', 'iface:br0']);
		expect(fallbackName({ ...self, desyncFallback: 'n' }, ctx)).toBe('Нидерланды');
	});

	// Мутация: выбросить записанное, которого на роутере нет.
	it('keeps a saved way that is gone', () => {
		expect(fallbackOptions({ ...self, desyncFallback: 'iface:wg9' }, ctx).at(-1)).toMatchObject({ value: 'iface:wg9', label: 'wg9' });
	});
});

describe('проверка способов', () => {
	// Мутации: засчитать одну попытку; играть там, где открывается и так.
	it('reads a cell against what the site does without a way', () => {
		const closed = { state: 'closed' as const, opened: 0, tried: 3 };
		expect(cellOf({ state: 'end', opened: 2, tried: 3 }, closed)).toEqual({ text: m.m_firc_cell_opened({ opened: 2, tried: 3 }), tone: 'good' });
		expect(cellOf({ state: 'end', opened: 1, tried: 3 }, closed).tone).toBe('bad');
		expect(cellOf({ state: 'wait', opened: 0, tried: 0 }, { state: 'open', opened: 3, tried: 3 }).text).toBe('—');
		expect(baseOf({ state: 'open', opened: 3, tried: 3 })).toEqual({ text: m.m_firc_base_open(), tone: 'good' });
	});

	it('words the progress and the end', () => {
		expect(runText(checkRes({ done: 3, total: 9, leftS: 61 }))).toBe(`${m.m_firc_run_progress({ done: 3, total: 9 })}, ${m.m_firc_run_left({ count: 2 })}`);
		expect(runText(checkRes())).toBe(m.m_firc_run_counting());
		expect(runText(checkRes({ state: 'done', mode: 'find', end: 'enough' }))).toBe(m.m_firc_end_enough());
		expect(runText(checkRes({ state: 'uplink_changed' }))).toBe(m.m_firc_run_uplink());
		expect(runText(checkRes({ state: 'idle' }))).toBe('');
	});
});

describe('ввод в окнах способов', () => {
	// Мутации: принять адрес вместо имени, шестой сайт, повтор имени.
	it('takes site names, at most five, and unique strategy names', async () => {
		expect(siteOf(' HTTPS://YouTube.com/watch?v=1 ')).toBe('youtube.com');
		expect(siteOf('1.2.3.4')).toBe('');
		expect(siteOf('localhost')).toBe('');
		expect(sitesOf('a.com, b.com a.com')).toEqual(['a.com', 'b.com']);
		expect(sitesOf('a.com b.com c.com d.com e.com f.com')).toBeNull();
		expect(sitesOf('a.com nonsense')).toBeNull();
		expect(namesFit(['a', 'b_1'])).toBe(true);
		expect(namesFit(['a', 'a'])).toBe(false);
		expect(namesFit(['A b'])).toBe(false);
		expect(await fileData(new Blob(['hi']))).toBe('aGk=');
		expect(await fileData(new Blob([]))).toBeNull();
		expect(await fileData(new Blob(['x'.repeat(8193)]))).toBeNull();
	});

	// Мутация: проверять на сайтах и то, что запустить нельзя.
	it('says why a parsed strategy cannot be saved', () => {
		const found = { n: 2, proto: 'tcp' as const, name: 's', text: 't' };
		expect(whyNot({ ...found, state: 'ok' }).text).toBe('');
		expect(whyNot({ ...found, state: 'known', same: 'golden:3' }).text).toBe(m.m_firc_found_known({ name: m.m_firc_way_golden({ n: '3' }) }));
		expect(whyNot({ ...found, state: 'refused', code: 'same', arg: '1' }).text).toBe(m.m_firc_found_repeat({ n: '1' }));
		expect(whyNot({ ...found, state: 'refused', error: 'boom' })).toEqual({ text: m.m_firc_found_unknown(), raw: 'boom' });
		expect(whyNot({ ...found, state: 'refused', code: 'file', arg: 'x.bin', error: 'the file x.bin is missing' })).toEqual({
			text: m.m_firc_found_refused({ reason: `${m.m_firc_why_file()}: x.bin` }),
			raw: null,
		});
		expect(whyNot({ ...found, state: 'file', arg: 'x.bin' }).text).toBe(m.m_firc_found_file({ name: 'x.bin' }));
		expect(['ok', 'known', 'file', 'refused'].map((state) => playable({ ...found, state: state as 'ok' }))).toEqual([true, true, false, false]);
	});

	// Мутации: не сортировать; отметить уже имеющийся или четвёртое семейство.
	it('groups finds by family, the best first, and ticks three new ones', () => {
		const find = (text: string, family: number, opened: number, ms: number, same?: string) => ({ text, family, opened, ms, tried: 3, name: text, same });
		const families = familiesOf([find('a', 1, 2, 10), find('b', 1, 3, 50), find('c', 2, 3, 20), find('d', 3, 3, 90, 'golden:1'), find('e', 4, 2, 5), find('f', 5, 2, 8)]);
		expect(families.map((f) => f.rows.map((r) => r.text))).toEqual([['c'], ['b', 'a'], ['d'], ['e'], ['f']]);
		expect([...picked(families)]).toEqual(['c', 'b', 'e']);
	});
});
