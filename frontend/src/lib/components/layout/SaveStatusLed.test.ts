import { describe, it, expect, vi } from 'vitest';
import { render } from '@testing-library/svelte';
import { flushSync } from 'svelte';

vi.mock('$lib/api/client', () => ({ api: {} }));

import SaveStatusLed from './SaveStatusLed.svelte';
import { saveStatus } from '$lib/stores/saveStatus';
import { invalidateResource } from '$lib/stores/storeRegistry';
import { locale } from '$lib/i18n';

describe('SaveStatusLed', () => {
	// Ключ `saveStatus` публикует SaveCoordinator на каждом переходе, но стор
	// регистрируется только при ИМПОРТЕ модуля. Пока индикатора не было, стор
	// не импортировал никто — registerStore не выполнялся, и событие уходило
	// в никуда (F358).
	//
	// ГЛАВНЫЙ сторож F358: стор обязан импортировать САМО ПРИЛОЖЕНИЕ, а не
	// только этот тест. Импорт из теста регистрирует стор и делает любую
	// проверку поведения холостой — проверено мутацией «убрать индикатор из
	// шапки»: она проходила зелёной.
	it('стор импортирует компонент приложения, а не только тест', async () => {
		// Тип задаётся параметром glob, а не утверждением: `as Record<string,
		// string>` eslint считает лишним (и валит проверку), а без типа
		// svelte-check видит unknown (F369).
		const files = import.meta.glob<string>('/src/lib/components/**/*.svelte', {
			query: '?raw',
			import: 'default',
			eager: true,
		});
		const importers = Object.entries(files)
			.filter(([, src]) => /from ['"][^'"]*stores\/saveStatus['"]/.test(src))
			.map(([path]) => path);
		expect(
			importers,
			'ни один компонент не импортирует stores/saveStatus — событие SaveCoordinator уйдёт в никуда (F358)',
		).not.toHaveLength(0);
	});

	// Плюс поведение: подсказка обязана дойти до стора и вызвать выборку.
	it('подсказка инвалидации доходит до стора', async () => {
		const spy = vi.fn(async () => ({
			ok: true,
			json: async () => ({ data: { state: 'idle', pendingCount: 0 } }),
		}));
		const prev = globalThis.fetch;
		globalThis.fetch = spy as never;
		const unsub = saveStatus.subscribe(() => {});
		try {
			await new Promise((r) => setTimeout(r, 0));
			spy.mockClear();
			invalidateResource('saveStatus');
			await new Promise((r) => setTimeout(r, 10));
			expect(spy).toHaveBeenCalled();
		} finally {
			unsub();
			globalThis.fetch = prev;
		}
	});

	// «Всё сохранено» — состояние покоя: постоянно горящая точка в шапке
	// сообщала бы ни о чём.
	it('в состоянии idle ничего не рисует', () => {
		saveStatus.applyMutationResponse({ state: 'idle', pendingCount: 0 });
		const { container } = render(SaveStatusLed);
		expect(container.querySelector('.save-led')).toBeNull();
	});

	it('при несохранённых правках — кнопка с окошком: что не сохранено и что делать', async () => {
		saveStatus.applyMutationResponse({ state: 'pending', pendingCount: 3 });
		const { container } = render(SaveStatusLed);
		await new Promise((r) => setTimeout(r, 0));
		const led = container.querySelector('.save-led');
		expect(led?.tagName).toBe('BUTTON');
		expect(led?.getAttribute('aria-label')).toContain('не сохранена');
		// Кнопка открывает именно это окошко.
		const info = container.querySelector(`#${led?.getAttribute('popovertarget')}`);
		expect(info?.hasAttribute('popover')).toBe(true);
		// Диктор называет окошко его же заголовком.
		expect(info?.getAttribute('role')).toBe('dialog');
		expect(info?.querySelector(`#${info.getAttribute('aria-labelledby')}`)?.textContent).toContain('не сохранена');
		expect(info?.textContent).toContain('не перезагружайте роутер');
	});

	it('исчерпанные повторы показывает как ошибку', async () => {
		saveStatus.applyMutationResponse({
			state: 'failed',
			pendingCount: 1,
			lastError: 'boom',
		});
		const { container } = render(SaveStatusLed);
		await new Promise((r) => setTimeout(r, 0));
		const info = container.querySelector('.save-led-info');
		expect(info?.textContent).toContain('пропадут');
		expect(info?.textContent).toContain('Причина: роутер вернул ошибку');
		expect(info?.querySelector('details')?.textContent).toContain('boom');
	});

	it('окошко следует за языком интерфейса', async () => {
		saveStatus.applyMutationResponse({ state: 'pending', pendingCount: 2, lastError: 'boom' });
		const { container } = render(SaveStatusLed);
		await new Promise((r) => setTimeout(r, 0));
		try {
			locale.set('en');
			flushSync();
			const led = container.querySelector('.save-led');
			expect(led?.getAttribute('aria-label')).toBe('Router configuration is not saved (2)');
			expect(container.querySelector('.save-led-info')?.textContent).toContain('Reason: boom');
		} finally {
			locale.set('ru');
			localStorage.clear();
		}
	});
});
