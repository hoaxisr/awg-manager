// Закладка «Журнал» целиком: запросы — подменой, сторы и виды — настоящие.
import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import { flush } from '$lib/test-utils/flush';
import { group } from './fixtures.test-helper';
import type { CaptureRes, DnsStatsRes, DnsStatsRow, JournalEvent } from './journalApi';
import JournalTab from './JournalTab.svelte';

const h = vi.hoisted(() => ({ get: vi.fn(), post: vi.fn(), del: vi.fn() }));
vi.mock('./api', () => ({ v1: h }));

const NOW = 1_793_000_000;
const row = (name: string, over: Partial<DnsStatsRow> = {}): DnsStatsRow => ({ name, queries: 5, last: NOW, owner: null, clients: [{ address: '10.0.0.2' }], clientsTotal: 1, ...over });
const stats = (over: Partial<DnsStatsRes> = {}): DnsStatsRes => ({ enabled: true, window: 86400, now: NOW, since: NOW - 90000, queries: 10, blocked: 1, domains: 2, matched: 1, rows: [row('a.org')], ...over });
const host = (name: string, ip: string, ip6: string[] = []) => ({ name, ip, ip6, mac: '', active: true });
const hosts = { hosts: [host('Телефон', '10.0.0.2', ['fd::2']), host('ТВ', '10.0.0.3')] };
const groups = [
	group('v', { name: 'Видео' }),
	group('b', { name: 'Блок', interface: 'block' }),
	group('d', { name: 'Свой DNS', interface: 'dns' }),
];
const log = (seq: number, level: string, message: string, source = 'fircd') => ({ seq, at: NOW + seq, kind: 'log', level, source, message }) as JournalEvent;
const dns = (seq: number, over: object = {}) => ({ seq, at: NOW, kind: 'dns', client: '10.0.0.2', name: `q${seq}.org`, qtype: 'A', rcode: 'NOERROR', decision: 'issued', ...over }) as JournalEvent;
const leak = (seq: number, at: number, client: string, over: object = {}) => ({ seq, at, kind: 'bypass', client, dst: '1.2.3.4', port: 443, proto: 'tcp', name: 'leak.org', group: { id: 'v', name: 'Видео' }, repeats: 2, ...over }) as JournalEvent;

const server = { stats: stats(), events: [] as JournalEvent[], capture: { running: false } as CaptureRes };
beforeEach(() => {
	vi.resetAllMocks();
	localStorage.clear();
	Object.assign(server, { stats: stats(), events: [], capture: { running: false } });
	h.get.mockImplementation(async (path: string) => {
		if (path.startsWith('/system/dnsstats')) return server.stats;
		if (path.startsWith('/system/events')) return { events: server.events, next: server.events.length, boot: 'a' };
		return server.capture;
	});
});
afterEach(() => {
	cleanup();
	vi.useRealTimers();
});

const changed = vi.fn();
async function open(view: string | null = null, props: object = {}) {
	const r = render(JournalTab, { props: { view, onview: vi.fn(), groups, tunnels: [{ id: 't', device: 'tun0', description: 'Германия' }], hosts, changed, on: true, ...props } });
	await flush();
	return r;
}
const press = async (el: Element) => {
	await fireEvent.click(el);
	await flush();
};
const reads = (path: string) => h.get.mock.calls.filter(([p]) => p.startsWith(path)).map(([p]) => p);
const menu = (site: string) => press(screen.getByRole('button', { name: m.m_firc_un_actions({ site }) }));
const item = (name: string) => screen.queryByRole('menuitem', { name });
const rows = () => [...document.querySelectorAll<HTMLTableRowElement>('tbody tr')].map((tr) => [...tr.cells].map((td) => td.textContent!.replace(/\s+/g, ' ').trim()).filter(Boolean).join(' | '));
/** Подсказка доходит пачкой, не сразу. */
const hint = async () => {
	invalidateResource('firc.data');
	await new Promise((r) => setTimeout(r, LISTENER_COALESCE_MS + 20));
	await flush();
};
const pickFrom = async (label: string, option: string) => {
	await press(screen.getByRole('button', { name: new RegExp(`^${label}`) }));
	await press(screen.getByRole('option', { name: option }));
};

describe('«Запросы сайтов»', () => {
	// Мутации: всегда «за сутки»; читать остальные виды.
	it('says since when the day is incomplete, and reads only its own', async () => {
		await open();
		expect(screen.getByText(/^За сутки: запросов — 10/)).toBeInTheDocument();
		expect(reads('/system/events')).toEqual([]);
		expect(reads('/system/capture')).toEqual([]);
		cleanup();
		server.stats = stats({ since: NOW - 100 });
		await open('nonsense');
		expect(screen.getByText(/^С \d\d:\d\d: запросов — 10/)).toBeInTheDocument();
	});

	// Мутации: `null` — не «Как обычно»; блокировку показать группой; не считать `clientsTotal`; v4 и v6 — два устройства.
	it('tells where a site goes and who asks', async () => {
		server.stats = stats({
			rows: [
				row('a.org', { clients: [{ address: '10.0.0.2' }, { address: 'fd::2' }, { address: '10.0.0.3' }, { address: '10.0.0.9' }], clientsTotal: 6 }),
				row('b.org', { owner: { id: 'b', name: 'Блок', blocked: true } }),
				row('c.org', { owner: { id: 'v', name: 'Видео', blocked: false } }),
			],
		});
		await open();
		const [a, b, c] = rows();
		expect(a).toContain(m.m_firc_jr_direct());
		expect(a).toContain(`Телефон, ТВ, ${m.m_firc_jr_more({ count: 3 })}`);
		expect(b).toContain(m.m_firc_jr_blocked_site());
		expect(b).not.toContain('Блок ');
		expect(screen.getByRole('link', { name: 'Видео' })).toHaveAttribute('href', '/engine/firc/groups/v');
	});

	// Мутации: другой вид правила; предлагать `dns` и блокировку целью; не перечитать группы.
	it('adds to a group, blocks and probes from the row', async () => {
		h.post.mockResolvedValue({});
		await open();
		await menu('a.org');
		expect(item(m.m_firc_un_add_to({ group: 'Свой DNS' }))).toBeNull();
		expect(item(m.m_firc_un_add_to({ group: 'Блок' }))).toBeNull();
		await press(item(m.m_firc_un_add_to({ group: 'Видео' }))!);
		expect(h.post).toHaveBeenLastCalledWith('/groups/v/rules?save=true', { type: 'namespace', rule: 'a.org', enable: true });
		expect(changed).toHaveBeenCalled();
		await menu('a.org');
		await press(item(m.m_firc_jr_block())!);
		expect(h.post).toHaveBeenLastCalledWith('/groups/b/rules?save=true', { type: 'domain', rule: 'a.org', enable: true });
		await menu('a.org');
		await press(item(m.m_firc_jr_probe())!);
		expect(h.post).toHaveBeenLastCalledWith('/system/autolist/probe', { host: 'a.org' });
		expect(screen.getByRole('status')).toHaveTextContent(m.m_firc_jr_probed({ site: 'a.org' }));
	});

	// Мутации: блокировка только для части устройств; меню у чужой службы.
	it('offers no block without a group for everyone, nothing when read only', async () => {
		await open(null, { groups: [group('b', { interface: 'block', devices: { allow: ['10.0.0.2'] } })] });
		await menu('a.org');
		expect(item(m.m_firc_jr_block())).toBeNull();
		cleanup();
		await open(null, { readonly: true });
		expect(screen.queryByRole('button', { name: m.m_firc_un_actions({ site: 'a.org' }) })).toBeNull();
	});

	// Мутации: искать на каждый знак; не растить окно; не сбрасывать его при новом отборе.
	it('asks the daemon on enter, on clearing and for more', async () => {
		server.stats = stats({ matched: 120 });
		await open();
		const search = screen.getByRole('searchbox');
		await fireEvent.input(search, { target: { value: ' you ' } });
		expect(reads('/system/dnsstats')).toEqual(['/system/dnsstats?limit=50']);
		await press(screen.getByRole('button', { name: m.common_show_more() }));
		await fireEvent.submit(search.closest('form')!);
		await flush();
		// Набор поверх прежнего поиска сам не ищет.
		await fireEvent.input(search, { target: { value: 'yout' } });
		await flush();
		expect(reads('/system/dnsstats')).toHaveLength(3);
		await fireEvent.input(search, { target: { value: '' } });
		await flush();
		await pickFrom(m.m_firc_jr_device(), 'Телефон');
		expect(reads('/system/dnsstats').slice(1)).toEqual([
			'/system/dnsstats?limit=100',
			'/system/dnsstats?limit=50&q=you',
			'/system/dnsstats?limit=50',
			'/system/dnsstats?limit=50&device=10.0.0.2%2Cfd%3A%3A2',
		]);
	});

	it('counting switched off: a note instead of the table', async () => {
		server.stats = stats({ enabled: false, rows: [] });
		await open();
		expect(screen.getByRole('link', { name: m.m_firc_tab_settings() })).toHaveAttribute('href', '/engine/firc?tab=settings');
		expect(document.querySelector('table')).toBeNull();
		expect(screen.queryByRole('searchbox')).toBeNull();
	});
});

describe('«События» и «Каждый запрос»', () => {
	// Мутации: старые первыми; показывать отладку; не отбирать источник и важность; DNS среди событий.
	it('shows the daemon lines newest first, debug hidden, filtered by source and level', async () => {
		server.events = [log(1, 'info', 'one'), log(2, 'debug', 'two'), log(3, 'error', 'three', 'tun0'), dns(4)];
		await open('events');
		expect(rows().map((r) => r.replace(/^[^|]+\| /, ''))).toEqual(['Германия | three', 'FIRC | one']);
		await pickFrom(m.logs_level(), m.m_firc_jr_level_debug());
		expect(rows()).toHaveLength(3);
		await pickFrom(m.logs_source(), 'Германия');
		expect(rows()).toHaveLength(1);
		await pickFrom(m.logs_source(), m.m_firc_jr_all_sources());
		await pickFrom(m.logs_level(), m.logs_level_error());
		expect(rows()).toHaveLength(1);
	});

	// Мутации: пары по одному списку; потерять `more`; не понимать `fake` до 0.11.0; не показать группу и сервер.
	it('words each query, both forms of the answer', async () => {
		server.events = [
			dns(1, { fake: '198.18.0.9', reals: ['1.1.1.1', '1.0.0.1'] }),
			dns(2, { fakes: ['198.18.0.5', '198.18.0.6'], reals: ['2.2.2.2', '3.3.3.3'], more: 4, group: { id: 'v', name: 'Видео' }, resolver: 'fallback_timeout' }),
			dns(3, { fakes: [], reals: ['4.4.4.4'], decision: 'no-match', rcode: 'NXDOMAIN' }),
		];
		await open('queries');
		const [third, second, first] = rows();
		expect(first).toContain('198.18.0.9 → 1.1.1.1, 1.0.0.1');
		expect(second).toContain(`Видео: ${m.m_firc_jr_issued()} · ${m.m_firc_jr_fallback_silent()} · 198.18.0.5 → 2.2.2.2, 198.18.0.6 → 3.3.3.3, ${m.m_firc_jr_more({ count: 4 })}`);
		expect(third).toContain(`q3.org A → ${m.m_firc_jr_no_match()} · NXDOMAIN · 4.4.4.4`);
		expect(third).toContain('Телефон');
		await fireEvent.input(screen.getByRole('searchbox'), { target: { value: '10.0.0.2' } });
		await flush();
		expect(rows()).toHaveLength(3);
	});

	// Мутация: не отписаться при уходе с вида.
	it('reads again by a reason while on screen, and never after leaving', async () => {
		const r = await open('events');
		await hint();
		expect(reads('/system/events')).toHaveLength(2);
		r.unmount();
		await hint();
		expect(reads('/system/events')).toHaveLength(2);
	});
});

describe('«Мимо туннеля»', () => {
	const last = { startedAt: NOW, endedAt: NOW + 300, ended: 'reached-end' as const, leaks: 1, summary: ['итог'] };

	// Мутации: брать события вне проверки; не складывать повторы; не отбирать по устройству; другое правило.
	it('sums the last check, filters by device and adds the address', async () => {
		h.post.mockResolvedValue({});
		server.capture = { running: false, last };
		server.events = [leak(1, NOW - 10, '10.0.0.2', { name: 'old.org' }), leak(2, NOW + 10, '10.0.0.2'), leak(3, NOW + 80, '10.0.0.2'), leak(4, NOW + 90, '10.0.0.3', { name: 'tv.org', repeats: 0 })];
		await open('leaks');
		expect(screen.getByText('итог')).toBeInTheDocument();
		expect(rows()).toHaveLength(2);
		expect(rows()[0]).toContain('leak.org1.2.3.4, порт 443 | 6 | Видео | Телефон');
		await pickFrom(m.m_firc_jr_device(), 'ТВ');
		expect(rows()).toEqual([expect.stringContaining('tv.org')]);
		await menu('tv.org');
		await press(item(m.m_firc_jr_add_address({ group: 'Видео' }))!);
		expect(h.post).toHaveBeenLastCalledWith('/groups/v/rules?save=true', { type: 'subnet', rule: '1.2.3.4/32', proto: 'tcp', ports: '443', comment: 'tv.org', enable: true });
		expect(changed).toHaveBeenCalled();
	});

	// Мутации: не запомнить токен; не послать его; остановить чужую.
	it('starts, counts down and stops its own check', async () => {
		const running = { running: true, endsAt: NOW + 300, secondsLeft: 192 };
		h.post.mockImplementation(async () => {
			server.capture = running;
			return { ...running, token: 'tk' };
		});
		h.del.mockImplementation(async () => (server.capture = { running: false }));
		await open('leaks');
		await press(screen.getByRole('button', { name: m.m_firc_jr_start() }));
		expect(screen.getByRole('status')).toHaveTextContent(m.m_firc_jr_running({ time: '3:12' }));
		expect(screen.queryByRole('button', { name: m.m_firc_jr_start() })).toBeNull();
		cleanup();
		// Ушли и вернулись: своя проверка остаётся своей.
		await open('leaks');
		await press(screen.getByRole('button', { name: m.m_firc_jr_stop() }));
		expect(h.del).toHaveBeenCalledWith('/system/capture?token=tk');
		expect(screen.getByRole('button', { name: m.m_firc_jr_start() })).toBeInTheDocument();
		cleanup();
		server.capture = running;
		await open('leaks');
		expect(screen.queryByRole('button', { name: m.m_firc_jr_stop() })).toBeNull();
		expect(screen.getByText(m.m_firc_jr_elsewhere())).toBeInTheDocument();
	});

	// Мутация: молчать об отказе.
	it('a check already running is a refusal, not a second one', async () => {
		h.post.mockImplementation(async () => {
			server.capture = { running: true, endsAt: NOW + 300, secondsLeft: 100 };
			throw new ApiError('firc.daemon', 'a capture is already running', 409);
		});
		await open('leaks');
		await press(screen.getByRole('button', { name: m.m_firc_jr_start() }));
		expect(screen.getByRole('alert')).toHaveTextContent('a capture is already running');
		expect(h.post).toHaveBeenCalledOnce();
		expect(screen.queryByRole('button', { name: m.m_firc_jr_start() })).toBeNull();
	});

	// Мутации: не перечитать по концу отсчёта; перечитывать снова и снова.
	it('reads the result once when the countdown ends', async () => {
		vi.useFakeTimers();
		server.capture = { running: true, endsAt: NOW + 300, secondsLeft: 2 };
		render(JournalTab, { props: { view: 'leaks', onview: vi.fn(), groups, tunnels: [], hosts, changed, on: true } });
		await vi.advanceTimersByTimeAsync(1000);
		expect(reads('/system/capture')).toHaveLength(1);
		await vi.advanceTimersByTimeAsync(10_000);
		expect(reads('/system/capture')).toHaveLength(2);
		expect(reads('/system/events')).toHaveLength(2);
	});
});

it('reads nothing while routing is off', async () => {
	await open('events', { on: false });
	expect(screen.getByText(m.m_firc_jr_off())).toBeInTheDocument();
	expect(h.get).not.toHaveBeenCalled();
});
