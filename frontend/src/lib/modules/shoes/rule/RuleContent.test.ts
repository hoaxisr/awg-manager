import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { CATALOG } from '$lib/components/routing/sets/sets';
import { model, rule } from '../fixtures.test-helper';
import { M, R, add, box, chips, done, entry, list, paste, press, radio, remove, sent, show, type } from './rule.test-helper';
import { RuleDraft } from './ruleDraft.svelte';

vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/engine/shoes?rule=0') }) };
});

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
	it('many labels: the first thirty and «show more»; a new one is seen', async () => {
		show({ ...R, domainSuffixes: Array.from({ length: 130 }, (_, i) => `s${i}.example`) });
		expect(chips()).toHaveLength(30);
		await press('Показать ещё');
		expect(chips()).toHaveLength(60);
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
		// И в строке списка, и в заголовке страницы.
		expect(screen.getAllByText('Мой Телеграм')).toHaveLength(2);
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

describe('shoes rule draft: a ticked set that became a list', () => {
	// Мутация: оставлять набор отмеченным → красный.
	it('is not ticked twice', () => {
		const own = list('yt', 'YouTube', CATALOG.find((x) => x.id === 'youtube')!.url);
		let now = M;
		const draft = new RuleDraft(rule(), () => now);
		draft.setOn('youtube', true);
		draft.setOn('discord', true);
		now = { ...M, ruleSets: [...M.ruleSets, own] };
		draft.addLists(['yt']);
		expect([draft.picked, draft.ruleSets, draft.setIds]).toEqual([['discord'], ['yt'], ['discord', 'youtube']]);
	});
});

describe('shoes rule page: the window of ready sets', () => {
	// Мутация: не передавать отмеченное в окно → красный.
	it('is told what the rule already has: ticked tiles and lists', async () => {
		const onaddlist = vi.fn();
		const lists = [list('dc', 'Discord', CATALOG.find((x) => x.id === 'discord')!.url)];
		show(null, { model: { ...M, ruleSets: lists }, onaddlist });
		await fireEvent.click(box('YouTube'));
		await fireEvent.click(box('Discord'));
		await press(/^Все наборы/);
		expect(onaddlist.mock.calls[0][2]).toEqual(['youtube', 'discord']);
	});
});
