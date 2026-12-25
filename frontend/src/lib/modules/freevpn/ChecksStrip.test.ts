import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import ChecksStrip from './ChecksStrip.svelte';
import { entry } from './rows.test-helper';

const entries = [entry(1), entry(2, { ok: false, latencyMs: undefined, colo: undefined, cause: 'no_link' }), entry(3, { latencyMs: 60, serverChanged: true })];
const show = (over = {}) => render(ChecksStrip, { props: { entries, locale: 'ru', ...over } });
const plain = (s: string | null | undefined) => s?.replace(/\s+/g, ' ').trim();

afterEach(cleanup);

describe('ChecksStrip', () => {
	it('is not drawn without checks', () => {
		const { container } = show({ entries: [] });
		expect(container.textContent).toBe('');
	});

	it('draws 20 places and tells the summary to a screen reader', () => {
		const { container } = show();
		expect(container.querySelectorAll('.bars > i')).toHaveLength(20);
		expect(plain(container.querySelector('.caption')?.textContent)).toBe('Последние проверки 67 % · в среднем 50 мс');
		const strip = screen.getByRole('slider', { name: 'Последние проверки' });
		const summary = document.getElementById(strip.getAttribute('aria-describedby')!);
		expect(plain(summary?.textContent)).toBe('Удачных проверок: 67 %. Задержка от 40 до 60 мс, в среднем 50 мс. Города: Хельсинки.');
	});

	it('is read by arrow keys, one check at a time', async () => {
		const { container } = show();
		const strip = screen.getByRole('slider');
		strip.focus();
		await fireEvent.focus(strip);
		const said = () => strip.getAttribute('aria-valuetext');
		expect(said()).toContain('60 мс, Хельсинки, сменили сервер');
		await fireEvent.keyDown(strip, { key: 'ArrowLeft' });
		expect(said()).toContain('нет ответа');
		// То же — глазами: подпись над лентой.
		expect(container.querySelector('.caption')?.textContent).toContain('нет ответа');
		await fireEvent.keyDown(strip, { key: 'Home' });
		await fireEvent.keyDown(strip, { key: 'ArrowLeft' });
		expect([strip.getAttribute('aria-valuenow'), said()]).toEqual(['1', expect.stringContaining('40 мс')]);
		await fireEvent.blur(strip);
		expect(plain(container.querySelector('.caption')?.textContent)).toContain('в среднем');
	});

	it('in the table is one picture with a text', () => {
		show({ compact: true });
		expect(plain(screen.getByRole('img').getAttribute('aria-label'))).toContain('Удачных проверок: 67 %.');
		expect(screen.queryByRole('slider')).toBeNull();
	});
});
