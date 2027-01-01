import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import AutoswapEditor from './AutoswapEditor.svelte';
import { auto, check, down } from './rows.test-helper';

function show(over = {}) {
	const on = { onsave: vi.fn(), onclose: vi.fn() };
	return { ...on, ...render(AutoswapEditor, { props: { vpn: 'WARP', auto: auto(), check: check(), locale: 'ru', saving: false, ...on, ...over } }) };
}
const toggle = () => screen.getByRole<HTMLInputElement>('checkbox');
const press = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
const field = (name: string) => screen.getByRole('button', { name });
async function pick(name: string, option: string) {
	await fireEvent.click(field(name));
	await fireEvent.click(screen.getByRole('option', { name: option }));
}

afterEach(cleanup);

describe('AutoswapEditor', () => {
	it('settings window sends only changed fields', async () => {
		const { onsave } = show();
		await pick('Проверять', 'каждую минуту');
		await press(m.common_save());
		expect(onsave.mock.calls).toEqual([[{ check: { intervalSec: 60 } }]]);
		await pick('Менять после', '4 неудач подряд');
		await fireEvent.click(toggle());
		await press(m.common_save());
		expect(onsave.mock.calls[1]).toEqual([{ enabled: false, check: { intervalSec: 60, failThreshold: 4 } }]);
	});

	it('ProtonVPN has its own rules', async () => {
		const { container, rerender } = show();
		expect(container.ownerDocument.body.textContent).toContain('Cloudflare');
		await rerender({ vpn: 'ProtonVPN', check: check({ settings: { excludeColos: [] } }) });
		const text = document.body.textContent;
		expect(text).toContain('другой сервер ProtonVPN');
		expect(text).toContain('не больше трёх серверов');
		expect(text).not.toMatch(/WARP|Cloudflare|при задержке/);
	});

	it('saving without changes just closes', async () => {
		const { onsave, onclose } = show();
		await press(m.common_save());
		expect(onsave).not.toHaveBeenCalled();
		expect(onclose).toHaveBeenCalledTimes(1);
	});

	it('events during the edit do not overwrite it', async () => {
		const { onsave, rerender } = show();
		await pick('Менять после', '5 неудач подряд');
		await rerender({ check: down({ settings: { intervalSec: 120, failThreshold: 2 } }), auto: auto({ phase: 'running' }) });
		expect(field('Менять после').textContent).toContain('5 неудач подряд');
		await press(m.common_save());
		expect(onsave.mock.calls).toEqual([[{ check: { failThreshold: 5 } }]]);
	});

	it('shows a value that is not among the ready ones', () => {
		show({ check: check({ settings: { intervalSec: 90, failThreshold: 7 } }) });
		expect(field('Проверять').textContent).toContain('каждые 90 секунд');
		expect(field('Менять после').textContent).toContain('7 неудач подряд');
	});

	it('saving with the swap on turns the check on too', async () => {
		const off = check({ state: 'off', last: undefined, settings: { enabled: false } });
		const { onsave, onclose } = show({ check: off });
		expect(document.body.textContent).toContain('Проверка этого подключения выключена.');
		expect(document.body.textContent).toContain('Если сохранить, проверка включится.');
		// Ничего не правили: закрыть можно без вопроса, а сохранить есть что.
		await press(m.common_cancel());
		expect(onclose).toHaveBeenCalledTimes(1);
		await press(m.common_save());
		expect(onsave.mock.calls).toEqual([[{ check: { enabled: true } }]]);
		cleanup();

		const both = show({ check: off, auto: auto({ enabled: false }) });
		await fireEvent.click(toggle());
		await press(m.common_save());
		expect(both.onsave.mock.calls).toEqual([[{ enabled: true, check: { enabled: true } }]]);
	});

	it('with the swap off the check is left as it is', async () => {
		const off = check({ state: 'off', last: undefined, settings: { enabled: false } });
		const { onsave } = show({ check: off, auto: auto({ enabled: false }) });
		expect(document.body.textContent).toContain('Проверка этого подключения выключена.');
		expect(document.body.textContent).not.toContain('проверка включится');
		await pick('Проверять', 'каждую минуту');
		await press(m.common_save());
		expect(onsave.mock.calls).toEqual([[{ check: { intervalSec: 60 } }]]);
		cleanup();
		const checked = show();
		expect(document.body.textContent).not.toContain('выключена');
		await fireEvent.click(toggle());
		await press(m.common_save());
		// Выключить автосмену — не выключить проверку.
		expect(checked.onsave.mock.calls).toEqual([[{ enabled: false }]]);
	});

	it('the switch is of the swap, not of the check', () => {
		show({ auto: auto({ enabled: false }) });
		expect(toggle().checked).toBe(false);
	});

	it('names the three reasons and the skipped cities', () => {
		show();
		expect([...document.querySelectorAll('li')].map((li) => li.textContent)).toEqual([
			'Сервер не отвечает',
			'Сервер переехал в город, который вы пропускаете: Москва, Петербург',
			'Сервер отвечает, но WARP на нём не работает',
		]);
		cleanup();
		show({ check: check({ settings: { excludeColos: [] } }) });
		expect(document.querySelectorAll('li')).toHaveLength(2);
	});

	it('the latency limit is chosen, kept and lifted', async () => {
		const reasons = () => [...document.querySelectorAll('li')].map((li) => li.textContent);
		const limit = 'Менять при задержке';
		const first = show({ check: check({ last: { at: 1, ok: true, latencyMs: 62 } }) });
		expect(field(limit).textContent).toContain('Не менять');
		expect(document.body.textContent).toContain('Сейчас задержка 62 мс.');
		expect(reasons()).toHaveLength(3);
		await pick(limit, 'Больше 150 мс');
		expect(reasons().at(-1)).toBe('Задержка больше 150 мс, и нашёлся сервер быстрее');
		await press(m.common_save());
		expect(first.onsave.mock.calls).toEqual([[{ check: { maxLatencyMs: 150 } }]]);
		cleanup();

		const own = show({ check: check({ last: undefined, settings: { maxLatencyMs: 170 } }) });
		expect(field(limit).textContent).toContain('Больше 170 мс');
		expect(document.body.textContent).not.toContain('Сейчас задержка');
		await press(m.common_save());
		expect(own.onsave).not.toHaveBeenCalled();
		await pick(limit, 'Не менять');
		await press(m.common_save());
		expect(own.onsave.mock.calls).toEqual([[{ check: { maxLatencyMs: null } }]]);
		// Правка не сохранена: закрытие о ней спросит.
		await press(m.common_cancel());
		expect(own.onclose).toHaveBeenCalledTimes(1);
	});

	it('says that the key may change too', () => {
		show();
		expect(document.body.textContent).toContain('Если Cloudflare перестал принимать ключ подключения, роутер получит новый.');
	});

	it('asks before dropping unsaved changes', async () => {
		const { onclose } = show();
		await fireEvent.click(toggle());
		await press(m.common_cancel());
		expect(onclose).not.toHaveBeenCalled();
		await press(m.editor_discard_confirm());
		expect(onclose).toHaveBeenCalledTimes(1);
	});
});
