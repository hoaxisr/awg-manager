import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$lib/api/client', () => ({
	api: { singboxDeleteTunnel: vi.fn(() => Promise.resolve([])), getTraffic: vi.fn(() => new Promise(() => {})) },
}));
vi.mock('$lib/stores/singbox', async (orig) => {
	const actual = await orig<typeof import('$lib/stores/singbox')>();
	return { ...actual, triggerDelayCheck: vi.fn(() => Promise.resolve()) };
});

import { goto } from '$app/navigation';
import { api } from '$lib/api/client';
import { triggerDelayCheck } from '$lib/stores/singbox';
import SingboxSection from './SingboxSection.svelte';
import type { SingboxTunnel, Subscription, SubscriptionMember } from '$lib/types';

function tunnel(over: Partial<SingboxTunnel> = {}): SingboxTunnel {
	return {
		tag: 'vless-nl',
		protocol: 'vless',
		server: 'nl.example',
		port: 443,
		security: 'reality',
		transport: 'tcp',
		listenPort: 1080,
		proxyInterface: 'Proxy0',
		connectivity: { connected: true, latency: null },
		kernelInterface: 't2s0',
		running: true,
		...over,
	};
}

function card() {
	const member: SubscriptionMember = { tag: 'sub-1-a', label: 'DE node', protocol: 'trojan', server: 'de.example', port: 8443 };
	return { subscription: { id: 'sub-1', label: 'My sub', url: '', path: '', selectorTag: 'sel', proxyIndex: 1 } as Subscription, activeMember: member };
}

function mount(tunnels: SingboxTunnel[], cards: ReturnType<typeof card>[] = [], extra: Record<string, unknown> = {}) {
	const props = { tunnels, activeCards: cards, ondetail: vi.fn(), openWizard: vi.fn(), onsort: vi.fn(), autoDelayCheckNonce: 0, ...extra };
	render(SingboxSection, { props });
	return props;
}

async function openMenu(index = 0) {
	await fireEvent.click(screen.getAllByRole('button', { name: 'Действия' })[index]);
	return screen.getAllByRole('menuitem').map((el) => el.textContent?.trim());
}

beforeEach(() => vi.clearAllMocks());

describe('SingboxSection', () => {
	it('пусто: три кнопки мастера', async () => {
		const p = mount([]);
		await fireEvent.click(screen.getByRole('button', { name: /Один сервер/ }));
		await fireEvent.click(screen.getByRole('button', { name: /Группа серверов/ }));
		await fireEvent.click(screen.getByRole('button', { name: /Подписка/ }));
		expect(p.openWizard.mock.calls.map((c) => c[0])).toEqual(['single', 'inline', 'url']);
	});

	it('кнопка «Добавить» над таблицей открывает выбор вида', async () => {
		const p = mount([tunnel()]);
		await fireEvent.click(screen.getByRole('button', { name: 'Добавить' }));
		expect(p.openWizard).toHaveBeenCalledWith('choose');
	});

	it('меню выхода: все действия карточки', async () => {
		mount([tunnel()]);
		expect(await openMenu()).toEqual([
			'Открыть',
			'График трафика',
			'Проверить задержку',
			'Диагностика',
			'Удалить',
		]);
	});

	it('меню узла подписки — без «Удалить»', async () => {
		mount([], [card()]);
		const items = await openMenu();
		expect(items).toContain('Открыть');
		expect(items).toContain('Проверить задержку');
		expect(items).not.toContain('Удалить');
	});

	it('«Открыть» ведёт в редактор, «График трафика» — ondetail', async () => {
		const p = mount([tunnel()]);
		await openMenu();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Открыть' }));
		expect(goto).toHaveBeenCalledWith('/singbox/vless-nl');
		await openMenu();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'График трафика' }));
		expect(p.ondetail).toHaveBeenCalledWith('vless-nl');
	});

	it('«Открыть» у узла подписки — страница подписки', async () => {
		mount([], [card()]);
		await openMenu();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Открыть' }));
		expect(goto).toHaveBeenCalledWith('/subscriptions/sub-1');
	});

	it('«Проверить задержку» ставит замер по тегу', async () => {
		mount([tunnel()]);
		await openMenu();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Проверить задержку' }));
		expect(triggerDelayCheck).toHaveBeenCalledWith('vless-nl');
	});

	it('«Удалить» просит подтверждение; отмена ничего не удаляет', async () => {
		mount([tunnel()]);
		await openMenu();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Удалить' }));
		expect(screen.getByText(/Удалить туннель/)).toBeTruthy();
		expect(api.singboxDeleteTunnel).not.toHaveBeenCalled();
		await fireEvent.click(screen.getByRole('button', { name: 'Отмена' }));
		expect(api.singboxDeleteTunnel).not.toHaveBeenCalled();
	});

	it('подтверждение удаляет выход по тегу', async () => {
		mount([tunnel()]);
		await openMenu();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Удалить' }));
		const dialog = screen.getByRole('dialog');
		const confirm = Array.from(dialog.querySelectorAll('button')).find((b) => b.textContent?.trim() === 'Удалить');
		await fireEvent.click(confirm!);
		await waitFor(() => expect(api.singboxDeleteTunnel).toHaveBeenCalledWith('vless-nl'));
	});

	it('диагностика недоступна без kernel-интерфейса', async () => {
		mount([tunnel({ kernelInterface: undefined })]);
		await openMenu();
		expect(screen.getByRole('menuitem', { name: 'Диагностика' })).toHaveProperty('disabled', true);
	});

	it('заголовок «Сервер» сортируется', async () => {
		const p = mount([tunnel()]);
		await fireEvent.click(screen.getByRole('button', { name: /Сервер/ }));
		expect(p.onsort).toHaveBeenCalledWith('server');
	});

	it('массовый замер: только запущенные выходы и узлы подписок', async () => {
		mount([tunnel(), tunnel({ tag: 'off', running: false })], [card()], { autoDelayCheckNonce: 1 });
		await waitFor(() => expect(triggerDelayCheck).toHaveBeenCalledTimes(2));
		const tags = vi.mocked(triggerDelayCheck).mock.calls.map((c) => c[0]);
		expect(tags).toEqual(['vless-nl', 'sub-1-a']);
	});
});
