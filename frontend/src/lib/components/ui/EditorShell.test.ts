import { describe, it, expect, vi } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/svelte';
import { createRawSnippet, tick } from 'svelte';
import EditorShell from './EditorShell.svelte';
import { m } from '$lib/i18n';

const body = createRawSnippet(() => ({ render: () => '<div><label>Поле <input aria-label="first" /></label></div>' }));
const actions = createRawSnippet<[() => void]>((cancel) => ({
	render: () => '<button type="button" id="cancel">Отмена</button>',
	setup: (el) => el.addEventListener('click', () => cancel()()),
}));

function mount(over: Record<string, unknown> = {}) {
	const onclose = vi.fn();
	const view = render(EditorShell, {
		props: { title: 'Окно', description: 'описание', dirty: false, onclose, children: body, actions, ...over },
	});
	return { onclose, view };
}

describe('EditorShell', () => {
	it('чистое окно закрывается по Esc без вопроса', async () => {
		const { onclose } = mount();
		await fireEvent.keyDown(window, { key: 'Escape' });
		expect(onclose).toHaveBeenCalledOnce();
		expect(screen.queryByText(m.editor_discard_title())).toBeNull();
	});

	it('с правками Esc спрашивает «Отменить изменения?», «Остаться» не закрывает', async () => {
		const { onclose } = mount({ dirty: true });
		await fireEvent.keyDown(window, { key: 'Escape' });
		expect(onclose).not.toHaveBeenCalled();
		expect(await screen.findByText(m.editor_discard_title())).toBeTruthy();
		await fireEvent.click(screen.getByRole('button', { name: m.routing_page_stay() }));
		expect(onclose).not.toHaveBeenCalled();
		await vi.waitFor(() => expect(screen.queryByText(m.editor_discard_title())).toBeNull());
	});

	it('второй Esc при открытом подтверждении закрывает только его, окно остаётся', async () => {
		const { onclose } = mount({ dirty: true });
		await fireEvent.keyDown(window, { key: 'Escape' });
		expect(await screen.findByText(m.editor_discard_title())).toBeTruthy();
		await fireEvent.keyDown(window, { key: 'Escape' });
		await vi.waitFor(() => expect(screen.queryByText(m.editor_discard_title())).toBeNull());
		expect(onclose).not.toHaveBeenCalled();
		expect(screen.getByText('Окно')).toBeTruthy();
	});

	it('фокус предпочитает поле, а не кнопку «?» перед ним', async () => {
		const withHelp = createRawSnippet(() => ({
			render: () => '<div><button type="button" aria-label="help">?</button><input aria-label="field" /></div>',
		}));
		mount({ children: withHelp });
		await tick();
		await tick();
		expect(document.activeElement).toBe(screen.getByLabelText('field'));
	});

	it('подтверждение отмены закрывает окно', async () => {
		const { onclose } = mount({ dirty: true });
		await fireEvent.click(document.getElementById('cancel')!);
		await fireEvent.click(await screen.findByRole('button', { name: m.editor_discard_confirm() }));
		expect(onclose).toHaveBeenCalledOnce();
	});

	it('locked: Esc и «Отмена» не закрывают', async () => {
		const { onclose } = mount({ locked: true, dirty: true });
		await fireEvent.keyDown(window, { key: 'Escape' });
		await fireEvent.click(document.getElementById('cancel')!);
		expect(onclose).not.toHaveBeenCalled();
		expect(screen.queryByText(m.editor_discard_title())).toBeNull();
	});

	it('фокус уходит в первое поле, при закрытии возвращается открывшему', async () => {
		const opener = document.createElement('button');
		document.body.appendChild(opener);
		opener.focus();
		const { view } = mount();
		await tick();
		await tick();
		expect(document.activeElement).toBe(screen.getByLabelText('first'));
		view.unmount();
		expect(document.activeElement).toBe(opener);
		opener.remove();
	});

	it('aside делает окно двухколоночным', () => {
		const aside = createRawSnippet(() => ({ render: () => '<span>справа</span>' }));
		mount({ aside });
		expect(document.querySelectorAll('.editor-col')).toHaveLength(2);
		expect(screen.getByText('справа')).toBeTruthy();
	});
});
