import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import Input from './Input.svelte';
import Dropdown from './Dropdown.svelte';
import Toggle from './Toggle.svelte';
import Checkbox from './Checkbox.svelte';

const HELP = 'Что делает это поле';

// Пояснение прячется за «?» у подписи, как в интерфейсе роутера: текста на
// странице нет, пока по значку не щёлкнули.
async function expectHelpBehindButton(label: string): Promise<void> {
	expect(screen.queryByText(HELP)).toBeNull();
	const btn = screen.getByRole('button', { name: m.ui_field_help_aria({ label }) });
	await fireEvent.click(btn);
	expect(screen.getByRole('tooltip').textContent?.trim()).toBe(HELP);
}

describe('field help («?» at the label)', () => {
	afterEach(cleanup);

	it('Input: help sits behind «?», the field keeps its label', async () => {
		render(Input, { label: 'Адрес', id: 'addr', help: HELP });
		expect(screen.getByLabelText<HTMLInputElement>('Адрес').id).toBe('addr');
		await expectHelpBehindButton('Адрес');
	});

	it('Dropdown: help sits behind «?»', async () => {
		render(Dropdown, { label: 'Маршрут', options: [{ value: 'a', label: 'A' }], help: HELP });
		await expectHelpBehindButton('Маршрут');
	});

	it('Toggle: help sits behind «?» and clicking it does not flip the toggle', async () => {
		const onchange = vi.fn();
		render(Toggle, { checked: false, label: 'Автопилот', help: HELP, onchange });
		await expectHelpBehindButton('Автопилот');
		expect(onchange).not.toHaveBeenCalled();
		expect(screen.getByLabelText<HTMLInputElement>('Автопилот').checked).toBe(false);
	});

	it('Toggle without a visible label still shows its help behind «?»', async () => {
		const onchange = vi.fn();
		render(Toggle, { checked: false, ariaLabel: 'Автопилот', help: HELP, onchange });
		await expectHelpBehindButton('Автопилот');
		expect(onchange).not.toHaveBeenCalled();
		expect(screen.getByLabelText<HTMLInputElement>('Автопилот').checked).toBe(false);
	});

	it('Checkbox: help sits behind «?», outside the label, and clicking it does not tick the box', async () => {
		const onchange = vi.fn();
		const { container } = render(Checkbox, { checked: false, label: 'Копии', help: HELP, onchange });
		await expectHelpBehindButton('Копии');
		expect(onchange).not.toHaveBeenCalled();
		expect(container.querySelector('label button')).toBeNull();
	});

	it('mouse: opens on hover after a delay, closes on leave; a click keeps it open', async () => {
		vi.useFakeTimers();
		try {
			render(Input, { label: 'Адрес', help: HELP });
			const btn = screen.getByRole('button', { name: m.ui_field_help_aria({ label: 'Адрес' }) });
			const pass = async (ms: number) => { await vi.advanceTimersByTimeAsync(ms); };
			await fireEvent.pointerEnter(btn, { pointerType: 'mouse' });
			await pass(200);
			expect(screen.queryByRole('tooltip')).toBeNull();
			await pass(100);
			expect(btn.getAttribute('aria-describedby')).toBe(screen.getByRole('tooltip').id);
			await fireEvent.pointerLeave(btn, { pointerType: 'mouse' });
			await pass(100);
			// Указатель перешёл на саму подсказку — она остаётся.
			await fireEvent.pointerEnter(screen.getByRole('tooltip'), { pointerType: 'mouse' });
			await pass(1000);
			await fireEvent.pointerLeave(screen.getByRole('tooltip'), { pointerType: 'mouse' });
			await pass(200);
			expect(screen.queryByRole('tooltip')).toBeNull();

			await fireEvent.pointerEnter(btn, { pointerType: 'mouse' });
			await pass(300);
			await fireEvent.click(btn);
			await fireEvent.pointerLeave(btn, { pointerType: 'mouse' });
			await pass(1000);
			expect(screen.getByRole('tooltip')).toBeTruthy();
			await fireEvent.click(btn);
			expect(screen.queryByRole('tooltip')).toBeNull();
		} finally {
			vi.useRealTimers();
		}
	});
});
