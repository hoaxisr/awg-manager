import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import LoadError from './LoadError.svelte';

describe('LoadError', () => {
	it('причина словами, ответ сервера — под «Подробности», «Повторить» зовёт onretry', async () => {
		const onretry = vi.fn();
		render(LoadError, { props: { title: 'Не удалось загрузить туннели', error: 'tunnels 500', onretry } });
		expect(screen.getByText('Не удалось загрузить туннели: роутер вернул ошибку')).toBeTruthy();
		expect(screen.getByText('Подробности').closest('details')!.textContent).toContain('tunnels 500');
		const button = screen.getByRole('button', { name: 'Повторить' });
		expect(button.classList).toContain('size-md');
		await fireEvent.click(button);
		expect(onretry).toHaveBeenCalledOnce();
	});

	it('пока повтор идёт, кнопка занята; закончился — снова доступна', async () => {
		let done!: () => void;
		const onretry = vi.fn(() => new Promise<void>((r) => (done = r)));
		render(LoadError, { props: { title: 'Не удалось', error: 'x', onretry } });
		const button = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Повторить' });
		await fireEvent.click(button());
		expect(button().disabled).toBe(true);
		// Не fireEvent: он доставляет click и выключенной кнопке, браузер — нет.
		button().click();
		expect(onretry).toHaveBeenCalledOnce();
		done();
		await waitFor(() => expect(button().disabled).toBe(false));
	});
});
