import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';
import SubscriptionServerList from './SubscriptionServerList.svelte';
import { singboxDelayHistory } from '$lib/stores/singbox';
import { bandwidthSamples, formatBandwidth } from '$lib/stores/memberBandwidth.svelte';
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
vi.mock('$lib/stores/memberBandwidth.svelte', async (orig) => {
	const { readable } = await import('svelte/store');
	return { ...(await orig<typeof import('$lib/stores/memberBandwidth.svelte')>()), bandwidthSupported: readable(true) };
});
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
	bandwidthSamples.clear();
});

describe('SubscriptionServerList', () => {
	it('клик по кружку выбирает активный сервер', async () => {
		mount();
		await fireEvent.click(screen.getByRole('radio', { name: /Bravo/ }));
		await waitFor(() => expect(h.api.setSubscriptionActiveMember).toHaveBeenCalledWith('s1', 'b'));
	});

	it('удачный выбор сразу снимает отметку с прежнего активного, не дожидаясь списка', async () => {
		mount();
		const alpha = screen.getByRole<HTMLInputElement>('radio', { name: /Alpha/ });
		const bravo = screen.getByRole<HTMLInputElement>('radio', { name: /Bravo/ });
		expect(alpha.checked).toBe(true);
		await fireEvent.click(bravo);
		await waitFor(() => expect(h.api.setSubscriptionActiveMember).toHaveBeenCalledWith('s1', 'b'));
		await waitFor(() => expect(alpha.checked).toBe(false));
		expect(bravo.checked).toBe(true);
	});

	it('выбор из меню отмечает выбранный кружок и снимает прежний', async () => {
		mount();
		const alpha = screen.getByRole<HTMLInputElement>('radio', { name: /Alpha/ });
		const bravo = screen.getByRole<HTMLInputElement>('radio', { name: /Bravo/ });
		const menus = screen.getAllByRole('button', { name: 'Действия сервера' });
		await fireEvent.click(menus[menus.length - 1]);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Сделать активным' }));
		await waitFor(() => expect(h.api.setSubscriptionActiveMember).toHaveBeenCalledWith('s1', 'b'));
		await waitFor(() => expect(bravo.checked).toBe(true));
		expect(alpha.checked).toBe(false);
	});

	it('urltest: кружков и пункта «Сделать активным» нет', async () => {
		mount(sub({ mode: 'urltest' }));
		expect(screen.queryByRole('radio')).toBeNull();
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

	it('замер скорости виден в строке сервера', () => {
		bandwidthSamples.set('b', { kbps: 8000, at: Date.now() });
		mount();
		expect(screen.getByText(formatBandwidth(8000))).toBeTruthy();
	});

	it('у кружков нет общей группы: стрелки не переключают сервер', () => {
		mount();
		const names = screen.getAllByRole<HTMLInputElement>('radio').map((r) => r.name);
		expect(new Set(names).size).toBe(names.length);
	});

	it('неудачный выбор оставляет кружок пустым', async () => {
		h.api.setSubscriptionActiveMember.mockRejectedValueOnce(new Error('boom'));
		mount();
		const radio = screen.getByRole<HTMLInputElement>('radio', { name: /Bravo/ });
		await fireEvent.click(radio);
		await waitFor(() => expect(h.api.setSubscriptionActiveMember).toHaveBeenCalledWith('s1', 'b'));
		await waitFor(() => expect(radio.checked).toBe(false));
	});
});
