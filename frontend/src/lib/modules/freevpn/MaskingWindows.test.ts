import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, screen } from '@testing-library/svelte';
import { tick } from 'svelte';

vi.mock('$lib/api/events', () => import('$lib/test-utils/coreStream'));

import { m } from '$lib/i18n';
import { stream } from '$lib/test-utils/coreStream';
import type { AwgParams } from './api';
import { TARGETS, parseTargets } from './fixtures.test-helper';
import type { FindJunkStatus, JunkAttempt } from './maskingApi';
import { dialogText as text, fakeServer, openWindow, press, settle, type Server } from './windows.test-helper';

const ID = parseTargets(TARGETS).targets[0].id;
const OWN = parseTargets(TARGETS).obfuscationSources[0].awg;
const awg = (over: Partial<AwgParams> = {}): AwgParams => ({ signatureProfile: 'quic_initial', jc: 11, jmin: 32, jmax: 90, timingJitter: false, randomTrailers: false, disableCookies: false, ...over });
const attempt = (n: number, working: number, profile: AwgParams['signatureProfile'], over: Partial<JunkAttempt> = {}): JunkAttempt => ({ attempt: n, working, total: 30, incomplete: false, awg: awg({ signatureProfile: profile }), ...over });
const ATTEMPTS = [attempt(1, 19, 'quic_initial'), attempt(2, 28, 'quic_initial'), attempt(3, 24, 'dns'), attempt(4, 0, 'dtls'), attempt(5, 30, 'dns', { incomplete: true })];
const junk = (over: Partial<FindJunkStatus> = {}): FindJunkStatus => ({ runId: 7, running: false, attempt: 4, maxAttempts: 10, sample: 30, attempts: ATTEMPTS, best: ATTEMPTS[1], ...over });

let server: Server;
let found: FindJunkStatus;

const field = (label: string) => screen.getByLabelText<HTMLInputElement>(label);
const type = (label: string, value: string) => fireEvent.input(field(label), { target: { value } });
async function choose(current: string | RegExp, option: string) {
	await fireEvent.click(screen.getByRole('button', { name: current }));
	await fireEvent.click(screen.getByRole('option', { name: option }));
}
const kind = (option: string) => choose(/Похоже на/, option);
const emit = async (data: Partial<FindJunkStatus>) => {
	for (const fn of stream.get('freevpn.find_junk') ?? []) fn(junk(data));
	await tick();
};

beforeEach(() => {
	stream.clear();
	server = fakeServer();
	found = junk();
	server.replies['/find-junk/start'] = () => {
		server.state = { ...server.state, findJunk: found };
		return junk({ running: true, attempt: 0, attempts: [], best: null });
	};
});
afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
});

describe('«Маскировка»', () => {
	it('starts from the tunnel masking and saves the whole set to this tunnel', async () => {
		const { windows } = await openWindow('masking', ID);
		expect(field('Сколько').value).toBe('4');
		await type('Сколько', '9');
		await press(m.common_save());
		expect(server.posts('/masking')).toEqual([{ tunnelId: ID, awg: { ...OWN, jc: 9 } }]);
		expect(windows.current).toBeNull();
	});

	it('«Без маскировки» goes as none with no packets', async () => {
		await openWindow('masking', ID);
		await kind('Без маскировки под протокол');
		await press(m.common_save());
		expect(server.posts('/masking')).toEqual([{ tunnelId: ID, awg: expect.objectContaining({ signatureProfile: 'none', i1: '' }) }]);
	});

	it('another kind drops the packets, coming back restores them', async () => {
		await openWindow('masking', ID);
		await kind('DNS');
		await press(m.common_save());
		expect(server.posts('/masking')).toEqual([{ tunnelId: ID, awg: expect.objectContaining({ signatureProfile: 'dns', i1: '' }) }]);
		cleanup();
		await openWindow('masking', ID);
		await kind('DNS');
		await kind('Своя');
		await kind('QUIC, как обычные сайты');
		await kind('Своя');
		expect(field('I1').value).toBe('<b 0x01>');
	});

	it('takes another tunnel masking into the form without asking the module', async () => {
		server.targets.obfuscationSources[1] = { ...server.targets.obfuscationSources[1], awg: awg({ signatureProfile: 'dns', jc: 8, i1: '<b 0x02>' }) };
		await openWindow('masking', ID);
		await press('Взять из другого туннеля');
		await choose(/Туннель/, 'Чужой');
		expect(field('Сколько').value).toBe('8');
		expect(server.sent).toEqual([]);
		await press(m.common_save());
		expect(server.posts('/masking')).toEqual([{ tunnelId: ID, awg: awg({ signatureProfile: 'dns', jc: 8, i1: '<b 0x02>' }) }]);
	});

	it('warns about random trailers in WARP words', async () => {
		await openWindow('masking', ID);
		await press('Настройки AmneziaWG 3.x');
		expect(text()).toContain(m.m_freevpn_mask_trailers_hint());
		expect(text()).not.toContain(m.asc_note_random_trailers());
	});

	it('keeps the window and says why the router refused', async () => {
		server.refused['/masking'] = { code: 'freevpn.router_refused' };
		await openWindow('masking', ID);
		await type('Сколько', '9');
		await press(m.common_save());
		expect(text()).toContain(m.m_freevpn_err_router_refused());
	});
});

describe('«Подбор маскировки»', () => {
	it('opens from the editor and picks with kinds, getting the account first', async () => {
		server.state = { ...server.state, account: null };
		const { windows } = await openWindow('masking', ID);
		await press('Подобрать заново');
		expect(windows.current?.name).toBe('maskingSearch');
		expect(server.sent).toEqual([
			['/account/register', {}],
			['/find-junk/start', { i1Profile: 'auto' }],
		]);
	});

	it('follows its own run on the stream, stops it by number and unsubscribes', async () => {
		found = junk({ running: true, attempt: 0, attempts: [], best: null });
		const { windows } = await openWindow('maskingSearch', ID);
		expect(text()).toContain('на 30 серверах WARP');
		expect(text()).toContain('Готовим подбор…');
		await emit({ running: true, attempt: 2 });
		expect(text()).toContain('Вариант 2 из 10');
		await emit({ runId: 8, running: true, attempt: 9 });
		expect(text()).not.toContain('Вариант 9');
		await press(m.common_stop());
		expect(server.posts('/find-junk/stop')).toEqual([{ runId: 7 }]);
		windows.close();
		await settle();
		expect(server.posts('/find-junk/stop')).toEqual([{ runId: 7 }, { runId: 7 }]);
		expect(stream.get('freevpn.find_junk')?.size).toBe(0);
	});

	it('lists checked variants best first, and applies the best one', async () => {
		const { windows } = await openWindow('maskingSearch', ID);
		expect(text()).toContain('Готово, проверили 4 варианта.');
		const lines = [...screen.getByRole('radiogroup').querySelectorAll('label')].map((l) => l.textContent!.replace(/\s+/g, ' ').trim());
		expect(lines).toEqual([
			'QUICЛишних пакетов 11, по 32–90 байт 28 из 30',
			'DNSЛишних пакетов 11, по 32–90 байт 24 из 30',
			'QUICЛишних пакетов 11, по 32–90 байт 19 из 30',
			'DTLSЛишних пакетов 11, по 32–90 байт Не отвечают',
		]);
		expect(screen.getAllByRole<HTMLInputElement>('radio').map((r) => [r.checked, r.disabled])).toEqual([[true, false], [false, false], [false, false], [false, true]]);
		expect([...screen.getByRole('dialog').querySelectorAll('.actions button')].map((b) => b.textContent!.trim())).toEqual([m.common_apply(), m.common_cancel()]);
		await press(m.common_apply());
		expect(server.posts('/masking')).toEqual([{ tunnelId: ID, runId: 7, attempt: 2 }]);
		expect(windows.current).toBeNull();
	});

	it('applies the variant the user chose', async () => {
		await openWindow('maskingSearch', ID);
		await fireEvent.click(screen.getAllByRole('radio')[1]);
		await press(m.common_apply());
		expect(server.posts('/masking')).toEqual([{ tunnelId: ID, runId: 7, attempt: 3 }]);
	});

	it('does not show a later run started elsewhere', async () => {
		const { st } = await openWindow('maskingSearch', ID);
		server.state = { ...server.state, findJunk: junk({ runId: 8 }) };
		await st.reload();
		await tick();
		expect(screen.queryByRole('radiogroup')).toBeNull();
		expect(text()).toContain(m.m_freevpn_err_run_id_mismatch());
	});

	it('says when nothing answered and offers to try again', async () => {
		found = junk({ attempts: [attempt(1, 0, 'dns')], best: null });
		await openWindow('maskingSearch', ID);
		expect(text()).toContain(m.m_freevpn_junk_none());
		expect(screen.queryByRole('button', { name: m.common_apply() })).toBeNull();
		await press('Подобрать ещё раз');
		expect(server.posts('/find-junk/start')).toHaveLength(2);
	});

	it('explains that there is no spare key', async () => {
		server.refused['/find-junk/start'] = { code: 'freevpn.key_in_use' };
		await openWindow('maskingSearch', ID);
		expect(text()).toContain(m.m_freevpn_junk_no_key());
	});
});
