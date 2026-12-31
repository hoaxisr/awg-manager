import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { flushSync } from 'svelte';

vi.mock('$app/stores', async () => (await import('$lib/test-utils/kitStores')).pageAt('http://router/servers/wireguard/s-1'));
vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn() }));
import { event } from '$lib/test-utils/coreStream';
import { peer, router, Source, view } from './pages.test-helper';
import ServerPage from './ServerPage.svelte';

const NOW = new Date('2026-12-30T12:00:00Z');
const AT = NOW.getTime() / 1000;
const FOUR = [
	peer('p2', 'Телефон', { online: true, handshake: AT - 12, endpoint: '203.0.113.14:5000', rx: 4096, tx: 1024 }),
	peer('p3', 'Ноутбук', { online: true, handshake: AT - 70, rx: 1, tx: 1 }),
	peer('p4', 'Дача', { online: false, remoteSubnets: ['192.168.5.0/24', '192.168.6.0/24'], rx: 0, tx: 0 }),
	peer('p5', 'Гость', { enabled: false, rx: 9, tx: 9 }),
];

beforeEach(() => {
	vi.useFakeTimers();
	vi.setSystemTime(NOW);
});
afterEach(() => {
	cleanup();
	vi.useRealTimers();
	vi.unstubAllGlobals();
	vi.restoreAllMocks();
});

async function open(server = view({ peers: FOUR, endpoint: 'home.example.net:51820' })) {
	const fake = router({ '/servers/s-1': server });
	render(ServerPage, { id: 's-1' });
	await vi.advanceTimersByTimeAsync(0);
	return fake;
}
const line = (name: string) => screen.getByText(name, { selector: '.name-link' }).closest('tr')!;
const text = (name: string) => line(name).textContent!.replace(/\s+/g, ' ');
const live = (data: unknown) => {
	for (const source of Source.open) source.send('awgserver.peers', data);
	flushSync();
};
const hide = (hidden: boolean) => {
	vi.spyOn(document, 'hidden', 'get').mockReturnValue(hidden);
	document.dispatchEvent(new Event('visibilitychange'));
};

describe('страница сервера', () => {
	it('шапка и строки клиентов', async () => {
		await open();
		expect(screen.getByRole('link', { name: /Все серверы/ }).getAttribute('href')).toBe('/servers/wireguard');
		expect(screen.getByText('home.example.net:51820')).toBeTruthy();
		expect(screen.getByText('На связи 2 из 4.')).toBeTruthy();
		expect(text('Телефон')).toContain('12 сек. назад · 203.0.113.14');
		expect(text('Телефон')).toContain('↓ 4 КБ ↑ 1 КБ');
		expect(text('Дача')).toContain('сети 192.168.5.0/24 и ещё 1');
		expect(text('Дача')).toContain('не подключался · сеть за клиентом недоступна');
		// Выключенный: прочерк в трафике, даже если счётчики пришли.
		expect(text('Гость')).toContain('Выключен');
		expect(text('Гость')).toContain('—');
		expect(text('Гость')).not.toContain('↓');
	});

	it('выключатель клиента шлёт PUT с enabled (B19)', async () => {
		const { sent } = await open();
		await fireEvent.input(within(line('Гость')).getByRole('checkbox'), { target: { checked: true } });
		await vi.advanceTimersByTimeAsync(0);
		await fireEvent.input(within(line('Телефон')).getByRole('checkbox'), { target: { checked: false } });
		await vi.advanceTimersByTimeAsync(0);
		expect(sent).toEqual([
			['PUT', '/servers/s-1/peers/p5', { enabled: true }],
			['PUT', '/servers/s-1/peers/p2', { enabled: false }],
		]);
	});

	it('выключатель сервера в шапке шлёт stop', async () => {
		const { sent } = await open();
		await fireEvent.input(screen.getByRole('checkbox', { name: 'Дом' }), { target: { checked: false } });
		await vi.advanceTimersByTimeAsync(0);
		expect(sent).toEqual([['POST', '/servers/s-1/stop', undefined]]);
	});

	it('подписка называет сервер, поток меняет связь (B44)', async () => {
		await open();
		expect(Source.open.map((s) => s.url)).toEqual(['/api/m/awgserver/servers/s-1/live']);
		live({ server: 's-1', peers: [{ id: 'p4', online: true, handshake: AT, rx: 2048, tx: 2048 }] });
		expect(screen.getByText('На связи 3 из 4.')).toBeTruthy();
		expect(text('Дача')).toContain('↓ 2 КБ ↑ 2 КБ');
	});

	it('скрытая вкладка и уход со страницы поток закрывают (B29)', async () => {
		await open();
		hide(true);
		expect(Source.open).toEqual([]);
		await event('awgserver.servers');
		expect(Source.open).toEqual([]);
		hide(false);
		expect(Source.open).toHaveLength(1);
		cleanup();
		expect(Source.open).toEqual([]);
	});

	it('оборванный поток открывает следующее перечитывание, не таймер', async () => {
		await open();
		const first = Source.open[0];
		first.onerror!();
		await vi.advanceTimersByTimeAsync(600_000);
		expect(Source.open).toEqual([]);
		await event('awgserver.servers');
		await event('awgserver.servers');
		expect(Source.open).toHaveLength(1);
		expect(Source.open[0]).not.toBe(first);
	});

	it('перечитывание не монтирует страницу заново', async () => {
		const fake = await open(view());
		const before = line('Телефон');
		fake.gets['/servers/s-1'] = view({ name: 'Дача', peers: [peer('p2', 'Телефон'), peer('p3', 'Планшет')] });
		await event('awgserver.servers');
		expect(screen.getByText('Планшет')).toBeTruthy();
		expect(line('Телефон')).toBe(before);
	});

	it('успешное перечитывание свежее потока, следующее событие — снова поверх', async () => {
		const fake = await open(view({ peers: [peer('p2', 'Телефон', { online: false })] }));
		live({ server: 's-1', peers: [{ id: 'p2', online: true, rx: 4096, tx: 4096 }] });
		fake.gets['/servers/s-1'] = view({ peers: [peer('p2', 'Телефон', { online: false, rx: 1024, tx: 1024 })] });
		await event('awgserver.servers');
		expect(text('Телефон')).toContain('Не на связи');
		expect(text('Телефон')).toContain('↓ 1 КБ ↑ 1 КБ');
		live({ server: 's-1', peers: [{ id: 'p2', online: true, rx: 2048, tx: 2048 }] });
		expect(text('Телефон')).toContain('↓ 2 КБ ↑ 2 КБ');
	});

	it('неудачное перечитывание поток не сбрасывает', async () => {
		const fake = await open(view({ peers: [peer('p2', 'Телефон')] }));
		live({ server: 's-1', peers: [{ id: 'p2', online: true }] });
		vi.mocked(fetch).mockResolvedValueOnce(new Response('', { status: 500 }));
		await event('awgserver.servers');
		expect(text('Телефон')).toContain('На связи');
		expect(fake.asked).toEqual(['/servers/s-1?fresh=true']);
	});

	it('роутер не ответил: причина видна, переключатель заперт и не «выключен» (B25)', async () => {
		await open(view({ state: 'unknown', reason: { code: 'ndms_timeout', message: 'NDMS не ответил' } }));
		expect(screen.getByText('Неизвестно')).toBeTruthy();
		expect(screen.getByText('NDMS не ответил')).toBeTruthy();
		const toggle = screen.getByRole<HTMLInputElement>('checkbox', { name: 'Дом' });
		expect([toggle.disabled, toggle.indeterminate]).toEqual([true, true]);
	});

	it('без online и foreignAcl — прочерк, а не «не на связи»', async () => {
		await open(view());
		expect(screen.getByText('Клиентов: 2.')).toBeTruthy();
		expect(text('Телефон')).not.toContain('связи');
		expect(text('Телефон')).toContain('—');
	});

	it('сервера нет на роутере: переключатель заперт, счётчиков нет', async () => {
		await open(view({ state: 'missing', peers: FOUR }));
		expect(screen.getByRole<HTMLInputElement>('checkbox', { name: 'Дом' }).disabled).toBe(true);
		// Добавлять некуда; клиенты не переключаются.
		expect(screen.queryByRole('button', { name: 'Добавить клиента' })).toBeNull();
		expect(within(line('Телефон')).getByRole<HTMLInputElement>('checkbox').disabled).toBe(true);
		expect(text('Телефон')).toContain('сервера нет');
		expect(text('Телефон')).not.toContain('↓');
	});

	it('удалённый сервер не показывается по прежним данным', async () => {
		const fake = await open();
		delete fake.gets['/servers/s-1'];
		await event('awgserver.servers');
		expect(screen.getByText('Такого сервера нет: возможно, его удалили.')).toBeTruthy();
		expect(screen.queryByText('Телефон')).toBeNull();
	});
});
