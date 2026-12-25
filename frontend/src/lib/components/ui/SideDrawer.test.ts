import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render } from '@testing-library/svelte';
import { createRawSnippet, tick } from 'svelte';
import ConfirmModal from './ConfirmModal.svelte';
import SideDrawer from './SideDrawer.svelte';

const body = (html: string) => createRawSnippet(() => ({ render: () => `<div>${html}</div>` }));
async function settle() {
	for (let i = 0; i < 4; i++) await tick();
}
function button(name: string) {
	const el = document.createElement('button');
	el.textContent = name;
	document.body.append(el);
	return el;
}
const drawer = () => document.querySelector<HTMLElement>('.drawer')!;
const tab = (shiftKey = false) => fireEvent.keyDown(document.activeElement!, { key: 'Tab', shiftKey });

afterEach(() => {
	cleanup();
	document.body.replaceChildren();
});

describe('SideDrawer', () => {
	it('SideDrawer moves focus in on open and back on close', async () => {
		const opener = button('Открыть');
		opener.focus();
		const { rerender } = render(SideDrawer, { props: { open: false, onClose: vi.fn(), children: body('') } });
		await settle();
		expect(document.activeElement).toBe(opener);
		await rerender({ open: true });
		await settle();
		expect(document.activeElement).toBe(drawer());
		await rerender({ open: false });
		await settle();
		expect(document.activeElement).toBe(opener);
	});

	it('a field with autofocus gets the focus', async () => {
		button('Открыть').focus();
		render(SideDrawer, { props: { open: true, onClose: vi.fn(), children: body('<a href="/x">x</a><input autofocus />') } });
		await settle();
		expect(document.activeElement?.tagName).toBe('INPUT');
	});

	it('Tab stays inside: from the last stop to the first and back', async () => {
		render(SideDrawer, {
			props: { open: true, onClose: vi.fn(), children: body('<input /><button class="last">Готово</button><button disabled>Нет</button>') },
		});
		button('Снаружи');
		await settle();
		const last = document.querySelector<HTMLElement>('.last')!;
		const first = drawer().querySelector('.drawer-header button');
		last.focus();
		await tab();
		expect(document.activeElement).toBe(first);
		await tab(true);
		expect(document.activeElement).toBe(last);
		// Внутри окна Tab ничей: его ведёт браузер.
		drawer().querySelector('input')!.focus();
		expect(await tab()).toBe(true);
	});

	it('Tab from a list opened by the drawer comes back into it, and from under it — into it', async () => {
		const under = button('Под окном');
		render(SideDrawer, { props: { open: true, onClose: vi.fn(), children: body('<input />') } });
		await settle();
		const list = document.createElement('div');
		document.body.append(list);
		list.append(button('Первый пункт'), button('Последний пункт'));
		// Внутри списка Tab ничей, с последнего — обратно в окно.
		list.querySelector('button')!.focus();
		expect(await tab()).toBe(true);
		list.querySelector<HTMLElement>('button:last-child')!.focus();
		await tab();
		expect(document.activeElement).toBe(drawer().querySelector('.drawer-header button'));
		under.focus();
		await tab();
		expect(document.activeElement).toBe(drawer().querySelector('.drawer-header button'));
	});

	it('Esc closes the question above the drawer, not the drawer', async () => {
		const onClose = vi.fn();
		const onQuestion = vi.fn();
		render(SideDrawer, { props: { open: true, onClose, children: body('') } });
		const question = render(ConfirmModal, { props: { open: true, title: 'Закрыть?', message: '', onConfirm: vi.fn(), onClose: onQuestion } });
		await settle();
		await fireEvent.keyDown(document.body, { key: 'Escape' });
		expect([onQuestion.mock.calls.length, onClose.mock.calls.length]).toEqual([1, 0]);
		await question.rerender({ open: false });
		await settle();
		await fireEvent.keyDown(document.body, { key: 'Escape' });
		expect(onClose).toHaveBeenCalledTimes(1);
	});
});
