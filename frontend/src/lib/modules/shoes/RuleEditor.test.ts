import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import type { CoreTunnel, Rule } from './api';
import { model, proxy, rule } from './fixtures.test-helper';
import { withProxies } from './targets';

vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/engine/shoes?rule=0') }) };
});

import RuleEditor from './RuleEditor.svelte';

const TUNNELS: CoreTunnel[] = [{ id: 't-1', name: 'Хельсинки', enabled: true, state: 'running' }];
const M = model({
	ruleSets: [
		{ tag: 'tg', title: 'Telegram', url: 'https://e.example/tg.srs', format: 'srs', updateInterval: null, via: null },
		{ tag: 'ads', title: 'Реклама', url: 'https://e.example/ads.srs', format: 'srs', updateInterval: null, via: null },
	],
});
const R = rule({ domainSuffixes: ['a.example'], ruleSets: ['tg'], target: { tunnel: 't-1' } });

function show(r: Rule | null = R, changes: Record<string, unknown> = {}) {
	const ondone = vi.fn();
	const props = { rule: r, model: M, state: null, tunnels: TUNNELS, ondone, oncancel: vi.fn(), ondelete: vi.fn(), onaddlist: vi.fn(), ...changes };
	return { ondone, ...render(RuleEditor, { props }) };
}
const field = (name: string) => screen.getByLabelText<HTMLTextAreaElement>(name);
const type = (name: string, value: string) => fireEvent.input(field(name), { target: { value } });
const done = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Готово' });
const EXACT = 'Только эти имена, без поддоменов';

afterEach(cleanup);

describe('shoes rule editor', () => {
	it('done returns the rule with untouched hidden fields', async () => {
		const own = { ...R, sources: ['192.168.1.5'], domains: ['Exact.Example'], domainSuffixes: ['.Odd.example'], future: 7 };
		const { ondone } = show(own);
		expect(screen.getByText(/условие по устройству/)).toBeInTheDocument();
		await type('Адреса и подсети', '192.0.2.0/24');
		await fireEvent.click(screen.getByLabelText('Реклама'));
		await fireEvent.click(done());
		expect(ondone.mock.calls).toEqual([[{ ...own, ipCidrs: ['192.0.2.0/24'], ruleSets: ['tg', 'ads'] }]]);
	});

	// Мутация: выбранного прокси нет среди вариантов → красный.
	it('a rule that goes through a proxy says so and keeps it', async () => {
		const own = { ...R, target: { proxy: 'p1' } };
		const { ondone } = show(own, { tunnels: withProxies([], [proxy({ title: 'Дальний' })]) });
		expect(screen.getByLabelText('Направление')).toHaveTextContent('Дальний');
		await fireEvent.click(done());
		expect(ondone.mock.calls).toEqual([[own]]);
	});

	it('a list added from here is ticked at once', async () => {
		const onaddlist = vi.fn();
		const { ondone, rerender } = show(R, { onaddlist });
		await fireEvent.click(screen.getByRole('button', { name: 'Добавить по ссылке' }));
		await rerender({ model: { ...M, ruleSets: [...M.ruleSets, { ...M.ruleSets[0], tag: 'new', title: 'Новый' }] } });
		expect(onaddlist.mock.calls[0][0]).toBe('list');
		onaddlist.mock.calls[0][1](['new']);
		await tick();
		expect(screen.getByLabelText('Новый')).toBeChecked();
		await fireEvent.click(done());
		expect(ondone.mock.calls[0][0].ruleSets).toEqual(['tg', 'new']);
	});

	it('the exact-names field exists only for a rule that has them', async () => {
		show();
		expect(screen.queryByLabelText(EXACT)).toBeNull();
		cleanup();
		const { ondone } = show({ ...R, domains: ['one.example'] });
		// Поле очистили — оно остаётся: на его месте вводят другое.
		await type(EXACT, '');
		expect(field(EXACT)).toBeInTheDocument();
		await fireEvent.click(done());
		expect(ondone.mock.calls[0][0]).toMatchObject({ domains: [], domainSuffixes: ['a.example'] });
	});

	it('a bad line blocks done and is named once the field is left', async () => {
		show();
		await type('Сайты', 'a.example\nно$т\n1.2.3.4');
		expect(done()).toBeDisabled();
		expect(field('Сайты')).not.toHaveAttribute('aria-invalid');
		await fireEvent.blur(field('Сайты'));
		expect(field('Сайты')).toHaveAttribute('aria-invalid', 'true');
		expect(field('Сайты')).toHaveAccessibleDescription('Строка 2: «но$т» — не имя сайта; Строка 3: «1.2.3.4» — не имя сайта');
		await type('Сайты', 'a.example');
		expect([done().disabled, field('Сайты').getAttribute('aria-invalid')]).toEqual([false, null]);

		await type('Адреса и подсети', '1.2.3.4/99');
		await fireEvent.blur(field('Адреса и подсети'));
		expect(done()).toBeDisabled();
		expect(field('Адреса и подсети')).toHaveAccessibleDescription('Строка 1: «1.2.3.4/99» — не адрес');
	});

	it('many bad lines are counted, not listed', async () => {
		show();
		await type('Сайты', ['$1', '$2', '$3', '$4', '$5'].join('\n'));
		await fireEvent.blur(field('Сайты'));
		expect(screen.getByText(/не имя сайта/).textContent).toMatch(/\$3» — не имя сайта и ещё 2$/);
	});

	it('done needs a condition and a direction; all of QUIC is a condition and says so', async () => {
		const { ondone } = show(null);
		expect(done()).toBeDisabled();
		await type('Сайты', 'a.example');
		expect(done()).toBeDisabled();
		await fireEvent.click(screen.getByLabelText('Направление'));
		await fireEvent.click(screen.getByRole('option', { name: 'Хельсинки' }));
		expect(done()).toBeEnabled();
		await type('Сайты', '');
		expect(done()).toBeDisabled();
		const quic = screen.getByLabelText('Только для QUIC (UDP, порт 443)');
		await fireEvent.click(quic);
		expect(quic).toHaveAccessibleDescription('Без сайтов и адресов правило заберёт весь QUIC');
		expect(done()).toBeEnabled();
		await fireEvent.click(done());
		expect(ondone.mock.calls).toEqual([[rule({ quic: true, target: { tunnel: 't-1' } })]]);
	});

	it('while the settings are being saved the draft takes nothing', () => {
		show(R, { busy: true });
		expect([done().disabled, screen.getByRole<HTMLButtonElement>('button', { name: 'Удалить' }).disabled]).toEqual([true, true]);
	});

	it('focus goes to the heading on open', () => {
		show();
		expect(document.activeElement).toBe(screen.getByRole('heading', { level: 1, name: 'Правило' }));
	});

	it('without tunnels it offers to create one', () => {
		show(R, { tunnels: [] });
		expect(screen.getByRole('link', { name: 'Создать туннель' })).toHaveAttribute('href', '/tunnels');
		cleanup();
		show();
		expect(screen.queryByRole('link', { name: 'Создать туннель' })).toBeNull();
	});
});
