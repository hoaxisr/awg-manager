import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import type { CoreTunnel, Rule } from '../api';
import { model, proxy, rule, shoesState } from '../fixtures.test-helper';
import { withProxies } from '../targets';

vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/engine/shoes?rule=0') }) };
});

import RuleEditor from './RuleEditor.svelte';

const TUNNELS: CoreTunnel[] = [{ id: 't-1', name: 'Хельсинки', enabled: true, state: 'running' }];
const list = (tag: string, title: string, url = `https://e.example/${tag}.srs`) =>
	({ tag, title, url, format: 'srs' as const, updateInterval: null, via: null });
const M = model({ ruleSets: [list('tg', 'Мой Телеграм'), list('ads', 'Моя реклама')] });
const R = rule({ domainSuffixes: ['a.example'], ruleSets: ['tg'], target: { tunnel: 't-1' } });

function show(r: Rule | null = R, changes: Record<string, unknown> = {}) {
	const ondone = vi.fn();
	const props = {
		rule: r, model: M, base: M, state: null, nodes: null, tunnels: TUNNELS,
		ondone, oncancel: vi.fn(), ondelete: vi.fn(), onaddlist: vi.fn(), ...changes,
	};
	return { ondone, props, ...render(RuleEditor, { props }) };
}
const entry = () => screen.getByRole<HTMLInputElement>('textbox', { name: 'Сайт, адрес или подсеть' });
const type = (value: string) => fireEvent.input(entry(), { target: { value } });
const press = (name: string | RegExp) => fireEvent.click(screen.getByRole('button', { name }));
const add = () => press('Добавить');
const done = () => screen.getByRole<HTMLButtonElement>('button', { name: 'Готово' });
const chips = () => screen.queryAllByRole('button', { name: /^Убрать (?!список)/ }).map((b) => b.getAttribute('aria-label')!.slice(7));
const remove = (value: string) => press(`Убрать ${value}`);
const radio = (name: string | RegExp) => screen.getByRole<HTMLInputElement>('radio', { name });
const box = (name: string) => screen.getByRole<HTMLInputElement>('checkbox', { name });
const paste = (text: string) => fireEvent.paste(entry(), { clipboardData: { getData: () => text } });
/** Что ушло по «Готово»: правило и наборы, которых в модели ещё нет. */
const sent = (ondone: ReturnType<typeof vi.fn>) => ondone.mock.calls[0] as [Rule, string[]];

afterEach(cleanup);

describe('shoes rule page: own sites and addresses', () => {
	// Мутация: не разбирать вставку → красный.
	it('a mixed paste becomes labels at once, what is wrong stays in the field and is named', async () => {
		const { ondone } = show(null);
		await paste('https://B.example/x\n192.0.2.0/24 # свой\nно$т');
		expect(chips()).toEqual(['b.example', '192.0.2.0/24']);
		expect(entry().value).toBe('но$т');
		expect(entry()).toHaveAccessibleDescription('«но$т» — не имя сайта и не адрес');
		expect(done()).toBeDisabled();
		expect(screen.getByText('Исправьте запись в поле')).toBeInTheDocument();
		expect(ondone).not.toHaveBeenCalled();
	});

	// Мутация: не убирать повторы → красный.
	it('Add (and Enter, the form is submitted) puts the entry in once', async () => {
		show(null);
		await type('a.example');
		await fireEvent.submit(entry().closest('form')!);
		await type('A.example 10.0.0.1 a.example');
		await add();
		expect(chips()).toEqual(['a.example', '10.0.0.1']);
		expect(entry().value).toBe('');
	});

	// Мутация: не брать набранное в поле → красный.
	it('done takes the text left in the field', async () => {
		const { ondone } = show({ ...R, target: 'direct' });
		await type('c.example, 192.0.2.1');
		await fireEvent.click(done());
		expect(sent(ondone)[0]).toMatchObject({ domainSuffixes: ['a.example', 'c.example'], ipCidrs: ['192.0.2.1'] });
	});

	// Мутация: разбирать значения правила заново → красный.
	it('an untouched value the page would not accept is kept and seen as a label', async () => {
		const own = { ...R, sources: ['192.168.1.5'], domains: ['Exact.Example'], domainSuffixes: ['.Odd.example'], ipCidrs: ['bad$net'], future: 7 };
		const { ondone } = show(own);
		expect(chips()).toEqual(['.Odd.example', 'Exact.Example', 'bad$net']);
		expect(screen.getByText('без поддоменов')).toBeInTheDocument();
		expect(screen.getByText(/У правила есть условие по устройству/)).toBeInTheDocument();
		await fireEvent.click(done());
		expect(ondone.mock.calls).toEqual([[own, []]]);
		cleanup();
		const again = show(own);
		await type('z.example');
		await add();
		await fireEvent.click(done());
		expect(sent(again.ondone)[0]).toEqual({ ...own, domainSuffixes: ['.Odd.example', 'z.example'] });
	});

	// Мутация: фокус не переводить → красный.
	it('after a label is removed focus is on the next one, after the last one in the field', async () => {
		show({ ...R, domainSuffixes: ['a.example', 'b.example', 'c.example'] });
		await remove('a.example');
		expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Убрать b.example' }));
		await remove('c.example');
		expect(document.activeElement).toBe(entry());
		expect(chips()).toEqual(['b.example']);
	});

	// Мутация: показывать все или не раскрывать → красный.
	it('many labels: the first hundred and «show more»; a new one is seen', async () => {
		show({ ...R, domainSuffixes: Array.from({ length: 130 }, (_, i) => `s${i}.example`) });
		expect(chips()).toHaveLength(100);
		await press('Показать ещё');
		expect(chips()).toHaveLength(130);
		cleanup();
		show({ ...R, domainSuffixes: Array.from({ length: 130 }, (_, i) => `s${i}.example`) });
		await type('new.example');
		await add();
		expect(chips()).toContain('new.example');
	});

	// Мутация: не переносить неверное в поле / не брать правку текста → красный.
	it('by text: sites then nets, errors by line; back to labels keeps the good and leaves the bad in the field', async () => {
		const { ondone } = show({ ...R, domains: ['one.example'], ipCidrs: ['192.0.2.1'] });
		await press('Править текстом');
		const text = screen.getByRole<HTMLTextAreaElement>('textbox', { name: 'Сайты и адреса' });
		expect(text.value).toBe('a.example\n192.0.2.1');
		expect(screen.getByRole('textbox', { name: 'Только эти имена, без поддоменов' })).toHaveValue('one.example');
		await fireEvent.input(text, { target: { value: 'b.example\nно$т\n10.0.0.0/8' } });
		await fireEvent.blur(text);
		expect(text).toHaveAccessibleDescription('Строка 2: «но$т» — не имя сайта и не адрес');
		expect(done()).toBeDisabled();
		await press('Списком');
		expect(chips()).toEqual(['b.example', 'one.example', '10.0.0.0/8']);
		expect(entry().value).toBe('но$т');
		await type('');
		await fireEvent.click(done());
		expect(sent(ondone)[0]).toMatchObject({ domainSuffixes: ['b.example'], domains: ['one.example'], ipCidrs: ['10.0.0.0/8'] });
	});

	// Мутация: в тексте разбирать нетронутое → красный.
	it('by text and untouched, the rule comes back as it was', async () => {
		const own = { ...R, domainSuffixes: ['.Odd.example x'] };
		const { ondone } = show(own);
		await press('Править текстом');
		await fireEvent.click(done());
		expect(sent(ondone)[0]).toEqual(own);
	});
});

describe('shoes rule page: ready lists', () => {
	// Мутация: добавлять набор в модель при отметке → красный (onaddlist и ondone).
	it('a new rule: a ticked set lives in the editor until done; cancel leaves nothing', async () => {
		const onaddlist = vi.fn();
		const { ondone, props } = show(null, { onaddlist });
		await fireEvent.click(box('YouTube'));
		await fireEvent.click(box('Telegram'));
		await fireEvent.click(box('Telegram'));
		await fireEvent.click(box('Мой Телеграм'));
		expect(box('YouTube')).toBeChecked();
		await press('Отмена');
		expect([ondone.mock.calls, onaddlist.mock.calls]).toEqual([[], []]);
		expect(props.oncancel).toHaveBeenCalled();
		await fireEvent.click(radio('Напрямую'));
		await fireEvent.click(done());
		expect(sent(ondone)).toEqual([rule({ ruleSets: ['tg'], target: 'direct' }), ['youtube']]);
	});

	// Мутация: считать отмеченным только picked → красный.
	it('a set that is already a list of the model is ticked by its tag', async () => {
		const known = model({ ruleSets: [list('mine', 'Моё видео', 'https://repo.hoaxisr.ru/rulesets/srs/youtube.srs')] });
		const { ondone } = show(null, { model: known, base: known });
		expect(screen.queryByRole('checkbox', { name: 'Моё видео' })).toBeNull();
		await fireEvent.click(box('YouTube'));
		await fireEvent.click(box('YouTube'));
		await fireEvent.click(radio('Напрямую'));
		// Снятая плитка снимает и список: отмеченной она была по нему.
		expect(done()).toBeDisabled();
		await fireEvent.click(box('YouTube'));
		await fireEvent.click(done());
		expect(sent(ondone)).toEqual([rule({ ruleSets: ['mine'] }), []]);
	});

	// Мутация: не запирать вложенное / отдавать вложенный набор → красный.
	it('a set inside a ticked one is locked and is not added twice', async () => {
		const whole = model({ ruleSets: [list('m', 'Мета', 'https://raw.githubusercontent.com/SagerNet/sing-geosite/rule-set/geosite-meta.srs')] });
		const { ondone } = show(null, { model: whole, base: whole });
		await fireEvent.click(box('Instagram'));
		await fireEvent.click(box('Мета'));
		expect(box('Instagram')).toBeDisabled();
		await fireEvent.click(radio('Напрямую'));
		await fireEvent.click(done());
		expect(sent(ondone)[1]).toEqual([]);
	});

	it('all sets and a list by link open the same windows; what they add shows as a tile, ticked', async () => {
		const onaddlist = vi.fn();
		const { rerender, ondone } = show(null, { onaddlist });
		await press(/^Все наборы \(\d+\)$/);
		await press('Список по ссылке');
		expect(onaddlist.mock.calls.map(([from]) => from)).toEqual(['sets', 'list']);
		await rerender({ model: { ...M, ruleSets: [...M.ruleSets, list('new', 'Новый')] } });
		onaddlist.mock.calls[1][1](['new']);
		await tick();
		expect(box('Новый')).toBeChecked();
		await fireEvent.click(radio('Напрямую'));
		await fireEvent.click(done());
		expect(sent(ondone)[0].ruleSets).toEqual(['new']);
	});

	// Мутация: не брать список модели из меню → красный.
	it('a saved rule: rows with a cross; the menu offers the sets, a link and the lists the rule lacks', async () => {
		const onaddlist = vi.fn();
		const { ondone } = show(R, { onaddlist });
		expect(screen.getByText('Мой Телеграм')).toBeInTheDocument();
		expect(screen.getByText('Раз в сутки')).toBeInTheDocument();
		await press('Добавить список');
		expect(screen.getAllByRole('menuitem').map((x) => x.textContent?.trim())).toEqual(['Из готовых наборов', 'По ссылке', 'Моя реклама']);
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Из готовых наборов' }));
		await press('Добавить список');
		await fireEvent.click(screen.getByRole('menuitem', { name: 'По ссылке' }));
		expect(onaddlist.mock.calls.map(([from]) => from)).toEqual(['sets', 'list']);
		await press('Добавить список');
		await fireEvent.click(screen.getByRole('menuitem', { name: 'Моя реклама' }));
		await press('Убрать список «Мой Телеграм»');
		expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Убрать список «Моя реклама»' }));
		await fireEvent.click(done());
		expect(sent(ondone)[0].ruleSets).toEqual(['ads']);
	});

	it('after the last row is removed focus is on the button that adds', async () => {
		show();
		await press('Убрать список «Мой Телеграм»');
		expect(document.activeElement).toBe(screen.getByRole('button', { name: 'Добавить список' }));
	});
});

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
		expect(quic).toHaveAccessibleDescription('Правило сработает для соединений по UDP 443. Остальное проверят правила ниже.');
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
					rule: null, model: M, base: M, state: null, nodes: null, tunnels: TUNNELS, ondone: vi.fn(), oncancel: vi.fn(), onaddlist: vi.fn(),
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
		expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent('a.example');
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
