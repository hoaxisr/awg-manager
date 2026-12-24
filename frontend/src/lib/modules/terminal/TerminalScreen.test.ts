// Экран на настоящем xterm: то, что от xterm зависит, подменой не проверить.
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render } from '@testing-library/svelte';

// xterm при загрузке пробует холст, а экран — шрифты и размеры; у jsdom их нет.
vi.hoisted(() => {
	HTMLCanvasElement.prototype.getContext = () => null;
	const off = { matches: false, addEventListener() {}, removeEventListener() {} };
	// xterm подписывается по-старому.
	vi.stubGlobal('matchMedia', () => ({ ...off, addListener() {}, removeListener() {} }));
	vi.stubGlobal(
		'ResizeObserver',
		class {
			observe() {}
			disconnect() {}
		},
	);
	Object.defineProperty(document, 'fonts', { configurable: true, value: { load: async () => [] } });
});

import TerminalScreen from './TerminalScreen.svelte';

const ondata = vi.fn();

function mount(connected: boolean) {
	const r = render(TerminalScreen, { props: { fontSize: 14, connected, ondata, onresize: () => {} } });
	return { ...r, input: r.container.querySelector('textarea')! };
}
/** `false` — xterm забрал клавишу себе, фокус она не двинет. */
const tab = (el: Element, shiftKey: boolean) => fireEvent.keyDown(el, { key: 'Tab', keyCode: 9, shiftKey });

beforeEach(() => ondata.mockReset());
afterEach(cleanup);

it('tab_leaves_screen_only_without_connection', async () => {
	const { input, rerender } = mount(true);
	expect(await tab(input, false)).toBe(false);
	expect(await tab(input, true)).toBe(false);
	expect(ondata.mock.calls).toEqual([['\t'], ['\x1b[Z']]);

	ondata.mockClear();
	await rerender({ connected: false });
	expect(await tab(input, false)).toBe(true);
	expect(await tab(input, true)).toBe(true);
	expect(ondata).not.toHaveBeenCalled();
	// Остальные клавиши — экрану: ими его прокручивают.
	expect(await fireEvent.keyDown(input, { key: 'Enter', keyCode: 13 })).toBe(false);
});

it('has_text_sees_what_is_written', async () => {
	const { component } = mount(true);
	expect(component.hasText()).toBe(false);
	await new Promise<void>((done) => component.write('\r\n  \x1b[31m\r\n', done));
	expect(component.hasText()).toBe(false);
	await new Promise<void>((done) => component.write('login:', done));
	expect(component.hasText()).toBe(true);
});
