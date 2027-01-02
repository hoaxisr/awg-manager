import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import DnsServerDrawer from './DnsServerDrawer.svelte';

vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		disconnect() {}
	},
);

function show(index: number | null = null, servers: string[] = ['https://1.1.1.1/dns-query'], changes: Record<string, unknown> = {}) {
	const calls = { ondone: vi.fn(), onclose: vi.fn(), ondelete: vi.fn() };
	return { ...calls, ...render(DnsServerDrawer, { props: { index, servers, ...calls, ...changes } }) };
}
const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const press = (name: string) => fireEvent.click(button(name));
const address = () => screen.getByLabelText<HTMLInputElement>('Адрес');
const type = (value: string) => fireEvent.input(address(), { target: { value } });
const way = () => screen.getByLabelText('Как спрашивать');
async function pick(name: string) {
	await fireEvent.click(way());
	await fireEvent.click(screen.getByRole('option', { name }));
}

afterEach(cleanup);

describe('DNS server drawer', () => {
	it('a new server is a way and an address', async () => {
		const { ondone } = show();
		expect(address()).toHaveFocus();
		expect(button('Готово')).toBeDisabled();
		await fireEvent.click(way());
		expect(screen.getAllByRole('option').map((o) => o.textContent!.trim())).toEqual(['DoH', 'DoT', 'DoH3', 'Обычный, UDP', 'Обычный, TCP']);
		await fireEvent.click(screen.getByRole('option', { name: 'DoT' }));
		await type('dns.example');
		await press('Готово');
		expect(ondone.mock.calls).toEqual([['tls://dns.example']]);
	});

	it('a whole address sets the way; a way chosen after it wins', async () => {
		const { ondone } = show();
		await type('udp://9.9.9.9');
		expect(way()).toHaveTextContent('Обычный, UDP');
		await pick('DoH3');
		expect(address().value).toBe('9.9.9.9');
		await press('Готово');
		expect(ondone.mock.calls).toEqual([['h3://9.9.9.9/dns-query']]);
	});

	it('what would be refused is told at the field before sending', async () => {
		show();
		await type('1.2.3');
		expect(address()).not.toBeInvalid();
		await fireEvent.blur(address());
		expect(address()).toHaveAccessibleDescription('Проверьте адрес сервера DNS');
		await type('quic://dns.example');
		expect(address()).toHaveAccessibleDescription('Такой вид сервера не поддерживается. Выберите способ из списка');
		await type('2001:db8::1');
		expect(address()).toHaveAccessibleDescription('Шифрованный DNS с адресом IPv6 не поддерживается. Укажите адрес IPv4');
		await type('1.1.1.1');
		expect(address()).toHaveAccessibleDescription('Этот сервер уже есть');
		expect(button('Готово')).toBeDisabled();
		await type('1.1.1.2');
		expect([button('Готово').disabled, address().getAttribute('aria-invalid')]).toEqual([false, null]);
	});

	it('a server by name and a plain one are warned about', async () => {
		show();
		expect(address()).not.toHaveAccessibleDescription(/Адрес сервера по его домену/);
		await type('dns.example');
		expect(address()).toHaveAccessibleDescription(
			'Адрес сервера по его домену узнаётся у самого роутера. Если роутер сам пересылает запросы в маршрутизацию, домен не найдётся: укажите IP-адрес',
		);
		expect(way()).not.toHaveAccessibleDescription();
		await pick('Обычный, TCP');
		expect(way()).toHaveAccessibleDescription(/^Обычный DNS: провайдер может подменять его ответы/);
	});

	it('an untouched server stays as it is, whatever it is', async () => {
		const strange = 'tls://1.2.3.4/what';
		const { ondone, ondelete } = show(1, ['https://1.1.1.1/dns-query', strange]);
		expect([way().textContent!.trim(), address().value, address().getAttribute('aria-invalid')]).toEqual(['DoT', '1.2.3.4/what', null]);
		await press('Готово');
		expect(ondone.mock.calls).toEqual([[strange]]);
		await press('Удалить');
		expect(ondelete).toHaveBeenCalledTimes(1);
	});

	it('ways the engine does not know are neither offered nor taken', async () => {
		show(null, [], { ways: ['https', 'tls', 'udp'] });
		await fireEvent.click(way());
		expect(screen.getAllByRole('option').map((o) => o.textContent!.trim())).toEqual(['DoH', 'DoT', 'Обычный, UDP']);
		await type('h3://dns.example');
		expect(address()).toHaveAccessibleDescription('Такой вид сервера не поддерживается. Выберите способ из списка');
		expect(button('Готово')).toBeDisabled();
	});
});
