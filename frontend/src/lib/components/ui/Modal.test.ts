import { describe, it, expect, vi } from 'vitest';
import { render, fireEvent } from '@testing-library/svelte';
import { createRawSnippet, tick } from 'svelte';
import Modal from './Modal.svelte';
import modalSource from './Modal.svelte?raw';
import { phoneBlock, ruleFor } from '$lib/test-utils/cssRules';

// Слушатель Esc у Modal висит на window и живёт всё время жизни компонента,
// а не пока окно открыто. Значит один Esc физически приходит в КАЖДУЮ
// смонтированную модалку, и отсеять лишние может только сам обработчик.
describe('Modal: Esc', () => {
	it('закрывает только верхнюю из двух открытых модалок', async () => {
		const closeLower = vi.fn();
		const closeUpper = vi.fn();

		// Мастер открыт первым, пикер — поверх него; Esc принадлежит пикеру.
		render(Modal, { props: { open: true, title: 'Мастер', onclose: closeLower } });
		render(Modal, { props: { open: true, title: 'Пикер', onclose: closeUpper } });
		await tick();

		await fireEvent.keyDown(window, { key: 'Escape' });

		expect(closeUpper).toHaveBeenCalledTimes(1);
		expect(closeLower).not.toHaveBeenCalled();
	});

	it('не трогает смонтированную, но закрытую модалку', async () => {
		const closeHidden = vi.fn();
		const closeVisible = vi.fn();

		render(Modal, { props: { open: false, title: 'Скрытая', onclose: closeHidden } });
		render(Modal, { props: { open: true, title: 'Видимая', onclose: closeVisible } });
		await tick();

		await fireEvent.keyDown(window, { key: 'Escape' });

		expect(closeVisible).toHaveBeenCalledTimes(1);
		expect(closeHidden).not.toHaveBeenCalled();
	});

	// Браузерную причину пометки (доверенный Esc флашится синхронно, и
	// поднятое подтверждение успевает стать верхним внутри того же диспатча)
	// jsdom не воспроизводит: там флаш уходит в микрозадачу. Проверяем сам
	// инвариант пометки — одно событие обрабатывается не больше одного раза;
	// браузерный сценарий сторожит мок-прогон, не этот тест.
	it('одно и то же событие Esc обрабатывается один раз', async () => {
		const onclose = vi.fn();

		render(Modal, { props: { open: true, title: 'Мастер', onclose } });
		await tick();

		const esc = new KeyboardEvent('keydown', { key: 'Escape', bubbles: true });
		window.dispatchEvent(esc);
		window.dispatchEvent(esc);
		await tick();

		expect(onclose).toHaveBeenCalledTimes(1);
	});

	it('после закрытия верхней Esc снова достаётся нижней', async () => {
		const closeLower = vi.fn();

		render(Modal, { props: { open: true, title: 'Мастер', onclose: closeLower } });
		const upper = render(Modal, { props: { open: true, title: 'Пикер', onclose: vi.fn() } });
		await tick();

		upper.unmount();
		await tick();
		await fireEvent.keyDown(window, { key: 'Escape' });

		expect(closeLower).toHaveBeenCalledTimes(1);
	});
});

describe('Modal: два открытых окна', () => {
	const titles = () => [...document.querySelectorAll('.modal-card h3')].map((h) => h.textContent);

	it('закрытие нижнего не убирает верхнее', async () => {
		const lower = render(Modal, { props: { open: true, title: 'Нижнее', onclose: vi.fn() } });
		render(Modal, { props: { open: true, title: 'Верхнее', onclose: vi.fn() } });
		await tick();
		expect(titles()).toEqual(['Нижнее', 'Верхнее']);
		await lower.rerender({ open: false });
		expect(titles()).toEqual(['Верхнее']);
	});
});

describe('Modal: фокус', () => {
	const body = (html: string) => createRawSnippet(() => ({ render: () => html }));
	async function settle() {
		for (let i = 0; i < 4; i++) await tick();
	}
	function openerButton() {
		const opener = document.createElement('button');
		document.body.append(opener);
		opener.focus();
		return opener;
	}

	it('открытие уводит фокус в окно, закрытие возвращает его', async () => {
		const opener = openerButton();
		const { rerender } = render(Modal, { props: { open: false, title: 'Окно', onclose: vi.fn() } });
		await settle();
		expect(document.activeElement).toBe(opener);

		await rerender({ open: true });
		await settle();
		// Карточка, а не подложка: на подложке Enter закрыл бы окно.
		expect(document.activeElement).toBe(document.querySelector('.modal-card'));

		await rerender({ open: false });
		await settle();
		expect(document.activeElement).toBe(opener);
		opener.remove();
	});

	it('снятое вместе с родителем окно тоже возвращает фокус', async () => {
		const opener = openerButton();
		const { unmount } = render(Modal, { props: { open: true, title: 'Окно', onclose: vi.fn() } });
		await settle();
		expect(document.activeElement).not.toBe(opener);
		unmount();
		await settle();
		expect(document.activeElement).toBe(opener);
		opener.remove();
	});

	it('поле с autofocus получает фокус, хотя тот стоял на кнопке', async () => {
		const opener = openerButton();
		render(Modal, { props: { open: true, title: 'Окно', onclose: vi.fn(), children: body('<input autofocus />') } });
		await settle();
		expect(document.activeElement?.tagName).toBe('INPUT');
		opener.remove();
	});

	it('занятый внутри фокус окно не отбирает', async () => {
		render(Modal, { props: { open: true, title: 'Окно', onclose: vi.fn(), children: body('<input />') } });
		const input = document.querySelector<HTMLInputElement>('.modal-card input')!;
		input.focus();
		await settle();
		expect(document.activeElement).toBe(input);
	});

	it('нижнее из двух открытых разом окон фокус не забирает', async () => {
		render(Modal, { props: { open: true, title: 'Нижнее', onclose: vi.fn(), children: body('<input autofocus />') } });
		render(Modal, { props: { open: true, title: 'Верхнее', onclose: vi.fn() } });
		await settle();
		expect(document.activeElement).toBe(document.querySelectorAll('.modal-card')[1]);
	});

	it('закрытие с отказом от правок возвращает фокус из обоих окон', async () => {
		const opener = openerButton();
		const props = { open: true, title: 'Окно', hasUnsavedChanges: () => true, onclose: () => void view.rerender({ open: false }) };
		const view = render(Modal, { props });
		await settle();
		await fireEvent.click(document.querySelector('.modal-close')!);
		await settle();
		expect(document.querySelectorAll('.modal-card')).toHaveLength(2);
		const discard = [...document.querySelectorAll<HTMLElement>('.modal-footer button')].at(-1)!;
		discard.focus();
		await fireEvent.click(discard);
		await settle();
		expect(document.querySelector('.modal-card')).toBeNull();
		expect(document.activeElement).toBe(opener);
		opener.remove();
	});

	// Мутации: не смотреть на открытые окна → фокус под верхним; смотреть только на них → фокус не вернётся в нижнее.
	it('закрытие не уводит фокус под окно, которое ещё открыто', async () => {
		const opener = openerButton();
		const lower = render(Modal, { props: { open: true, title: 'Нижнее', onclose: vi.fn(), children: body('<input />') } });
		await settle();
		const input = document.querySelector<HTMLInputElement>('.modal-card input')!;
		input.focus();
		const upper = render(Modal, { props: { open: true, title: 'Верхнее', onclose: vi.fn() } });
		await settle();
		await upper.rerender({ open: false });
		await settle();
		expect(document.activeElement).toBe(input);

		await upper.rerender({ open: true });
		await settle();
		(document.activeElement as HTMLElement).blur();
		await lower.rerender({ open: false });
		await settle();
		expect(document.activeElement).toBe(document.body);
		opener.remove();
	});

	// Мутация: снять ловушку в windows.ts → фокус уходит на страницу под окном.
	it('Tab не выходит из окна: с последнего — на первый и обратно', async () => {
		render(Modal, { props: { open: true, title: 'Окно', onclose: vi.fn(), children: body('<input class="last" />') } });
		await settle();
		const last = document.querySelector<HTMLElement>('.last')!;
		const close = document.querySelector('.modal-close');
		// С самого окна назад — тоже наружу.
		expect(document.activeElement).toBe(document.querySelector('.modal-card'));
		await fireEvent.keyDown(document.activeElement!, { key: 'Tab', shiftKey: true });
		expect(document.activeElement).toBe(last);
		await fireEvent.keyDown(last, { key: 'Tab' });
		expect(document.activeElement).toBe(close);
		await fireEvent.keyDown(close!, { key: 'Tab', shiftKey: true });
		expect(document.activeElement).toBe(last);
	});

	it('Tab обходит и уведомления: они лежат поверх окна', async () => {
		const toasts = document.createElement('div');
		toasts.className = 'toast-container';
		toasts.innerHTML = '<button>Текст</button><button>Выключить</button>';
		document.body.prepend(toasts);
		render(Modal, { props: { open: true, title: 'Окно', onclose: vi.fn(), children: body('<input class="last" />') } });
		await settle();
		const [first, second] = toasts.querySelectorAll('button');
		const last = document.querySelector<HTMLElement>('.last')!;
		const close = document.querySelector<HTMLElement>('.modal-close')!;
		const tab = async (shiftKey = false) => {
			const free = await fireEvent.keyDown(document.activeElement!, { key: 'Tab', shiftKey });
			return free ? 'browser' : document.activeElement;
		};
		last.focus();
		expect(await tab()).toBe(first);
		expect(await tab()).toBe('browser');
		second.focus();
		expect(await tab()).toBe(close);
		expect(await tab(true)).toBe(second);
		first.focus();
		expect(await tab(true)).toBe(last);
		// Уведомлений нет — круг прежний.
		toasts.replaceChildren();
		expect(await tab()).toBe(close);
		toasts.remove();
	});

	it('Tab держит верхнее из двух окон', async () => {
		render(Modal, { props: { open: true, title: 'Нижнее', onclose: vi.fn(), children: body('<input class="lower" />') } });
		render(Modal, { props: { open: true, title: 'Верхнее', onclose: vi.fn(), children: body('<input class="upper" />') } });
		await settle();
		document.querySelector<HTMLElement>('.upper')!.focus();
		await fireEvent.keyDown(document.activeElement!, { key: 'Tab' });
		expect(document.activeElement).toBe(document.querySelectorAll('.modal-close')[1]);
	});

	it('закрытие не отбирает фокус у того, кому его уже отдали', async () => {
		const opener = openerButton();
		const other = document.createElement('input');
		document.body.append(other);
		const { rerender } = render(Modal, { props: { open: true, title: 'Окно', onclose: vi.fn() } });
		await settle();
		other.focus();
		await rerender({ open: false });
		await settle();
		expect(document.activeElement).toBe(other);
		opener.remove();
		other.remove();
	});
});

describe('Modal: width prop', () => {
	it('applies viewport-clamped inline max-width when width is provided', async () => {
		render(Modal, { props: { open: true, title: 'Широкая', width: '780px', onclose: vi.fn() } });
		await tick();

		const card = document.body.querySelector<HTMLElement>('.modal-card');
		expect(card).not.toBeNull();
		expect(card?.style.maxWidth).toBe('min(780px, calc(100vw - 2rem))');
	});

	it('leaves inline max-width unset when width is omitted', async () => {
		render(Modal, { props: { open: true, title: 'Обычная', onclose: vi.fn() } });
		await tick();

		const card = document.body.querySelector<HTMLElement>('.modal-card');
		expect(card).not.toBeNull();
		expect(card?.style.maxWidth).toBe('');
	});
});

describe('Modal: router-style editor window', () => {
	it('shows the description right under the title and names the dialog by its own title', async () => {
		render(Modal, { props: { open: true, title: 'Нижняя', onclose: vi.fn() } });
		render(Modal, {
			props: { open: true, title: 'Профиль', description: 'Как проверяется туннель.', variant: 'editor', onclose: vi.fn() },
		});
		await tick();

		const dialogs = [...document.body.querySelectorAll<HTMLElement>('[role="dialog"]')];
		const titles = dialogs.map((d) => document.getElementById(d.getAttribute('aria-labelledby')!)?.textContent);
		expect(titles).toEqual(['Нижняя', 'Профиль']);
		const heading = dialogs[1].querySelector('h3')!;
		expect(heading.nextElementSibling?.textContent).toBe('Как проверяется туннель.');
		expect(dialogs[1].querySelector('.modal-card')?.classList.contains('modal-editor')).toBe(true);
		expect(dialogs[0].querySelector('.modal-card')?.classList.contains('modal-editor')).toBe(false);
	});

	it('editor: 24px bold title and a full-screen window on a phone', async () => {
		render(Modal, { props: { open: true, title: 'Профиль', variant: 'editor', onclose: vi.fn() } });
		await tick();
		const card = document.body.querySelector('.modal-card');
		const title = ruleFor(modalSource, '.modal-editor .modal-header h3', card?.querySelector('h3'));
		expect(title).toMatch(/font-size:\s*24px[\s\S]*font-weight:\s*700/);
		const phone = ruleFor(phoneBlock(modalSource), '.modal-card.modal-editor', card);
		expect(phone).toMatch(/max-width:\s*none !important[\s\S]*height:\s*100dvh/);
	});
});
