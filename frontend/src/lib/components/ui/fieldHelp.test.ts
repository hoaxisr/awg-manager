import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import Input from './Input.svelte';
import Dropdown from './Dropdown.svelte';
import Toggle from './Toggle.svelte';
import RadioGroup from './RadioGroup.svelte';
import SideDrawer from './SideDrawer.svelte';
import { createRawSnippet } from 'svelte';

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

	it('RadioGroup: help sits behind «?», the group keeps its caption as name', async () => {
		render(RadioGroup, {
			label: 'Режим',
			name: 'mode',
			value: 'a',
			options: [{ value: 'a', label: 'A' }],
			help: HELP,
			onchange: vi.fn(),
		});
		expect(screen.getByRole('radiogroup', { name: 'Режим' })).toBeTruthy();
		await expectHelpBehindButton('Режим');
	});

	it('SideDrawer: shows the description under the title', () => {
		const children = createRawSnippet(() => ({ render: () => '<p>body</p>' }));
		render(SideDrawer, { open: true, onClose: vi.fn(), title: 'Профиль', description: 'Как проверяется туннель.', children });
		const title = screen.getByRole('heading', { name: 'Профиль' });
		expect(title.nextElementSibling?.textContent).toBe('Как проверяется туннель.');
	});
});
