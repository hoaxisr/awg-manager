import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, within } from '@testing-library/svelte';

const h = vi.hoisted(() => ({
	api: {
		updateSubscription: vi.fn(),
		refreshSubscription: vi.fn(),
		deleteSubscription: vi.fn(),
		setSubscriptionActiveMember: vi.fn().mockResolvedValue(undefined),
		getTraffic: vi.fn(() => new Promise(() => {})),
	},
	notify: { error: vi.fn(), success: vi.fn(), warning: vi.fn() },
	invalidate: vi.fn(),
	goto: vi.fn(),
	check: vi.fn(() => Promise.resolve()),
	tabProps: null as null | Record<string, unknown>,
	mobile: false,
}));

vi.mock('$lib/api/client', () => ({ api: h.api }));
vi.mock('$app/navigation', () => ({ goto: h.goto }));
vi.mock('$lib/stores/notifications', () => ({ notifications: h.notify }));
vi.mock('$lib/stores/subscriptions', async (orig) => {
	const actual = await orig<typeof import('$lib/stores/subscriptions')>();
	return { ...actual, subscriptionsStore: { ...actual.subscriptionsStore, invalidate: h.invalidate, refetch: h.invalidate } };
});
vi.mock('$lib/stores/singbox', async (orig) => ({
	...(await orig<typeof import('$lib/stores/singbox')>()),
	triggerDelayCheck: h.check,
}));

// Окно «Все серверы»: проверяются только пропсы, вкладка — своими тестами.
vi.mock('../SubscriptionMembersTab.svelte', () => ({
	default: (_anchor: unknown, props: Record<string, unknown>) => {
		h.tabProps = props;
	},
}));
vi.stubGlobal('matchMedia', () => ({ matches: h.mobile, addEventListener() {}, removeEventListener() {} }));

import { singboxDelayHistory } from '$lib/stores/singbox';
import SubscriptionsSection from './SubscriptionsSection.svelte';
import type { Subscription } from '$lib/types';

function sub(over: Partial<Subscription> = {}): Subscription {
	return {
		id: 's1',
		label: 'MyVPN',
		url: 'https://x/sub',
		mode: 'selector',
		enabled: true,
		refreshHours: 24,
		activeMember: 'a',
		selectorTag: 'sel',
		proxyIndex: 1,
		members: [
			{ tag: 'a', label: 'Alpha', protocol: 'vless', server: 'a.example.com', port: 443 },
			{ tag: 'b', label: 'Bravo', protocol: 'trojan', server: 'b.example.com', port: 8443 },
		],
		memberTags: ['a', 'b'],
		orphanTags: [],
		...over,
	} as unknown as Subscription;
}

function mount(subs: Subscription[] = [sub()], extra: Record<string, unknown> = {}) {
	const props = { subscriptions: subs, query: '', liveActives: {}, onadd: vi.fn(), ondetail: vi.fn(), ...extra };
	const r = render(SubscriptionsSection, { props });
	return { props, ...r };
}

async function menu(): Promise<string[]> {
	await fireEvent.click(screen.getAllByRole('button', { name: 'Действия' })[0]);
	return screen.getAllByRole('menuitem').map((el) => el.textContent?.trim() ?? '');
}

beforeEach(() => {
	vi.clearAllMocks();
	h.tabProps = null;
	h.mobile = false;
});

describe('SubscriptionsSection', () => {
	it('стрелка раскрывает и показывает серверы', async () => {
		mount();
		expect(screen.queryByText('Bravo')).toBeNull();
		await fireEvent.click(screen.getByRole('button', { name: /Развернуть/ }));
		expect(await screen.findByText('Bravo')).toBeTruthy();
	});

	it('query, совпавший только с сервером, раскрывает и фильтрует; очистка не закрывает раскрытое руками', async () => {
		const subs = [sub(), sub({ id: 's2', label: 'Other', memberTags: ['c'], members: [{ tag: 'c', label: 'Charlie', protocol: 'vless', server: 'c.example.com', port: 1 }] as never })];
		const { rerender } = mount(subs, { query: 'bravo' });
		expect(await screen.findByText('Bravo')).toBeTruthy();
		expect(screen.getAllByRole('radio')).toHaveLength(1);
		expect(screen.queryByText('Other')).toBeNull();
		await rerender({ subscriptions: subs, query: '', liveActives: {}, onadd: vi.fn(), ondetail: vi.fn() });
		expect(screen.queryByText('Bravo')).toBeNull();
		// раскрыли руками, поиск пришёл и ушёл — раскрытие осталось
		await fireEvent.click(screen.getAllByRole('button', { name: /Развернуть/ })[0]);
		await rerender({ subscriptions: subs, query: 'bravo', liveActives: {}, onadd: vi.fn(), ondetail: vi.fn() });
		await rerender({ subscriptions: subs, query: '', liveActives: {}, onadd: vi.fn(), ondetail: vi.fn() });
		expect(await screen.findByText('Bravo')).toBeTruthy();
	});

	it('свёрнутая руками найденная поиском остаётся свёрнутой и после очистки', async () => {
		const p = (query: string) => ({ subscriptions: [sub()], query, liveActives: {}, onadd: vi.fn(), ondetail: vi.fn() });
		const { rerender } = mount([sub()], { query: 'bravo' });
		expect(await screen.findByText('Bravo')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: /^Свернуть/ }));
		expect(screen.queryByText('Bravo')).toBeNull();
		await rerender(p(''));
		expect(screen.queryByText('Bravo')).toBeNull();
		expect(screen.getByRole('button', { name: /^Развернуть/ })).toBeTruthy();
	});

	it('свёрнутая руками найденная поиском раскрывается снова при новом запросе', async () => {
		const p = (query: string) => ({ subscriptions: [sub()], query, liveActives: {}, onadd: vi.fn(), ondetail: vi.fn() });
		const { rerender } = mount([sub()], { query: 'bravo' });
		expect(await screen.findByText('Bravo')).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: /^Свернуть/ }));
		expect(screen.queryByText('Bravo')).toBeNull();
		await rerender(p('brav'));
		expect(await screen.findByText('Bravo')).toBeTruthy();
	});

	it('раскрытие и смена поиска не запускают проверку задержек', async () => {
		const { rerender } = mount();
		await fireEvent.click(screen.getByRole('button', { name: /^Развернуть/ }));
		await rerender({ subscriptions: [sub()], query: 'bravo', liveActives: {}, onadd: vi.fn(), ondetail: vi.fn() });
		await rerender({ subscriptions: [sub()], query: 'alp', liveActives: {}, onadd: vi.fn(), ondetail: vi.fn() });
		expect(h.check).not.toHaveBeenCalled();
	});

	it('пусто: кнопка добавления в сером блоке', async () => {
		const { props } = mount([]);
		const buttons = screen.getAllByRole('button', { name: 'Добавить подписку' });
		expect(buttons).toHaveLength(2);
		await fireEvent.click(buttons[1]);
		expect(props.onadd).toHaveBeenCalled();
	});

	it('поиск оставляет только совпавшие подписки', () => {
		const subs = [sub(), sub({ id: 's2', label: 'Other', members: [], memberTags: [] })];
		render(SubscriptionsSection, { props: { subscriptions: subs, query: 'myvpn', liveActives: {}, onadd: vi.fn(), ondetail: vi.fn() } });
		expect(screen.getByText('MyVPN')).toBeTruthy();
		expect(screen.queryByText('Other')).toBeNull();
	});

	it('переключатель зовёт updateSubscription, ошибка уведомляет', async () => {
		h.api.updateSubscription.mockRejectedValueOnce(new Error('boom'));
		mount();
		await fireEvent.click(screen.getByRole('checkbox'));
		await waitFor(() => expect(h.api.updateSubscription).toHaveBeenCalledWith('s1', { enabled: false }));
		await waitFor(() => expect(h.notify.error).toHaveBeenCalledWith('Не удалось выключить «MyVPN»: роутер вернул ошибку', { details: 'boom' }));
		expect(screen.getByRole<HTMLInputElement>('checkbox').checked).toBe(true);
	});

	it('после успешного переключения тумблер занят, пока стор не перечитан', async () => {
		let release = () => {};
		h.invalidate.mockImplementationOnce(() => new Promise<void>((r) => (release = r)));
		h.api.updateSubscription.mockResolvedValueOnce({});
		const { container } = mount();
		await fireEvent.click(screen.getByRole('checkbox'));
		await waitFor(() => expect(h.invalidate).toHaveBeenCalled());
		expect(container.querySelector('.toggle-spinner')).not.toBeNull();
		release();
		await waitFor(() => expect(container.querySelector('.toggle-spinner')).toBeNull());
	});

	it('успешное переключение инвалидирует стор', async () => {
		h.api.updateSubscription.mockResolvedValueOnce({});
		mount();
		await fireEvent.click(screen.getByRole('checkbox'));
		await waitFor(() => expect(h.invalidate).toHaveBeenCalled());
	});

	it('меню: все пункты, обновление и проверка задержек активного', async () => {
		h.api.refreshSubscription.mockResolvedValue({ skippedDuplicate: 0, skippedVmess: 0, parseErrors: [] });
		mount();
		const items = await menu();
		expect(items).toEqual([
			'Открыть', 'Обновить сейчас', 'Проверить задержки', 'Проверить связь', 'История задержек',
			'График трафика', 'Изменить', 'Удалить',
		]);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Обновить сейчас' }));
		await waitFor(() => expect(h.api.refreshSubscription).toHaveBeenCalledWith('s1'));
		await menu();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Проверить задержки' }));
		await waitFor(() => expect(h.check).toHaveBeenCalledWith('a'));
	});

	it('«Проверить связь» без интерфейса — окно с объяснением, пункт не серый', async () => {
		mount([sub({ proxyIndex: -1 })]);
		await menu();
		const item = screen.getByRole('menuitem', { name: 'Проверить связь' });
		expect((item as HTMLButtonElement).disabled).toBe(false);
		await fireEvent.click(item);
		expect(await screen.findByText('Для подписки не удалось определить интерфейс тестирования.')).toBeTruthy();
		expect(screen.getByText('Тестирование (Подписка): MyVPN')).toBeTruthy();
	});

	it('меню: Открыть, Изменить, График', async () => {
		const { props } = mount();
		await menu();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Изменить' }));
		expect(h.goto).toHaveBeenCalledWith('/subscriptions/s1?tab=settings');
		await menu();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'График трафика' }));
		expect(props.ondetail).toHaveBeenCalledWith('a');
	});

	it('удаление: диалог, подтверждение зовёт deleteSubscription', async () => {
		h.api.deleteSubscription.mockResolvedValue(undefined);
		mount();
		await menu();
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Удалить' }));
		expect(await screen.findByText('Удалить подписку?')).toBeTruthy();
		await fireEvent.click(screen.getAllByRole('button', { name: 'Удалить' }).at(-1)!);
		await waitFor(() => expect(h.api.deleteSubscription).toHaveBeenCalledWith('s1'));
	});

	it('«Открыть в окне» показывает диалог «MyVPN — серверы»', async () => {
		mount();
		await fireEvent.click(screen.getByRole('button', { name: /Развернуть/ }));
		await fireEvent.click(await screen.findByRole('button', { name: /Открыть в окне/ }));
		expect(await screen.findByText('MyVPN — серверы')).toBeTruthy();
	});

	it('«Добавить подписку» зовёт onadd', async () => {
		const { props } = mount();
		await fireEvent.click(screen.getByRole('button', { name: 'Добавить подписку' }));
		expect(props.onadd).toHaveBeenCalled();
	});

	it('тип и подпись обновления видны в строке', () => {
		mount([sub(), sub({ id: 's2', label: 'Off', refreshHours: 0 })]);
		expect(screen.getByText(/каждые 24 ч/)).toBeTruthy();
		expect(screen.getByText(/обновление выкл\./)).toBeTruthy();
	});

	it('lastError — ячейка «Обновлена» красная, текст ошибки в title', () => {
		mount([sub({ lastError: 'boom' })]);
		const cell = screen.getByTitle('boom');
		expect(cell.classList.contains('col-text')).toBe(true);
		expect(cell.querySelector('.tone-danger')?.textContent).toBe('—');
	});

	it('окно «Все серверы»: живой активный и вид list на десктопе', async () => {
		mount([sub({ mode: 'urltest' })], { liveActives: { s1: 'b' } });
		await fireEvent.click(screen.getByRole('button', { name: /Развернуть/ }));
		await fireEvent.click(await screen.findByRole('button', { name: /Открыть в окне/ }));
		await waitFor(() => expect(h.tabProps).not.toBeNull());
		expect(h.tabProps?.liveActiveMember).toBe('b');
		expect(h.tabProps?.layout).toBe('list');
	});

	it('окно «Все серверы» на телефоне — вид compact', async () => {
		h.mobile = true;
		mount();
		await fireEvent.click(screen.getByRole('button', { name: /Развернуть/ }));
		await fireEvent.click(await screen.findByRole('button', { name: /Открыть в окне/ }));
		await waitFor(() => expect(h.tabProps).not.toBeNull());
		expect(h.tabProps?.layout).toBe('compact');
	});

	it('история задержек: столбики проверяют задержку, перечня значений нет', async () => {
		singboxDelayHistory.set(new Map([['a', [120, 0, 300]]]));
		mount();
		await fireEvent.click(screen.getAllByRole('button', { name: 'Действия' })[0]);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'История задержек' }));
		const bars = await screen.findByRole('button', { name: 'Задержка за последние проверки — нажмите, чтобы проверить' });
		expect(screen.queryByText(/120 мс · нет ответа/)).toBeNull();
		expect(within(screen.getByRole('dialog')).getByText('Alpha · 300 мс')).toBeTruthy();
		h.check.mockClear();
		await fireEvent.click(bars);
		expect(h.check).toHaveBeenCalledWith('a');
	});
});
