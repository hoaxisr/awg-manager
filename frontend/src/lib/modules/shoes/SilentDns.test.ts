import '@testing-library/jest-dom/vitest';
import { afterEach, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import type { ShoesState, SilentDns } from './api';
import { silentDnsText } from './errors';
import { draftOf } from './model';
import { model, shoesState } from './fixtures.test-helper';
import StatePanel from './StatePanel.svelte';

const MODEL: SilentDns = { servers: 'model', cause: 'timed_out' };
const ROUTER: SilentDns = { servers: 'router', cause: 'connection_refused' };

const props = (state: ShoesState) => ({
	state,
	draft: draftOf(model()),
	titleOf: (tag: string) => tag,
	tunnelName: (id: string) => id,
	busy: false,
	error: null,
	ontoggle: vi.fn(),
	onrecheck: vi.fn(),
});
const plates = () => [...document.querySelectorAll('.notice.warn')].map((x) => x.textContent!.replace(/\s+/g, ' ').trim());

afterEach(cleanup);

it('silent servers are a warning beside the state, and nothing is left of it once they answer', async () => {
	const { rerender } = render(StatePanel, { props: props(shoesState({ silentDns: [MODEL, ROUTER] })) });
	expect(plates()).toEqual([
		`Серверы DNS не отвечают: истекло время ожидания ${m.m_shoes_dns_silent_text()}`,
		`DNS роутера не отвечает: в соединении отказано ${m.m_shoes_dns_silent_router_text()}`,
	]);
	expect(screen.getByText('DNS не отвечает')).toBeInTheDocument();
	expect(screen.queryByText('Работает')).toBeNull();
	// Прежний модуль поля не даёт.
	for (const state of [shoesState({ silentDns: [] }), shoesState()]) {
		await rerender(props(state));
		expect(plates()).toEqual([]);
		expect(screen.getByText('Работает')).toBeInTheDocument();
	}
});

it('without Fake DNS only those who ask Shoes are warned of', () => {
	render(StatePanel, { props: props(shoesState({ silentDns: [MODEL], dnsRedirect: { active: false, reason: 'no_fake_dns' } })) });
	expect(plates()[1]).toContain(m.m_shoes_dns_silent_asked_text());
});

// Слова — `error_kind` движка (src/control/health.rs).
it('every cause of the network has its words, another one is left out', () => {
	const why = (cause: string) => silentDnsText({ servers: 'model', cause });
	expect(['timed_out', 'connection_refused', 'connection_lost', 'network_unreachable', 'host_unreachable', 'address_not_available', 'invalid_data', 'from_the_future'].map(why)).toEqual([
		'Серверы DNS не отвечают: истекло время ожидания',
		'Серверы DNS не отвечают: в соединении отказано',
		'Серверы DNS не отвечают: соединение обрывается',
		'Серверы DNS не отвечают: нет пути по сети',
		'Серверы DNS не отвечают: нет пути по сети',
		'Серверы DNS не отвечают: нет пути по сети',
		'Серверы DNS не отвечают: ответ не разобрать',
		'Серверы DNS не отвечают',
	]);
});
