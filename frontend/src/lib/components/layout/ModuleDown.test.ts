import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { m } from '$lib/i18n';
import ModuleDown from './ModuleDown.svelte';

const title = 'Маршрутизация';
const plate = () => screen.getByRole('alert').textContent;
const button = () => screen.getByRole<HTMLButtonElement>('button', { name: m.module_down_retry() });

afterEach(cleanup);

describe('ModuleDown', () => {
	it('ModuleDown names the state and calls back on retry', async () => {
		const onretry = vi.fn();
		const { rerender } = render(ModuleDown, { props: { kind: 'absent', title, onretry } });
		expect(plate()).toContain('Компонент «Маршрутизация» не установлен');

		const texts: string[] = [];
		for (const state of ['stopped', 'starting', 'waiting', 'failed', 'outdated', 'running']) {
			await rerender({ kind: 'stopped', state });
			texts.push(plate() ?? '');
			// Код ядра — не слова для человека.
			expect(plate()).not.toContain(state);
			expect(plate()).toContain(title);
		}
		expect(texts[0]).toContain('не запущен');
		expect(new Set(texts).size).toBe(texts.length);

		await fireEvent.click(button());
		expect(onretry).toHaveBeenCalledTimes(1);
	});

	it('a state the panel does not know still says that the component is down', () => {
		render(ModuleDown, { props: { kind: 'stopped', title, state: 'frobnicated', onretry: vi.fn() } });
		expect(plate()).toContain(m.module_down_stopped({ title }));
		expect(plate()).not.toContain('frobnicated');
	});

	it('the button stays busy until the request ends', async () => {
		let end!: () => void;
		const onretry = vi.fn(() => new Promise<void>((resolve) => (end = resolve)));
		render(ModuleDown, { props: { kind: 'stopped', title, onretry } });
		await fireEvent.click(button());
		expect(button().disabled).toBe(true);
		end();
		await vi.waitFor(async () => {
			await tick();
			expect(button().disabled).toBe(false);
		});
	});
});
