import '@testing-library/jest-dom/vitest';
import { flushSync } from 'svelte';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, screen, waitFor } from '@testing-library/svelte';

Object.defineProperty(window, 'matchMedia', { configurable: true, value: () => ({ matches: false, addEventListener: () => {}, removeEventListener: () => {} }) });
vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} });

import './index.svelte';

type El = HTMLElement & Record<string, unknown>;
function put(html: string): El {
	document.body.innerHTML = html;
	flushSync();
	return document.body.firstElementChild as El;
}
afterEach(() => (document.body.innerHTML = ''));

describe('elements_render_panel_components', () => {
	it('кнопка: вид, подпись как текст, нажатие, запрет', async () => {
		const el = put('<awgm-button label="<i>Пуск</i>" variant="primary"></awgm-button>');
		const press = vi.fn();
		el.addEventListener('click', press);
		const button = screen.getByRole('button', { name: '<i>Пуск</i>' });
		expect(button).toHaveClass('variant-primary');
		await fireEvent.click(button);
		expect(press).toHaveBeenCalledTimes(1);
		el.disabled = true;
		flushSync();
		expect(button).toBeDisabled();
	});

	it('плашка: свойство меняет её на месте', () => {
		const el = put('<awgm-badge state="ok" label="Работает"></awgm-badge>');
		expect(screen.getByText('Работает')).toBeInTheDocument();
		el.label = 'Стоит';
		flushSync();
		expect(screen.getByText('Стоит')).toBeInTheDocument();
		expect(screen.queryByText('Работает')).toBeNull();
	});
});

describe('elements_value_is_fresh_in_author_handler', () => {
	it('поле: обработчик, поставленный до вставки, уже видит введённое', async () => {
		const el = document.createElement('awgm-input') as El;
		const seen: unknown[] = [];
		el.addEventListener('input', () => seen.push(el.value));
		el.setAttribute('label', 'Порт');
		document.body.append(el);
		flushSync();
		await fireEvent.input(screen.getByLabelText('Порт'), { target: { value: '443' } });
		expect(seen).toEqual(['443']);
		// Сброс к прежнему доходит и до поля.
		el.value = '';
		flushSync();
		expect(screen.getByLabelText('Порт')).toHaveValue('');
	});

	it.each(['awgm-toggle', 'awgm-checkbox'])('%s: checked, и вернуть прежнее можно', async (tag) => {
		const el = put(`<${tag} label="Включено"></${tag}>`);
		const seen: unknown[] = [];
		el.addEventListener('change', () => seen.push(el.checked));
		const box = screen.getByLabelText('Включено');
		expect(el.checked).toBe(false);
		await fireEvent.click(box);
		expect(seen).toEqual([true]);
		el.checked = false;
		flushSync();
		expect(box).not.toBeChecked();
	});

	it('список: одно change, значение уже новое', async () => {
		const el = put('<awgm-dropdown label="Режим" value="a"></awgm-dropdown>');
		el.options = [{ value: 'a', label: 'Первый' }, { value: 'b', label: 'Второй' }];
		flushSync();
		const seen: unknown[] = [];
		el.addEventListener('change', () => seen.push(el.value));
		await fireEvent.click(screen.getByRole('button', { name: /Режим/ }));
		await fireEvent.click(await screen.findByRole('option', { name: /Второй/ }));
		expect(seen).toEqual(['b']);
		await waitFor(() => expect(screen.getByRole('button', { name: /Режим/ })).toHaveTextContent('Второй'));
	});
});

it('elements_attributes: логические, составные, снятие', () => {
	const el = put('<awgm-input label="Адрес" disabled full-width error="Занят" rows="3"></awgm-input>');
	const field = () => screen.getByLabelText('Адрес');
	expect([el.disabled, el.fullWidth, el.rows]).toEqual([true, true, 3]);
	expect(field().tagName).toBe('TEXTAREA');
	expect(field()).toBeDisabled();
	expect(screen.getByText('Занят')).toBeInTheDocument();
	el.setAttribute('disabled', 'false');
	el.removeAttribute('error');
	flushSync();
	// Не toBeEnabled: jest-dom смотрит и на атрибут обёртки.
	expect((field() as HTMLTextAreaElement).disabled).toBe(false);
	expect(screen.queryByText('Занят')).toBeNull();
});

it('elements_survive_move: введённое цело, компонент один', async () => {
	const el = put('<awgm-input label="Имя"></awgm-input><div></div>');
	await fireEvent.input(screen.getByLabelText('Имя'), { target: { value: 'дом' } });
	document.body.lastElementChild!.append(el);
	flushSync();
	await waitFor(() => expect(screen.getAllByLabelText('Имя')).toHaveLength(1));
	expect(screen.getByLabelText('Имя')).toHaveValue('дом');
});
