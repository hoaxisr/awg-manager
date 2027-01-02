import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import type { CoreTunnel } from '../api';
import { model, proxy, rule, shoesState } from '../fixtures.test-helper';
import { withProxies } from '../targets';
import RuleEditor from './RuleEditor.svelte';
import { RuleDraft } from './ruleDraft.svelte';
import { M, R, TUNNELS, add, box, done, radio, sent, show, type } from './rule.test-helper';

vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/engine/shoes?rule=0') }) };
});

afterEach(cleanup);

describe('shoes rule page: where to', () => {
	const ALL = withProxies(TUNNELS, [proxy({ title: 'Дальний' })])!;
	const G = model({ groups: [{ tag: 'g', title: 'Быстрые', kind: 'selector', members: [{ tunnel: 't-1' }] }] });

	it('direct and block are tiles, then groups, tunnels and proxies; choosing is a radio', async () => {
		const { ondone } = show({ ...R, ruleSets: [] }, { model: G, tunnels: ALL });
		expect(screen.getAllByRole('radio').map((x) => document.getElementById(x.getAttribute('aria-labelledby')!)!.textContent)).toEqual([
			'Напрямую', 'Заблокировать', 'Быстрые', 'Хельсинки', 'Дальний',
		]);
		expect(screen.getAllByRole('heading', { level: 3 }).map((h) => h.textContent)).toEqual(['Группы', 'Туннели', 'Прокси']);
		expect(radio('Хельсинки')).toBeChecked();
		await fireEvent.click(radio('Дальний'));
		await fireEvent.click(done());
		expect(sent(ondone)[0].target).toEqual({ proxy: 'p1' });
		cleanup();
		show(R, { tunnels: TUNNELS });
		expect(screen.queryByRole('heading', { name: 'Прокси' })).toBeNull();
	});

	// Мутация: не добавлять выбранный удалённый в варианты → красный.
	it('a deleted or off direction stays, chosen, with a note', () => {
		show({ ...R, target: { proxy: 'p9' } }, { tunnels: ALL });
		expect(radio('Прокси')).toBeChecked();
		expect(radio('Прокси')).toHaveAccessibleDescription('прокси удалён');
		expect(screen.getByText('Этот прокси удалён — выберите другое направление')).toBeInTheDocument();
		cleanup();
		show({ ...R, target: { tunnel: 'old' } });
		expect(radio('old')).toBeChecked();
		expect(radio('old')).toHaveAccessibleDescription('туннель удалён');
		cleanup();
		show({ ...R, target: { proxy: 'p2' } }, { tunnels: withProxies([], [proxy({ id: 'p2', title: 'Старый', enabled: false })]) });
		expect(radio('Старый')).toHaveAccessibleDescription('прокси выключен');
	});

	it('the delay of the engine stands at the right', () => {
		show(R, { state: shoesState(), nodes: { tunnels: [{ id: 't-1', delayMs: 61 }], proxies: [], groups: [] } });
		expect(radio('Хельсинки')).toHaveAccessibleDescription('61 мс');
	});

	// Мутация: поиск прячет выбранный / нет порога → красный.
	it('from ten choices there is a search, and it does not hide the chosen', async () => {
		const many = Array.from({ length: 8 }, (_, i): CoreTunnel => ({ id: `t-${i}`, name: `Узел ${i}`, enabled: true, state: 'running' }));
		show({ ...R, target: { tunnel: 't-3' } }, { tunnels: many });
		const search = screen.getByRole('searchbox', { name: 'Найти направление' });
		await fireEvent.input(search, { target: { value: 'узел 5' } });
		expect([radio('Узел 3').checked, screen.queryByRole('radio', { name: 'Узел 5' }) !== null, screen.queryByRole('radio', { name: 'Узел 4' })]).toEqual([true, true, null]);
		cleanup();
		show({ ...R, target: 'direct' }, { tunnels: many.slice(0, 7) });
		expect(screen.queryByRole('searchbox')).toBeNull();
	});

	it('without tunnels it offers to create one', () => {
		show(R, { tunnels: [] });
		expect(screen.getByRole('link', { name: 'Создать туннель' })).toHaveAttribute('href', '/tunnels');
		cleanup();
		show();
		expect(screen.queryByRole('link', { name: 'Создать туннель' })).toBeNull();
	});
});

describe('shoes rule page: frame', () => {
	// Мутация: тот или иной повод не назван → красный.
	it('the reason by an inactive «done» says what is missing', async () => {
		const reason = () => screen.queryByRole('status')?.textContent;
		show(null);
		expect(reason()).toBe('Выберите, что и куда направить');
		await fireEvent.click(radio('Напрямую'));
		expect(reason()).toBe('Выберите, что направить');
		await fireEvent.click(box('YouTube'));
		expect([done().disabled, reason()]).toEqual([false, undefined]);
		cleanup();
		show(rule({ domainSuffixes: ['a.example'], target: { tunnel: '' } }));
		expect(reason()).toBe('Выберите, куда направить');
	});

	it('all of QUIC is a condition and says so', async () => {
		const { ondone } = show(null);
		const quic = box('Только QUIC');
		expect(quic).toHaveAccessibleDescription('');
		await fireEvent.click(quic);
		expect(quic).toHaveAccessibleDescription('Без сайтов и адресов правило заберёт весь QUIC');
		await fireEvent.click(radio('Напрямую'));
		await fireEvent.click(done());
		expect(sent(ondone)[0]).toEqual(rule({ quic: true }));
	});

	// Мутация: не учитывать метку, плитку, поле или направление → красный.
	it('touched knows labels, tiles, the field and the direction', async () => {
		for (const change of [
			() => fireEvent.click(box('YouTube')),
			() => type('x'),
			async () => { await type('b.example'); await add(); },
			() => fireEvent.click(radio('Напрямую')),
		]) {
			let touched = false;
			render(RuleEditor, {
				props: {
					rule: null, model: M, base: M, state: null, nodes: null, tunnels: TUNNELS, ondone: vi.fn(), oncancel: vi.fn(), onaddlist: vi.fn(), onnewgroup: vi.fn(),
					get touched() { return touched; },
					set touched(v: boolean) { touched = v; },
				},
			});
			await tick();
			expect(touched).toBe(false);
			await change();
			await tick();
			expect(touched).toBe(true);
			cleanup();
		}
	});

	it('the title of a saved rule is the line of the table and follows the edit; a new one is «new»', async () => {
		show();
		expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('Мой Телеграм');
		// Мутация: значки в заголовке с шириной как в таблице → красный.
		expect(document.querySelector('.page-header .stack')).toHaveClass('fit');
		cleanup();
		show({ ...R, ruleSets: [] });
		await type('b.example');
		expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('a.example, b.example');
		expect(document.activeElement).toBe(screen.getByRole('heading', { level: 1 }));
		cleanup();
		show(null, { ondelete: undefined });
		expect(screen.getByRole('heading', { level: 1, name: 'Новое правило' })).toBeInTheDocument();
		expect(screen.queryByRole('button', { name: 'Удалить правило' })).toBeNull();
	});

	it('while the settings are being saved the draft takes nothing', () => {
		show(R, { busy: true });
		expect([done().disabled, screen.getByRole<HTMLButtonElement>('button', { name: 'Удалить правило' }).disabled]).toEqual([true, true]);
	});
});

describe('shoes rule page: the name', () => {
	const name = () => screen.getByRole<HTMLInputElement>('textbox', { name: 'Название' });

	// Мутация: не класть `title` в правило / не обрезать пробелы → красный.
	it('a typed name goes with the rule, without the spaces around it', async () => {
		const { ondone } = show();
		await fireEvent.input(name(), { target: { value: '  Кино ' } });
		await fireEvent.click(done());
		expect(sent(ondone)[0].title).toBe('Кино');
	});

	// Мутация: пустое поле оставить строкой `''` → красный.
	it('a named rule is headed by its name, over what is in it; cleared, it has no name', async () => {
		const { ondone } = show({ ...R, title: 'Кино' });
		expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('Кино');
		expect(screen.getByText('Мой Телеграм · ещё 1 условие')).toBeInTheDocument();
		await fireEvent.input(name(), { target: { value: '' } });
		await fireEvent.click(done());
		expect(sent(ondone)[0].title).toBeUndefined();
	});

	// Мутация: не сравнивать название в `touched` → красный.
	it('the name alone is a change', async () => {
		const draft = new RuleDraft(R, () => M);
		expect(draft.touched).toBe(false);
		draft.title = 'Кино';
		expect(draft.touched).toBe(true);
	});
});
