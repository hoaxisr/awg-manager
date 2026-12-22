import { describe, expect, it } from 'vitest';
import { render, screen } from '@testing-library/svelte';
import { ApiNetworkError } from '$lib/api/clientCore';
import SaveError from './SaveError.svelte';

describe('SaveError', () => {
	it('ошибки нет — ничего не показывает', () => {
		render(SaveError, { props: { error: null } });
		expect(screen.queryByRole('alert')).toBeNull();
	});

	it('внутренний текст — под «Подробности», причина словами', () => {
		render(SaveError, { props: { error: new Error('ndms: exit 1') } });
		expect(screen.getByText('Не сохранено: роутер вернул ошибку')).toBeTruthy();
		expect(screen.getByText('ndms: exit 1').tagName).toBe('DETAILS');
	});

	it('ответа не было — так и сказано; свой заголовок и дополнение', () => {
		render(SaveError, { props: { error: new ApiNetworkError(), title: 'Сохранено не всё', note: 'Имя уже сменилось.' } });
		expect(screen.getByRole('alert').textContent).toContain('Сохранено не всё: панель не отвечает');
		expect(screen.getByText('Имя уже сменилось.')).toBeTruthy();
		expect(screen.queryByText('Подробности')).toBeNull();
	});
});
