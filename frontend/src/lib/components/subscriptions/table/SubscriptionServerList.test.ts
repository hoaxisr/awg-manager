import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';
import SubscriptionServerList from './SubscriptionServerList.svelte';
import { singboxDelayHistory } from '$lib/stores/singbox';
import type { Subscription } from '$lib/types';

const h = vi.hoisted(() => ({
	api: {
		setSubscriptionActiveMember: vi.fn().mockResolvedValue(undefined),
		excludeSubscriptionMembers: vi.fn().mockResolvedValue({}),
		removeSubscriptionMember: vi.fn().mockResolvedValue({}),
		createTunnelFromSubscriptionMember: vi.fn().mockResolvedValue({ tag: 't2s1' }),
	},
	trigger: vi.fn().mockResolvedValue(undefined),
}));

vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$lib/stores/singbox', async (orig) => ({
	...(await orig<typeof import('$lib/stores/singbox')>()),
	triggerDelayCheck: h.trigger,
}));

function sub(over: Partial<Subscription> = {}): Subscription {
	return {
		id: 's1',
		label: 'Sub',
		mode: 'selector',
		activeMember: 'a',
		members: [
			{ tag: 'a', label: 'Alpha', protocol: 'vless', server: 'a.example.com', port: 443 },
			{ tag: 'b', label: 'Bravo', protocol: 'trojan', server: 'b.example.com', port: 8443 },
		],
		memberTags: ['a', 'b'],
		...over,
	} as unknown as Subscription;
}

function mount(s: Subscription = sub(), extra: Record<string, unknown> = {}) {
	const onopenall = vi.fn();
	render(SubscriptionServerList, {
		props: { subscription: s, activeTag: s.activeMember ?? null, onopenall, ...extra },
	});
	return { onopenall };
}

beforeEach(() => {
	vi.clearAllMocks();
	singboxDelayHistory.set(new Map());
});

describe('SubscriptionServerList', () => {
	it('клик по кружку выбирает активный сервер', async () => {
		mount();
		await fireEvent.click(screen.getByRole('button', { name: /Bravo/ }));
		await waitFor(() => expect(h.api.setSubscriptionActiveMember).toHaveBeenCalledWith('s1', 'b'));
	});

	it('urltest: кружков и пункта «Сделать активным» нет', async () => {
		mount(sub({ mode: 'urltest' }));
		expect(screen.queryByRole('button', { name: /Bravo/ })).toBeNull();
		await fireEvent.click(screen.getAllByRole('button', { name: 'Действия сервера' })[0]);
		expect(screen.queryByRole('menuitem', { name: 'Сделать активным' })).toBeNull();
	});

	it('«Проверить задержки» — по каждому видимому тегу; only сужает', async () => {
		mount(sub(), { only: new Set(['b']) });
		expect(screen.queryByText('Alpha')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: 'Проверить задержки' }));
		await waitFor(() => expect(h.trigger).toHaveBeenCalledTimes(1));
		expect(h.trigger).toHaveBeenCalledWith('b');
	});

	it('«Проверить задержку» в меню — один сервер', async () => {
		mount();
		await fireEvent.click(screen.getAllByRole('button', { name: 'Действия сервера' })[0]);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Проверить задержку' }));
		expect(h.trigger).toHaveBeenCalledTimes(1);
	});

	it('«Открыть в окне» зовёт onopenall', async () => {
		const { onopenall } = mount();
		await fireEvent.click(screen.getByRole('button', { name: 'Открыть в окне' }));
		expect(onopenall).toHaveBeenCalled();
	});

	it('«Удалить» сначала показывает подтверждение', async () => {
		mount();
		await fireEvent.click(screen.getAllByRole('button', { name: 'Действия сервера' })[0]);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Удалить' }));
		expect(h.api.removeSubscriptionMember).not.toHaveBeenCalled();
		await fireEvent.click(screen.getAllByRole('button', { name: 'Удалить' }).at(-1)!);
		await waitFor(() => expect(h.api.removeSubscriptionMember).toHaveBeenCalled());
	});

	it('задержка: нет данных — «—», 0 — «нет ответа», иначе «N мс»', () => {
		singboxDelayHistory.set(new Map([['a', [0]], ['b', [120]]]));
		mount();
		expect(screen.getByText('нет ответа')).toBeTruthy();
		expect(screen.getByText('120 мс')).toBeTruthy();
	});

	it('без замера показывает «—»', () => {
		mount();
		expect(screen.getAllByText('—').length).toBe(2);
	});

	it('адрес скрыт, глаз показывает', async () => {
		mount();
		expect(screen.queryByText('a.example.com:443')).toBeNull();
		await fireEvent.click(screen.getAllByRole('button', { name: 'Показать' })[0]);
		expect(screen.getByText('a.example.com:443')).toBeTruthy();
	});
});
