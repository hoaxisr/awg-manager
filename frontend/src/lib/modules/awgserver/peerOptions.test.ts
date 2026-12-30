// Окно клиента и подсказки модуля: свободный адрес и готовые AllowedIPs (B42).
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import ClientDrawer from './ClientDrawer.svelte';
import { peer, router } from './pages.test-helper';
import type { PeerView } from './types';

afterEach(() => {
	cleanup();
	vi.unstubAllGlobals();
});

const PATH = '/servers/s-1/peer-options';
const OPTIONS = { address: '10.8.0.6', homeOnly: ['10.8.0.0/24', '198.18.0.0/15'], allButHome: ['0.0.0.0/1', '::/0'] };

function open(client?: PeerView, gets: Record<string, unknown> = { [PATH]: OPTIONS }) {
	const fake = router(gets);
	const onclose = vi.fn();
	render(ClientDrawer, { server: 's-1', peer: client, onclose, onsaved: vi.fn() });
	return { ...fake, onclose };
}
const button = (name: string | RegExp) => screen.getByRole<HTMLButtonElement>('button', { name });
const field = (name: string) => screen.getByRole<HTMLInputElement>('textbox', { name });
const type = (name: string, value: string) => fireEvent.input(field(name), { target: { value } });
const routes = () => button(/Что клиент пускает/);
const picked = () => routes().textContent!.trim();
async function pick(name: RegExp) {
	await fireEvent.click(routes());
	await fireEvent.click(screen.getByRole('option', { name }));
}
const answered = () => new Promise((done) => setTimeout(done));
const suggested = () => vi.waitFor(() => expect(field('Адрес').value).toBe('10.8.0.6'));
/** Тело единственного изменяющего запроса. */
async function body(sent: [string, string, unknown][]) {
	await vi.waitFor(() => expect(sent).toHaveLength(1));
	return sent[0][2] as Record<string, unknown>;
}

describe('свободный адрес', () => {
	it('подставлен и в запрос не идёт', async () => {
		const fake = open();
		await suggested();
		expect(screen.getByText('Свободный адрес подобран')).toBeTruthy();
		expect(fake.asked).toEqual([PATH]);
		await type('Название', 'Дача');
		await fireEvent.click(button('Добавить'));
		expect((await body(fake.sent)).address).toBeUndefined();
	});

	it('подставленное не считается введённым: окно закрывается без вопроса', async () => {
		const { onclose } = open();
		await suggested();
		await fireEvent.click(within(screen.getByRole('dialog')).getByRole('button', { name: 'Закрыть' }));
		expect(onclose).toHaveBeenCalled();
	});

	it('введённое ответом не затирается и уходит в запрос', async () => {
		const fake = open();
		await type('Адрес', '10.8.0.9');
		await answered();
		expect(field('Адрес').value).toBe('10.8.0.9');
		await type('Название', 'Дача');
		await fireEvent.click(button('Добавить'));
		expect((await body(fake.sent)).address).toBe('10.8.0.9');
	});

	it('стёртое в запрос не идёт', async () => {
		const fake = open();
		await suggested();
		await type('Адрес', '');
		expect(screen.getByText('Пусто — подберём свободный')).toBeTruthy();
		await type('Название', 'Дача');
		await fireEvent.click(button('Добавить'));
		expect((await body(fake.sent)).address).toBeUndefined();
	});

	it('при правке со стёртым адресом «Сохранить» недоступно', async () => {
		open(peer('p2', 'Телефон'));
		expect(button('Сохранить').disabled).toBe(false);
		await type('Адрес', ' ');
		expect(button('Сохранить').disabled).toBe(true);
	});
});

describe('что клиент пускает через роутер', () => {
	it.each([
		[['198.18.0.0/15', '10.8.0.0/24'], 'Только домашняя сеть'],
		[['::/0', '0.0.0.0/1'], 'Всё, кроме домашней сети'],
		[['10.0.0.0/8'], 'Свой список'],
		[[], 'Весь трафик'],
	])('сохранённое %j — пункт «%s»', async (allowedIps, label) => {
		open(peer('p2', 'Телефон', { allowedIps }));
		await answered();
		expect(picked()).toBe(label);
	});

	it('готовый пункт без перемен список не шлёт', async () => {
		const fake = open(peer('p2', 'Телефон', { dns: ['1.1.1.1'], allowedIps: ['198.18.0.0/15', '10.8.0.0/24'] }));
		await answered();
		await type('Название', 'Планшет');
		await fireEvent.click(button('Сохранить'));
		expect(await body(fake.sent)).toEqual({ name: 'Планшет' });
		expect(fake.asked).toEqual([`${PATH}?dns=1.1.1.1`, `${PATH}?dns=1.1.1.1`]);
	});

	it('при сохранении берётся свежий список с DNS из формы', async () => {
		const fake = open(peer('p2', 'Телефон', { allowedIps: OPTIONS.homeOnly }));
		await answered();
		await type('DNS клиента', '9.9.9.9, 10.8.0.1');
		fake.gets[PATH] = { ...OPTIONS, homeOnly: [...OPTIONS.homeOnly, '9.9.9.9/32'] };
		await fireEvent.click(button('Сохранить'));
		expect((await body(fake.sent)).allowedIps).toEqual([...OPTIONS.homeOnly, '9.9.9.9/32']);
		expect(fake.asked.at(-1)).toBe(`${PATH}?dns=9.9.9.9,10.8.0.1`);
	});

	it('выбранный у нового клиента список уходит в запрос', async () => {
		const fake = open();
		await suggested();
		await type('Название', 'Дача');
		await pick(/Всё, кроме домашней сети/);
		await fireEvent.click(button('Добавить'));
		expect((await body(fake.sent)).allowedIps).toEqual(OPTIONS.allButHome);
	});

	it('запрос отказал: готовые пункты недоступны с причиной, прочие работают', async () => {
		const fake = open(undefined, {});
		await answered();
		await fireEvent.click(routes());
		expect(screen.getAllByText('нет')).toHaveLength(2);
		expect(screen.getAllByRole<HTMLButtonElement>('option').map((o) => o.disabled || o.getAttribute('aria-disabled') === 'true')).toEqual([
			false,
			true,
			true,
			false,
		]);
		await fireEvent.click(screen.getByRole('option', { name: /Свой список/ }));
		await type('Сети, по одной в строке', '10.0.0.0/8');
		await type('Название', 'Дача');
		expect(screen.getByText('Пусто — подберём свободный')).toBeTruthy();
		await fireEvent.click(button('Добавить'));
		expect((await body(fake.sent)).allowedIps).toEqual(['10.0.0.0/8']);
	});
});
