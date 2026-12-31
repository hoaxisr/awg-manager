import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';

vi.mock('$app/navigation', () => ({ goto: vi.fn(), beforeNavigate: vi.fn() }));
vi.mock('$app/stores', async () => (await import('$lib/test-utils/kitStores')).pageAt('http://router/servers/wireguard/s-1'));
import { droppedLine, leftLine } from './report';
import { router, view, settle } from './pages.test-helper';
import ServerPage from './ServerPage.svelte';
import type { ServerView } from './types';

afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
});

async function open(over: Partial<ServerView>) {
	const fake = router({ '/servers/s-1': view(over), '/options': { segments: [], policies: [], modes: [] } });
	render(ServerPage, { id: 's-1' });
	await settle();
	return fake;
}
const button = (name: string) => screen.queryByRole<HTMLButtonElement>('button', { name });

describe('состояния сервера', () => {
	it('нет на роутере: «Восстановить» и «Удалить», без «Добавить клиента»', async () => {
		const { sent } = await open({ state: 'missing' });
		expect(screen.getByText('Сервера нет на роутере')).toBeTruthy();
		expect([!!button('Восстановить'), !!button('Удалить'), !!button('Добавить клиента'), !!button('Применить заново')]).toEqual([
			true,
			true,
			false,
			false,
		]);
		await fireEvent.click(button('Восстановить')!);
		await settle();
		expect(sent).toEqual([['POST', '/servers/s-1/apply', undefined]]);
	});

	it('нет на роутере: правятся только DNS и адрес для клиентов', async () => {
		await open({ state: 'missing' });
		await fireEvent.click(screen.getByRole('button', { name: 'Настройки' }));
		await settle();
		// jsdom `inert` не знает: Svelte ставит свойство, его и ищем по предкам.
		const inert = (el: Element | null): boolean => !!el && ((el as HTMLElement).inert || inert(el.parentElement));
		const at = (label: string) => inert(screen.getByLabelText(label));
		expect([at('Порт'), at('Адрес и маска'), at('Название'), at('Адрес')]).toEqual([true, true, true, false]);
		await fireEvent.click(screen.getByRole('button', { name: 'Маскировка' }));
		await settle();
		expect(inert(screen.getByRole('button', { name: /Создать другие/ }))).toBe(true);
	});

	it('запись без ключа: восстановить нельзя и сказано почему', async () => {
		const fake = await open({ state: 'missing' });
		fake.replies['POST /servers/s-1/apply'] = [[409, { code: 'awgserver.no_private_key', message: 'ключа нет' }]];
		await fireEvent.click(button('Восстановить')!);
		await settle();
		expect(screen.getByText(/В записи нет ключа сервера/)).toBeTruthy();
		expect(button('Восстановить')).toBeNull();
	});

	it('restorable: false — причина сразу, «Восстановить» не предлагается, «Удалить» есть', async () => {
		await open({ state: 'missing', restorable: false });
		expect(screen.getByText(/В записи нет ключа сервера/)).toBeTruthy();
		expect([!!button('Восстановить'), !!button('Удалить')]).toEqual([false, true]);
	});

	it('restorable: false при несовпадении «Применить заново» не убирает', async () => {
		await open({ state: 'mismatch', restorable: false });
		expect(!!button('Применить заново')).toBe(true);
		expect(screen.queryByText(/В записи нет ключа сервера/)).toBeNull();
	});

	it('не совпадает: «Применить заново», отказ — в плашке', async () => {
		const fake = await open({ state: 'mismatch' });
		expect([!!button('Применить заново'), !!button('Восстановить'), !!button('Добавить клиента')]).toEqual([true, false, true]);
		fake.replies['POST /servers/s-1/apply'] = [[502, { code: 'ndms_timeout', message: 'NDMS не ответил' }]];
		await fireEvent.click(button('Применить заново')!);
		await settle();
		expect(screen.getByRole('alert').textContent).toContain('NDMS не ответил');
	});

	it('итог: строки left и dropped, незнакомый what не ломает', async () => {
		const fake = await open({ state: 'mismatch' });
		fake.replies['POST /servers/s-1/apply'] = [
			[
				200,
				{
					dropped: [{ what: 'allow-ips', name: '10.0.0.0/24', peer: 'Офис', message: 'x' }],
					left: [{ what: 'quantum', name: 'q1', message: 'новое' }],
				},
			],
		];
		await fireEvent.click(button('Применить заново')!);
		await settle();
		expect(screen.getByText('Сеть 10.0.0.0/24 снята с клиента «Офис»: у него она не сохранена.')).toBeTruthy();
		expect(screen.getByText('q1: новое')).toBeTruthy();
		await fireEvent.click(button('Закрыть')!);
		expect(screen.queryByText('q1: новое')).toBeNull();
	});

	it('неизвестно: причина, применять нечем, клиента не добавить', async () => {
		await open({ state: 'unknown', reason: { code: 'ndms_timeout', message: 'NDMS не ответил' } });
		expect(screen.getByText('Состояние неизвестно')).toBeTruthy();
		expect(screen.getByText('NDMS не ответил')).toBeTruthy();
		expect([!!button('Восстановить'), !!button('Применить заново'), button('Добавить клиента')!.disabled]).toEqual([false, false, true]);
	});

	it('работает — плашек нет', async () => {
		await open({});
		expect([!!button('Восстановить'), !!button('Применить заново')]).toEqual([false, false]);
	});
});

describe('строка на каждый what', () => {
	const n = { name: 'N', peer: 'P', message: 'M' };
	it.each([
		['segment', 'Домашняя сеть N: её нет на роутере, доступ в неё не открыт.'],
		['subnet', 'Сеть за клиентом «P» не поставлена. M'],
		['allow-ips', 'Сеть N снята с клиента «P»: у него она не сохранена.'],
		['nat', 'Выход только в интернет не настроен: M'],
		['policy', 'Политика N не привязана: её нет на роутере.'],
		['constructor', 'N: M'],
	])('dropped %s', (what, text) => expect(droppedLine({ ...n, what })).toBe(text));
	it.each([
		['peer', 'Клиент «N»: в панели его нет.'],
		['nat', 'Клиенты выходят через любой интерфейс (ip nat), а в настройках выбран другой режим.'],
		['static', 'Клиенты выходят через N (ip static): в настройках этого нет.'],
		['policy', 'Привязана политика N: в настройках её нет.'],
		['wat', 'N: M'],
	])('left %s', (what, text) => expect(leftLine({ ...n, what })).toBe(text));
});
