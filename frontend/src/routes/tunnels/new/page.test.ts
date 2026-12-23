import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/svelte';

const h = await vi.hoisted(async () => {
	const { writable } = await import('svelte/store');
	return {
		page: writable({ url: new URL('http://router/tunnels/new?tab=paste') }),
		system: writable({ data: { backendAvailability: { nativewg: true, kernel: true } } }),
		goto: vi.fn(),
		importAndEnable: vi.fn(),
	};
});
vi.mock('$app/stores', () => ({ page: h.page }));
vi.mock('$app/navigation', () => ({ goto: h.goto }));
vi.mock('$lib/stores/system', () => ({ systemInfo: h.system }));
vi.mock('$lib/utils/tunnelActions', () => ({ importAndEnable: h.importAndEnable }));

import Page from './+page.svelte';

let done!: (t: { id: string } | null) => void;
async function submit() {
	const view = render(Page);
	await fireEvent.input(view.container.querySelector('textarea')!, { target: { value: '[Interface]\nPrivateKey = k' } });
	await fireEvent.click(screen.getByRole('button', { name: 'Добавить' }));
	await waitFor(() => expect(h.importAndEnable).toHaveBeenCalledOnce());
	return view;
}

beforeEach(() => {
	vi.clearAllMocks();
	h.importAndEnable.mockReturnValue(new Promise((r) => (done = r)));
});

describe('новый туннель', () => {
	it('добавлен — открывается его карточка', async () => {
		await submit();
		done({ id: 'awg7' });
		await waitFor(() => expect(h.goto).toHaveBeenCalledWith('/tunnels/awg7'));
	});

	it('ушли со страницы, пока шёл импорт, — обратно не тащим', async () => {
		const { unmount } = await submit();
		unmount();
		done({ id: 'awg7' });
		await new Promise((r) => setTimeout(r, 0));
		expect(h.goto).not.toHaveBeenCalled();
	});

	it('не добавлен — остаёмся', async () => {
		await submit();
		done(null);
		await new Promise((r) => setTimeout(r, 0));
		expect(h.goto).not.toHaveBeenCalled();
	});
});
