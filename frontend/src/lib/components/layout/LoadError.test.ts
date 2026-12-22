import { describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen } from '@testing-library/svelte';
import LoadError from './LoadError.svelte';

describe('LoadError', () => {
	it('причина словами, ответ сервера — под «Подробности», «Повторить» зовёт onretry', async () => {
		const onretry = vi.fn();
		render(LoadError, { props: { title: 'Не удалось загрузить туннели', error: 'tunnels 500', onretry } });
		expect(screen.getByText('Не удалось загрузить туннели: роутер вернул ошибку')).toBeTruthy();
		expect(screen.getByText('Подробности').closest('details')!.textContent).toContain('tunnels 500');
		await fireEvent.click(screen.getByRole('button', { name: 'Повторить' }));
		expect(onretry).toHaveBeenCalledOnce();
	});
});
