import { describe, it, expect, vi } from 'vitest';
import { render, fireEvent } from '@testing-library/svelte';
import { tick } from 'svelte';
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
