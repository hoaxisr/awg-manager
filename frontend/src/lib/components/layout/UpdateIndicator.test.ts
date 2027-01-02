// Подписи об обновлении: значок в шапке и строка у версии на «Обзоре».
import { render, screen } from '@testing-library/svelte';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { CoreUpdate } from '$lib/api/coreUpdate';

const api = vi.hoisted(() => ({ getUpdate: vi.fn() }));
vi.mock('$lib/api/coreUpdate', () => api);
const core = vi.hoisted(() => ({ getCatalog: vi.fn() }));
vi.mock('$lib/api/coreModules', () => core);

import UpdateNote from '$lib/components/overview/UpdateNote.svelte';
import { coreUpdate } from '$lib/stores/coreUpdate';
import { catalog as catalogStore } from '$lib/stores/moduleCatalog';
import { catalog, entry } from '$lib/components/updates/fixtures.test-helper';
import UpdateIndicator from './UpdateIndicator.svelte';

function set(patch: Partial<CoreUpdate>) {
	const data: CoreUpdate = { current: '3.0.0', channel: 'stable', via: null, checking: false, ...patch };
	api.getUpdate.mockResolvedValue(data);
	coreUpdate.applyMutationResponse(data);
}

/** Сколько компонентов обновится; ещё один — нет. */
function components(count: number) {
	const data = catalog({ modules: [entry('same'), ...Array.from({ length: count }, (_, i) => entry(`c${i}`, { update: true }))] });
	core.getCatalog.mockResolvedValue(data);
	catalogStore.applyMutationResponse(data);
}

const latest = { version: '3.0.1', size: 1 };

beforeEach(() => {
	vi.resetAllMocks();
	components(0);
});

describe('значок в шапке', () => {
	it('есть обновление — ссылка на страницу', () => {
		set({ latest });
		render(UpdateIndicator);
		expect(screen.getByRole('link', { name: 'Вышло обновление 3.0.1' }).getAttribute('href')).toBe('/updates');
	});

	it.each([
		['компоненты', {}, 2, 'Доступно обновлений: 2'],
		['компоненты и AWG Manager', { latest }, 2, 'Доступно обновлений: 3'],
	])('считает и %s', (_, patch, count, name) => {
		set(patch);
		components(count);
		render(UpdateIndicator);
		expect(screen.getByRole('link', { name }).getAttribute('href')).toBe('/updates');
	});

	it.each([{ checkedAt: 1 }, { checkedAt: 1, absent: true as const }, {}])('иначе значка нет: %o', (patch) => {
		set(patch);
		render(UpdateIndicator);
		expect(screen.queryByRole('link')).toBeNull();
	});
});

describe('подпись на «Обзоре»', () => {
	it('есть обновление — ссылка', () => {
		set({ latest, checkedAt: 1 });
		render(UpdateNote);
		expect(screen.getByRole('link', { name: 'Есть обновление' }).getAttribute('href')).toBe('/updates');
	});

	it('проверено и ничего нового', () => {
		set({ checkedAt: 1 });
		render(UpdateNote);
		expect(screen.getByText('Обновлений нет')).toBeTruthy();
		expect(screen.queryByRole('link')).toBeNull();
	});

	it.each([{}, { checkedAt: 1, absent: true as const }, { checkedAt: 1, checkError: { code: 'bad_index' as const, message: 'x' } }])(
		'итога нет — пусто: %o',
		(patch) => {
			set(patch);
			const { container } = render(UpdateNote);
			expect(container.textContent).toBe('');
		},
	);
});
