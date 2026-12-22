// Страница модуля hello: черновик не затирается инвалидацией, до загрузки форма
// заблокирована, поздний ответ раннего load() не побеждает, ошибка сохранения
// гаснет при правке. Промисы управляются вручную, таймеров нет.
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/svelte';
import { tick } from 'svelte';
import { m } from '$lib/i18n';
import Page from './+page.svelte';

interface Deferred<T> {
	promise: Promise<T>;
	resolve: (v: T) => void;
	reject: (e: unknown) => void;
}
function deferred<T>(): Deferred<T> {
	let resolve!: (v: T) => void;
	let reject!: (e: unknown) => void;
	const promise = new Promise<T>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
}

const h = vi.hoisted(() => ({
	getNote: vi.fn(),
	putNote: vi.fn(),
	invalidate: undefined as undefined | ((reason?: string) => void),
	success: vi.fn(),
}));
vi.mock('$lib/modules/hello', async (orig) => ({
	...(await orig<typeof import('$lib/modules/hello')>()),
	getNote: h.getNote,
	putNote: h.putNote,
}));
// Подмены частичные: layout-компоненты (SaveStatusLed → saveStatus.ts) тянут из этих
// модулей registerStore, subscribe и прочее — заменяется только нужное странице.
vi.mock('$lib/stores/storeRegistry', async (orig) => ({
	...(await orig<typeof import('$lib/stores/storeRegistry')>()),
	onResourceInvalidated: (_: string, fn: (reason?: string) => void) => {
		h.invalidate = fn;
		return () => {};
	},
}));
vi.mock('$lib/stores/notifications', async (orig) => {
	const real = await orig<typeof import('$lib/stores/notifications')>();
	return { ...real, notifications: { ...real.notifications, success: h.success } };
});
// Окружение, которого требует barrel layout (как в соседних page.test.ts).
vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
);
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/hello') }) };
});

import { HelloApiError } from '$lib/modules/hello';

type Note = { note: string; tunnelsRunning: number };

async function flush() {
	for (let i = 0; i < 8; i++) await tick();
}
const field = () => screen.getByLabelText(m.m_hello_note_label());
const saveBtn = () => screen.getByRole('button', { name: m.m_hello_save() });

// Первая загрузка завершена значением note.
async function mountLoaded(note: string, tunnelsRunning = 1) {
	const d = deferred<Note>();
	h.getNote.mockReturnValueOnce(d.promise);
	render(Page);
	d.resolve({ note, tunnelsRunning });
	await flush();
}

beforeEach(() => {
	h.getNote.mockReset();
	h.putNote.mockReset();
	h.success.mockReset();
	h.invalidate = undefined;
});
afterEach(cleanup);

describe('hello page', () => {
	it('invalidation keeps unsaved draft but updates tunnels count', async () => {
		await mountLoaded('a', 1);
		await fireEvent.input(field(), { target: { value: 'draft' } });
		const d = deferred<Note>();
		h.getNote.mockReturnValueOnce(d.promise);
		h.invalidate!('tunnels');
		d.resolve({ note: 'server', tunnelsRunning: 3 });
		await flush();
		expect(screen.getByText(m.m_hello_tunnels_running({ count: 3 }))).toBeInTheDocument();
		expect(field()).toHaveValue('draft');
	});

	it('invalidation updates field that user did not edit', async () => {
		await mountLoaded('a', 1);
		const d = deferred<Note>();
		h.getNote.mockReturnValueOnce(d.promise);
		h.invalidate!('saved');
		d.resolve({ note: 'server', tunnelsRunning: 1 });
		await flush();
		expect(field()).toHaveValue('server');
	});

	it('edit made during save survives the saved invalidation', async () => {
		await mountLoaded('', 1);
		await fireEvent.input(field(), { target: { value: 'first' } });
		const put = deferred<void>();
		h.putNote.mockReturnValueOnce(put.promise);
		await fireEvent.click(saveBtn());
		await fireEvent.input(field(), { target: { value: 'second' } });
		h.getNote.mockResolvedValueOnce({ note: 'first', tunnelsRunning: 1 }); // перечитывание после сохранения
		put.resolve();
		await flush();
		const d = deferred<Note>();
		h.getNote.mockReturnValueOnce(d.promise);
		h.invalidate!('saved');
		d.resolve({ note: 'first', tunnelsRunning: 1 });
		await flush();
		expect(h.putNote).toHaveBeenCalledWith('first');
		expect(field()).toHaveValue('second');
	});

	it('before first load tunnels count is hidden and form is disabled', async () => {
		h.getNote.mockReturnValueOnce(deferred<Note>().promise);
		render(Page);
		await flush();
		expect(screen.queryByText(m.m_hello_tunnels_running({ count: 0 }))).toBeNull();
		expect(field()).toBeDisabled();
		expect(saveBtn()).toBeDisabled();
	});

	it('failed first load shows error and blocks saving', async () => {
		const d = deferred<Note>();
		h.getNote.mockReturnValueOnce(d.promise);
		render(Page);
		d.reject(new Error('boom'));
		await flush();
		expect(screen.getByRole('alert')).toHaveTextContent('boom');
		expect(field()).toBeDisabled();
		expect(saveBtn()).toBeDisabled();
		expect(screen.queryByText(m.m_hello_tunnels_running({ count: 0 }))).toBeNull();
		await fireEvent.click(saveBtn());
		expect(h.putNote).not.toHaveBeenCalled();
	});

	it('late response of an earlier load does not overwrite a newer one', async () => {
		const d1 = deferred<Note>();
		h.getNote.mockReturnValueOnce(d1.promise);
		render(Page);
		const d2 = deferred<Note>();
		h.getNote.mockReturnValueOnce(d2.promise);
		h.invalidate!('tunnels');
		d2.resolve({ note: 'new', tunnelsRunning: 5 });
		await flush();
		d1.resolve({ note: 'old', tunnelsRunning: 1 });
		await flush();
		expect(screen.getByText(m.m_hello_tunnels_running({ count: 5 }))).toBeInTheDocument();
		expect(field()).toHaveValue('new');
	});

	it('save error is cleared when the field is edited', async () => {
		await mountLoaded('a', 1);
		h.putNote.mockRejectedValueOnce(new HelloApiError('hello.note_too_long', 'm', 400));
		await fireEvent.click(saveBtn());
		await flush();
		expect(screen.getByText(m.m_hello_note_too_long())).toBeInTheDocument();
		await fireEvent.input(field(), { target: { value: 'b' } });
		expect(screen.queryByText(m.m_hello_note_too_long())).toBeNull();
	});

	it('successful save notifies', async () => {
		await mountLoaded('a', 1);
		h.putNote.mockResolvedValueOnce(undefined);
		h.getNote.mockResolvedValueOnce({ note: 'a', tunnelsRunning: 1 }); // перечитывание после сохранения
		await fireEvent.click(saveBtn());
		await flush();
		expect(h.success).toHaveBeenCalledWith(m.m_hello_saved());
	});

	it('late response of a GET sent before save does not roll the saved text back', async () => {
		await mountLoaded('a', 1);
		const late = deferred<Note>();
		h.getNote.mockReturnValueOnce(late.promise);
		h.invalidate!('tunnels'); // load() в полёте: сервер ещё отдаёт 'a'
		await fireEvent.input(field(), { target: { value: 'draft' } });
		h.putNote.mockResolvedValueOnce(undefined);
		h.getNote.mockResolvedValueOnce({ note: 'draft', tunnelsRunning: 1 }); // перечитывание после сохранения
		await fireEvent.click(saveBtn());
		await flush();
		late.resolve({ note: 'a', tunnelsRunning: 1 });
		await flush();
		expect(field()).toHaveValue('draft');
	});
});
