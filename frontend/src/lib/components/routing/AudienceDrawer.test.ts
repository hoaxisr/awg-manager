import '$lib/test-utils/dom';
import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import type { Audience } from '$lib/utils/audience';
import AudienceDrawer from './AudienceDrawer.svelte';

const PHONE = 'mac:aa:bb:cc:00:00:01';
const TV = 'mac:aa:bb:cc:00:00:02';
const devices = [
	{ key: 'aa:bb:cc:00:00:01', name: 'iPhone', address: '192.168.1.34', online: true },
	{ key: 'aa:bb:cc:00:00:02', name: 'Телевизор', address: '192.168.1.51', online: false },
];
const policies = [
	{ name: 'Policy0', title: 'VPN', count: 2 },
	{ name: 'Policy1', title: 'Гости', count: 5 },
];

function show(value: Audience, changes: Record<string, unknown> = {}) {
	const calls = { onsave: vi.fn(), onclose: vi.fn() };
	return { ...calls, ...render(AudienceDrawer, { props: { open: true, value, devices, policies, ...calls, ...changes } }) };
}
const press = (name: string) => fireEvent.click(screen.getByRole('button', { name }));
const tickBox = (name: string) => fireEvent.click(screen.getByRole('checkbox', { name }));
const boxes = () => screen.queryAllByRole<HTMLInputElement>('checkbox').map((x) => [document.getElementById(x.getAttribute('aria-labelledby')!)!.textContent, x.checked]);
const address = () => screen.getByLabelText<HTMLInputElement>('Адрес, подсеть или MAC');
const type = (value: string) => fireEvent.input(address(), { target: { value } });

afterEach(cleanup);

describe('audience drawer', () => {
	it('what is chosen survives a change of the mode; everyone has nothing to choose', async () => {
		const { onsave } = show({ mode: 'except', entries: [TV] });
		await tickBox('iPhone');
		await press('Все');
		expect(boxes()).toEqual([]);
		await press('Только эти');
		expect(boxes()).toEqual([['iPhone', true], ['Телевизор', true]]);
		await press('Готово');
		await press('Все');
		await press('Готово');
		expect(onsave.mock.calls).toEqual([[{ mode: 'only', entries: [TV, PHONE] }], [{ mode: 'all', entries: [] }]]);
	});

	it('a device that is offline is here and says so', () => {
		show({ mode: 'only', entries: [TV] });
		expect(screen.getByRole('checkbox', { name: 'iPhone' })).toHaveAccessibleDescription('192.168.1.34');
		expect(screen.getByRole('checkbox', { name: 'Телевизор' })).toHaveAccessibleDescription('Не в сети');
		expect([...document.querySelectorAll('li .dot')].map((d) => /variant-(\w+)/.exec(d.className)![1])).toEqual(['success', 'muted']);
	});

	it('the search narrows the list and drops nothing', async () => {
		const { onsave } = show({ mode: 'only', entries: [TV] });
		await fireEvent.input(screen.getByRole('searchbox', { name: 'Имя, адрес или MAC' }), { target: { value: 'iph' } });
		expect(boxes()).toEqual([['iPhone', false]]);
		await tickBox('iPhone');
		await press('Готово');
		expect(onsave.mock.calls).toEqual([[{ mode: 'only', entries: [TV, PHONE] }]]);
	});

	it('an address by hand: a wrong one is told and not taken', async () => {
		const scrolled = vi.fn();
		Element.prototype.scrollIntoView = scrolled;
		const { onsave } = show({ mode: 'only', entries: [TV] });
		await press('Добавить адрес вручную');
		await type('192.168.1');
		expect(address()).not.toBeInvalid();
		await fireEvent.submit(address().closest('form')!);
		expect(address()).toHaveAccessibleDescription(/^Проверьте адрес/);
		await tick();
		expect(scrolled.mock.contexts).toEqual([address().closest('form')]);
		expect(screen.getByRole('button', { name: 'Готово' })).toBeDisabled();
		await type('192.168.1.0/24');
		await fireEvent.submit(address().closest('form')!);
		expect([address().value, boxes().at(-1)]).toEqual(['', ['192.168.1.0/24', true]]);
		// Дописанный, но не добавленный кнопкой не теряется.
		await type('AA-BB-CC-00-00-01');
		await press('Готово');
		expect(onsave.mock.calls).toEqual([[{ mode: 'only', entries: [TV, '192.168.1.0/24', PHONE] }]]);
	});

	it('an entry without a device is shown and can be put back after it is taken off', async () => {
		const { onsave } = show({ mode: 'except', entries: ['192.168.1.9'] });
		await tickBox('192.168.1.9');
		expect(boxes().at(-1)).toEqual(['192.168.1.9', false]);
		await press('Готово');
		// «Все, кроме» никого — это все.
		expect(onsave.mock.calls).toEqual([[{ mode: 'all', entries: [] }]]);
	});

	it('policies open from the link, and at once when one is chosen', async () => {
		const { onsave } = show({ mode: 'only', entries: [] });
		expect(screen.getByRole('button', { name: 'Готово' })).toBeDisabled();
		expect(screen.getByText('Отметьте хотя бы одно устройство.')).toBeInTheDocument();
		await press('Выбрать по политике доступа');
		await tick();
		expect(screen.getByRole('checkbox', { name: 'VPN' })).toHaveFocus();
		expect(screen.getByRole('checkbox', { name: 'Гости' })).toHaveAccessibleDescription('5 устройств');
		await tickBox('Гости');
		await press('Готово');
		expect(onsave.mock.calls).toEqual([[{ mode: 'only', entries: ['policy:Policy1'] }]]);
		cleanup();

		// Записана видимым именем — это та же политика.
		show({ mode: 'only', entries: ['policy:VPN'] });
		expect(boxes().slice(-2)).toEqual([['VPN', true], ['Гости', false]]);
		await tickBox('VPN');
		expect(boxes().slice(-2)).toEqual([['VPN', false], ['Гости', false]]);
	});

	it('data read again under the open drawer keeps the choice; the next opening starts afresh', async () => {
		const { rerender, onsave } = show({ mode: 'only', entries: [TV] });
		await tickBox('iPhone');
		await rerender({ value: { mode: 'only', entries: [TV] }, devices: [...devices] });
		expect(boxes()).toEqual([['iPhone', true], ['Телевизор', true]]);
		await rerender({ open: false });
		expect(screen.queryByRole('dialog')).toBeNull();
		await rerender({ open: true });
		expect(boxes()).toEqual([['iPhone', false], ['Телевизор', true]]);
		expect(onsave).not.toHaveBeenCalled();
	});

	it('a choice not taken yet is asked about before closing', async () => {
		const { onclose } = show({ mode: 'only', entries: [TV] });
		await tickBox('iPhone');
		await press('Закрыть');
		expect(onclose).not.toHaveBeenCalled();
		await tickBox('iPhone');
		await press('Остаться');
		await press('Закрыть');
		expect(onclose).toHaveBeenCalledTimes(1);
	});
});
