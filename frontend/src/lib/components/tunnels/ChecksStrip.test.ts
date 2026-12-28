import { afterEach, describe, expect, it } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import ChecksStrip from './ChecksStrip.svelte';
import { entry } from '$lib/utils/checks.test-helper';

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
		expect(plain(container.querySelector('.caption')?.textContent)).toBe('Последние проверки 67 % удачных · в среднем 50 мс');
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

	const pointer = (el: Element, type: string, pointerType: string) => fireEvent(el, new PointerEvent(type, { pointerType }));

	it('a touch shows the touched check, also the second one', async () => {
		const { container } = show();
		const strip = screen.getByRole('slider');
		const [first, second] = container.querySelectorAll('i.ok, i.fail');
		const caption = () => container.querySelector('.caption')?.textContent;
		// Порядок браузера: палец оторвали — и только потом фокус.
		await pointer(first, 'pointerenter', 'touch');
		await pointer(strip, 'pointerleave', 'touch');
		await fireEvent.focus(strip);
		expect(caption()).toContain('40 мс, Хельсинки');
		expect(first.classList).toContain('picked');
		await pointer(second, 'pointerenter', 'touch');
		await pointer(strip, 'pointerleave', 'touch');
		expect(caption()).toContain('нет ответа');
		expect(second.classList).toContain('picked');
		await fireEvent.blur(strip);
		expect(caption()).toContain('в среднем');
	});

	it('a scroll that began on the strip picks nothing', async () => {
		const { container } = show();
		const bar = container.querySelector('i.fail')!;
		await pointer(bar, 'pointerenter', 'touch');
		// Браузер забрал касание под прокрутку; фокуса не будет.
		await fireEvent(bar, new PointerEvent('pointercancel', { pointerType: 'touch', bubbles: true }));
		await pointer(screen.getByRole('slider'), 'pointerleave', 'touch');
		expect(container.querySelector('.caption')?.textContent).toContain('в среднем');
		expect(container.querySelector('i.picked')).toBeNull();
	});

	it('the mouse shows the check under it and nothing after it left', async () => {
		const { container } = show();
		await pointer(container.querySelector('i.fail')!, 'pointerenter', 'mouse');
		expect(container.querySelector('.caption')?.textContent).toContain('нет ответа');
		await pointer(screen.getByRole('slider'), 'pointerleave', 'mouse');
		expect(container.querySelector('.caption')?.textContent).toContain('в среднем');
	});

	it('marks the bar of a new server', () => {
		const { container } = show();
		const marked = container.querySelectorAll('.bars > i.changed');
		expect(marked).toHaveLength(1);
		expect(marked[0]).toBe(container.querySelector('.bars > i:last-of-type'));
	});

	it('in the table is one picture with a text', () => {
		show({ compact: true });
		expect(plain(screen.getByRole('img').getAttribute('aria-label'))).toContain('Удачных проверок: 67 %.');
		// Мышью — то же и по каждой проверке.
		expect(screen.getByRole('img').title).toBe(screen.getByRole('img').getAttribute('aria-label'));
		expect([...document.querySelectorAll<HTMLElement>('i[title]')].map((i) => i.title.replace(/^.*? — /, ''))).toEqual([
			'40 мс, Хельсинки',
			'нет ответа',
			'60 мс, Хельсинки, сменили сервер',
		]);
		expect(screen.queryByRole('slider')).toBeNull();
	});
});
