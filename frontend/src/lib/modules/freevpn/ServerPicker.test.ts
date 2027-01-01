import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { m } from '$lib/i18n';
import { TARGETS, parseTargets } from './fixtures.test-helper';
import type { Hit, ScanStatus } from './scanApi';
import { dialogText as text, fakeServer, openWindow, press, settle, type Server } from './windows.test-helper';

const { targets, obfuscationSources } = parseTargets(TARGETS);
const ID = targets[0].id;
const CURRENT = targets[0].endpoint;

const hit = (over: Partial<Hit>): Hit => ({ endpoint: CURRENT, handshakeMs: 10, pingMs: 62, colo: 'HEL', warp: 'on', tgOk: true, ...over });
const HITS = [hit({}), hit({ endpoint: '162.159.195.4:2408', pingMs: 58 }), hit({ endpoint: '188.114.99.7:2408', colo: 'AMS', tgOk: false })];
const scanned = (over: Partial<ScanStatus> = {}): ScanStatus => ({ runId: 5, running: false, stage: 'done', hits: HITS, ...over });

let server: Server;
let found: ScanStatus;
const open = () => openWindow('server', ID);

beforeEach(() => {
	server = fakeServer();
	found = scanned();
	server.replies['/scan/start'] = () => {
		server.state = { ...server.state, scanner: found };
		return { ...found, running: true, stage: 'preparing', hits: [] };
	};
});
afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
});

describe('«Выбор сервера»', () => {
	it('searches with the skipped servers and the connection masking, and lists what it found', async () => {
		await open();
		expect(server.sent).toEqual([
			['/scan/start', { filters: { protocol: 'awg', excludeColos: ['DME', 'LED'], adaptive: false }, maxHits: 10, overrideAwg: obfuscationSources[0].awg }],
		]);
		expect(text()).toContain('Нашли 3 сервера.');
		expect(text()).toContain('Москву и Петербург не показываем');
		const lines = screen.getAllByRole('row').map((r) => [...r.querySelectorAll('td')].map((d) => d.textContent!.replace(/\s+/g, ' ').trim()).join(' '));
		expect(lines).toEqual([
			`Хельсинки, Финляндия ${CURRENT} 62 мс Сейчас`,
			'Хельсинки, Финляндия 162.159.195.4:2408 58 мс Переключить',
			'Амстердам, Нидерланды 188.114.99.7:2408 · Telegram не отвечает 62 мс Переключить',
		]);
	});

	it('switches to the chosen server without touching the masking, and closes', async () => {
		const { windows } = await open();
		await fireEvent.click(screen.getAllByRole('button', { name: 'Переключить' })[0]);
		await settle();
		expect(server.posts('/apply')).toEqual([{ action: 'swap', targetId: ID, endpoint: '162.159.195.4:2408', colo: 'HEL' }]);
		expect(windows.current).toBeNull();
		expect(screen.queryByRole('dialog')).toBeNull();
	});

	it('gets the account first when there is none', async () => {
		server.state = { ...server.state, account: null };
		await open();
		expect(server.sent.map(([p]) => p)).toEqual(['/account/register', '/scan/start']);
		expect(server.posts('/account/register')).toEqual([{}]);
	});

	it('shows the search running and stops it by its number, also when closed', async () => {
		found = scanned({ running: true, stage: 'scanning', hits: [] });
		const { windows } = await open();
		expect(text()).toContain('Ищем серверы…');
		expect(screen.queryByRole('button', { name: 'Искать ещё раз' })).toBeNull();
		await press(m.common_stop());
		expect(server.posts('/scan/stop')).toEqual([{ runId: 5 }]);
		windows.close();
		await settle();
		expect(server.posts('/scan/stop')).toEqual([{ runId: 5 }, { runId: 5 }]);
	});

	it('does not show the results of a later run started elsewhere', async () => {
		const { st } = await open();
		server.state = { ...server.state, scanner: scanned({ runId: 6 }) };
		await st.reload();
		await tick();
		expect(screen.queryByRole('table')).toBeNull();
		expect(text()).toContain(m.m_freevpn_err_run_id_mismatch());
	});

	it.each([
		['nothing answered', {}, () => m.m_freevpn_pick_empty()],
		['stopped early', { stage: 'cancelled' }, () => m.m_freevpn_pick_stopped()],
		['only skipped places answered', { stage: 'failed', errorCode: 'freevpn.no_working_attempt' }, () => m.m_freevpn_err_no_working_attempt()],
	] as const)('says so when there is no list: %s', async (_, over, expected) => {
		found = scanned({ hits: [], ...over });
		await open();
		expect(screen.queryByRole('table')).toBeNull();
		expect(text()).toContain(expected());
		expect(screen.getByRole('button', { name: 'Искать ещё раз' })).toBeTruthy();
	});

	it('tells why the search did not start and lets try again', async () => {
		server.refused['/scan/start'] = { code: 'freevpn.scanner_busy' };
		await open();
		expect(text()).toContain(m.m_freevpn_err_scanner_busy());
		delete server.refused['/scan/start'];
		await press('Искать ещё раз');
		expect(text()).toContain('Нашли 3 сервера.');
	});
});
