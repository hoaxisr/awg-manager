import '@testing-library/jest-dom/vitest';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import SetPicker from './SetPicker.svelte';
import { CATALOG, POPULAR, setById, type ReadySet } from './sets';

function show(chosen: string[] = [], over: Record<string, unknown> = {}) {
	const onchange = vi.fn();
	const noticeOf = (x: ReadySet) => x.notice?.ru;
	render(SetPicker, { props: { chosen, onchange, searchLabel: 'Найти', there: () => false, noticeOf, ...over } });
	return onchange;
}
const box = (name: string) => screen.getByRole<HTMLInputElement>('checkbox', { name });
const names = (title: string) =>
	within(screen.getByRole('group', { name: title }))
		.getAllByRole('checkbox')
		.map((x) => document.getElementById(x.getAttribute('aria-labelledby')!)!.textContent);
const find = (value: string) => fireEvent.input(screen.getByRole('searchbox', { name: 'Найти' }), { target: { value } });

afterEach(cleanup);

describe('ready sets picker', () => {
	it('the popular ones come first in their order and every set is shown once', () => {
		show();
		expect(names('Часто выбирают')).toEqual(POPULAR.map((id) => setById(id)!.name.ru));
		expect(screen.getAllByRole('heading', { level: 3 })[0]).toHaveTextContent('Часто выбирают');
		expect(screen.getAllByRole('checkbox')).toHaveLength(CATALOG.length);
		expect(names('Соцсети и общение')).not.toContain('YouTube');
	});

	it('the search knows both names and the id', async () => {
		show();
		for (const [word, name] of [['blocked in', 'Заблокировано в России'], ['недоступно', 'Недоступно из России'], ['anthrop', 'Claude']]) {
			await find(word);
			expect(screen.getAllByRole('checkbox')).toHaveLength(1);
			expect(box(name)).toBeInTheDocument();
		}
	});

	it('what a chosen composite holds is checked, locked and says where it is', () => {
		show(['meta', 'instagram']);
		for (const name of ['Instagram', 'Facebook', 'WhatsApp']) {
			expect([box(name).checked, box(name).disabled]).toEqual([true, true]);
			expect(box(name)).toHaveAccessibleDescription('Входит в «Meta — все сервисы»');
		}
		expect([box('Meta — все сервисы').disabled, box('Telegram').checked]).toEqual([false, false]);
		// Пояснение выбранного видно; у вошедшего в него своего нет.
		expect([...document.querySelectorAll('li')].map((x) => x.textContent)).toEqual(['Meta — все сервисы. Facebook, Instagram, Threads, WhatsApp']);
	});

	it('the notice of a set that sits in a chosen one is not shown apart', () => {
		show(['category-games', 'bungie']);
		expect([...document.querySelectorAll('li b')].map((x) => x.textContent)).toEqual(['Все игры.']);
	});

	it('a set whose list is there says so', () => {
		const { url } = setById('telegram')!;
		show([], { there: (u: string) => u === url });
		expect(box('Telegram').closest('.tile')).toHaveTextContent('Уже есть');
		expect(box('Telegram')).toHaveAccessibleDescription('Такой список уже есть, его настройки не изменятся');
		expect(box('YouTube').closest('.tile')).not.toHaveTextContent('Уже есть');
	});

	it('what is found outside the ready sets sits under its own heading', async () => {
		show([], { extra: [{ id: 'x/habr', icon: 'file', title: 'habr · x', group: 'Из каталога роутера' }] });
		expect(screen.queryByRole('checkbox', { name: 'habr · x' })).toBeNull();
		await find('habr');
		expect(names('Из каталога роутера')).toEqual(['habr · x']);
	});
});
