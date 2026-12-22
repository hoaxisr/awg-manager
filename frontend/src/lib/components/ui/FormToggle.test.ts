import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import FormToggle from './FormToggle.svelte';

afterEach(() => cleanup());

describe('FormToggle', () => {
	it('нажатие на подпись переключает и сообщает новое значение', async () => {
		const onchange = vi.fn();
		render(FormToggle, { props: { checked: false, label: 'Свой', onchange } });
		const box = screen.getByRole<HTMLInputElement>('checkbox', { name: 'Свой' });
		await fireEvent.click(screen.getByText('Свой'));
		expect(box.checked).toBe(true);
		expect(onchange).toHaveBeenCalledExactlyOnceWith(true);
	});

	it('без видимой подписи имя берётся из ariaLabel', () => {
		render(FormToggle, { props: { checked: true, ariaLabel: 'Перезапуск' } });
		expect(screen.getByRole('checkbox', { name: 'Перезапуск' })).toBeTruthy();
	});

	it('занятое поле нажатие на подпись не меняет', async () => {
		const onchange = vi.fn();
		render(FormToggle, { props: { checked: false, label: 'Свой', disabled: true, onchange } });
		await fireEvent.click(screen.getByText('Свой'));
		expect(screen.getByRole<HTMLInputElement>('checkbox', { name: 'Свой' }).checked).toBe(false);
		expect(onchange).not.toHaveBeenCalled();
	});
});
