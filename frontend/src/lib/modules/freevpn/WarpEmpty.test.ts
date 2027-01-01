import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { m } from '$lib/i18n';
import type { FreeVpnState } from './state.svelte';
import WarpEmpty from './WarpEmpty.svelte';
import { WarpWindows } from './warpWindows.svelte';

const st = { data: { account: null } } as unknown as FreeVpnState;
const base = { st, windows: new WarpWindows(st) };

const button = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Получить WARP' });

/** Как в браузере: недоступная кнопка нажатие не получает (`fireEvent` доставил бы). */
async function press(b: HTMLButtonElement) {
	b.click();
	await tick();
}

afterEach(cleanup);

describe('WarpEmpty', () => {
	it('get button has the size of the router', () => {
		render(WarpEmpty, { props: { ...base, skip: [], locale: 'ru', blocked: '', busy: false, onget: vi.fn() } });
		expect([...button().classList].filter((c) => c.startsWith('size-'))).toEqual(['size-md']);
	});

	it('get button is disabled while the request is in flight', async () => {
		const onget = vi.fn(() => void rerender({ busy: true }));
		const { rerender } = render(WarpEmpty, { props: { ...base, skip: [], locale: 'ru', blocked: '', busy: false, onget } });
		await press(button());
		await press(button());
		expect(onget).toHaveBeenCalledTimes(1);
		await rerender({ busy: false });
		await press(button());
		expect(onget).toHaveBeenCalledTimes(2);
	});

	it('empty state names the skipped cities without codes, and the blocker', async () => {
		const onget = vi.fn();
		const { container, rerender } = render(WarpEmpty, {
			props: { ...base, skip: ['DME', 'LED'], locale: 'ru', blocked: '', busy: false, onget },
		});
		expect(container.textContent).toContain('кроме этих городов: Москва, Петербург.');
		expect(container.textContent).toContain(m.m_freevpn_get_hint());

		// Город одного кода неизвестен — коды у всех.
		await rerender({ skip: ['DME', 'XXX'] });
		expect(container.textContent).toContain('кроме этих: Москва (DME), XXX.');

		await rerender({ skip: [], blocked: 'Поиск серверов сейчас недоступен.' });
		expect(container.textContent).toContain('через ближайший доступный сервер.');
		expect(container.textContent).not.toContain('кроме');
		expect(container.textContent).toContain('Поиск серверов сейчас недоступен.');
		await press(button());
		expect(onget).not.toHaveBeenCalled();
	});
});
