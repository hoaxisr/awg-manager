import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import type { CoreTunnel, RuleSet } from './api';
import { model, rule } from './fixtures.test-helper';
import ListDrawer from './ListDrawer.svelte';

vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		disconnect() {}
	},
);

const TUNNELS: CoreTunnel[] = [{ id: 't-1', name: 'Хельсинки', enabled: true, state: 'running' }];
const L: RuleSet = { tag: 'tg', title: 'Telegram', url: 'https://e.example/tg.srs', format: 'srs', updateInterval: '1d', via: null };
const ADS: RuleSet = { ...L, tag: 'ads', title: 'Реклама', url: 'https://e.example/ads.srs' };
const M = model({ ruleSets: [L, ADS], groups: [{ tag: 'g', title: 'Быстрые', kind: 'selector', members: ['t-1'] }] });

function show(set: RuleSet | null = L, changes: Record<string, unknown> = {}) {
	const calls = { ondone: vi.fn(), onclose: vi.fn(), ondelete: vi.fn() };
	const props = { set, model: M, state: null, tunnels: TUNNELS, ...calls, ...changes };
	return { ...calls, ...render(ListDrawer, { props }) };
}
const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const press = (name: string) => fireEvent.click(button(name));
const field = (name: string) => screen.getByLabelText<HTMLInputElement>(name);
const type = (name: string, value: string) => fireEvent.input(field(name), { target: { value } });
const pick = async (name: string, option: string) => {
	await fireEvent.click(field(name));
	await fireEvent.click(screen.getByRole('option', { name: option }));
};

afterEach(cleanup);

describe('shoes list drawer', () => {
	it('done returns the list with its tag and unknown keys', async () => {
		const own = { ...L, future: 7 };
		const { ondone } = show(own);
		await type('Ссылка', ' https://e.example/new.json ');
		await pick('Обновление', 'Раз в неделю');
		await pick('Скачивать через', 'Хельсинки');
		await press('Готово');
		expect(ondone.mock.calls).toEqual([[{ ...own, url: 'https://e.example/new.json', format: 'json', updateInterval: '7d', via: 't-1' }]]);
	});

	it('a new list: link and name are needed, the format is asked only when the link hides it', async () => {
		const { ondone } = show(null);
		expect(document.activeElement).toBe(field('Название'));
		await type('Название', 'Мой');
		await type('Ссылка', 'e.example/list');
		expect(button('Готово')).toBeDisabled();
		await fireEvent.blur(field('Ссылка'));
		expect(field('Ссылка')).toHaveAccessibleDescription('Проверьте ссылку: она начинается с http:// или https://');
		await type('Ссылка', 'https://e.example/x.srs?t=1');
		expect(screen.queryByLabelText('Формат')).toBeNull();
		expect(button('Готово')).toBeEnabled();
		await type('Ссылка', 'https://e.example/list');
		expect(button('Готово')).toBeDisabled();
		await pick('Формат', 'JSON (текст)');
		await press('Готово');
		expect(ondone.mock.calls).toEqual([
			[{ tag: expect.stringMatching(/^list-/), title: 'Мой', url: 'https://e.example/list', format: 'json', updateInterval: '1d', via: null }],
		]);
	});

	it('a link the component would not take as typed is rewritten, a saved one is not', async () => {
		const { ondone } = show(null);
		await type('Название', 'Мой');
		await type('Ссылка', 'HTTPS://e.example/списки.srs');
		await fireEvent.blur(field('Ссылка'));
		expect(field('Ссылка')).not.toHaveAccessibleDescription();
		await press('Готово');
		expect(ondone.mock.calls[0][0].url).toBe('https://e.example/%D1%81%D0%BF%D0%B8%D1%81%D0%BA%D0%B8.srs');
		// Тот же адрес в другой записи — тот же список.
		await type('Ссылка', 'HTTPS://E.example/tg.srs');
		expect(field('Ссылка')).toHaveAccessibleDescription(/«Telegram»/);
		cleanup();

		// Браузер записал бы её иначе, но для модуля она годная.
		const url = 'https://E.example/a/../tg.srs';
		const saved = show({ ...L, url });
		await type('Название', 'Т');
		await press('Готово');
		expect(saved.ondone.mock.calls[0][0].url).toBe(url);
		await type('Ссылка', 'https://E.example/b/../new.srs');
		await press('Готово');
		expect(saved.ondone.mock.calls[1][0].url).toBe('https://E.example/b/../new.srs');
	});

	it('it is downloaded directly or through a tunnel, never through a group', async () => {
		show();
		await fireEvent.click(field('Скачивать через'));
		expect(screen.getAllByRole('option').map((o) => o.textContent!.trim())).toEqual(['Напрямую', 'Хельсинки']);
	});

	it('a second list with a known address is refused and the first is named', async () => {
		show(null);
		await type('Название', 'Ещё один');
		await type('Ссылка', ADS.url);
		expect(field('Ссылка')).toHaveAccessibleDescription('Этот адрес уже есть: список «Реклама»');
		expect(button('Готово')).toBeDisabled();
	});

	it('a list drawer says that twins share settings', () => {
		const twin = { ...L, tag: 'tg2', title: 'Мессенджер' };
		show(L, { model: { ...M, ruleSets: [L, ADS, twin] } });
		expect(screen.getByText(/Один адрес у нескольких списков/)).toHaveTextContent(
			'Один адрес у нескольких списков: «Telegram», «Мессенджер». Обновление и «Скачивать через» у них общие.',
		);
		expect(button('Готово')).toBeEnabled();
		cleanup();
		show();
		expect(screen.queryByText(/Один адрес/)).toBeNull();
	});

	it('intervals under 6 h are disabled while copies are kept', async () => {
		const own = { ...L, updateInterval: '1h' };
		const disabled = () => screen.getAllByRole('option').map((o) => [o.textContent!.trim(), o.getAttribute('aria-disabled') === 'true' || (o as HTMLButtonElement).disabled]);
		show(own, { model: { ...M, ruleCacheDir: 'shoes-rules' } });
		expect(field('Обновление')).toHaveAccessibleDescription('Пока копии хранятся на диске, список обновляется не чаще раза в 6 часов');
		await fireEvent.click(field('Обновление'));
		expect(disabled().slice(0, 2)).toEqual([['1h', true], ['Раз в 6 часов', false]]);
		cleanup();
		show(own);
		expect(field('Обновление')).not.toHaveAccessibleDescription();
		await fireEvent.click(field('Обновление'));
		expect(disabled().slice(0, 2)).toEqual([['1h', false], ['Раз в 6 часов', false]]);
	});

	it('deleting a used list names the rules and the rule that will go', async () => {
		const { ondelete } = show(L, {
			model: { ...M, rules: [rule({ ruleSets: ['tg'], domainSuffixes: ['a.example'] }), rule(), rule({ ruleSets: ['tg'] })] },
		});
		await press('Удалить');
		expect(ondelete).not.toHaveBeenCalled();
		const question = screen.getAllByRole('dialog')[1];
		expect(question).toHaveTextContent('Удалить список «Telegram»?');
		expect(question).toHaveTextContent('Он есть в правилах и уйдёт из них: правила 1, 3.');
		expect(question).toHaveTextContent('Удалится и правило 3: других условий там нет.');
		await fireEvent.click([...question.querySelectorAll('button')].at(-1)!);
		expect(ondelete).toHaveBeenCalledTimes(1);
	});

	it('an unused list is deleted at once', async () => {
		const { ondelete } = show();
		await press('Удалить');
		expect(ondelete).toHaveBeenCalledTimes(1);
	});

	it('opened from the plate of a failed download, it starts at «Скачивать через»', async () => {
		show(L, { focus: 'via' });
		await vi.waitFor(() => expect(document.activeElement).toBe(field('Скачивать через')));
	});
});
