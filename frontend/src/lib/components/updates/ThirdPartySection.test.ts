import { fireEvent, render, screen } from '@testing-library/svelte';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CatalogView, ModuleRow } from '$lib/api/coreModules';
import { ApiError } from '$lib/api/core';
import { locale } from '$lib/i18n';
import { both, catalog, entry, external, pending, row, SHA, single } from './fixtures.test-helper';

const api = vi.hoisted(() => ({
	listModules: vi.fn(),
	getCatalog: vi.fn(),
	probeThirdParty: vi.fn(),
	probeThirdPartyFile: vi.fn(),
	confirmThirdParty: vi.fn(),
	cancelPending: vi.fn(),
}));
vi.mock('$lib/api/coreModules', async (real) => ({ ...(await real()), ...api }));

import { ComponentsState } from './componentsState.svelte';
import ThirdPartySection from './ThirdPartySection.svelte';
import { handOver, hasHanded } from './thirdPartyUpload.svelte';

const MIB = 1024 * 1024;
const scrolled = vi.fn();
async function show(over: Partial<CatalogView> = {}, list: ModuleRow[] = []) {
	answer(over, list);
	const state = new ComponentsState();
	await state.reload();
	const onconfirmed = vi.fn();
	render(ThirdPartySection, { props: { state, onconfirmed } });
	return { state, onconfirmed };
}
function answer(over: Partial<CatalogView>, list: ModuleRow[] = []) {
	api.listModules.mockResolvedValue(list);
	api.getCatalog.mockResolvedValue(catalog(over));
}
const field = () => screen.getByLabelText<HTMLInputElement>('Ссылка на архив');
const button = (name: string) => screen.getByRole<HTMLButtonElement>('button', { name });
const value = (label: string) => screen.queryByText(label)?.nextElementSibling?.textContent?.replace(/\s+/g, ' ').trim();
const settled = () => new Promise((r) => setTimeout(r));
const LINK = 'https://example.org/foo.tar.zst?token=secret';

async function check(link = LINK) {
	await fireEvent.input(field(), { target: { value: link } });
	await fireEvent.click(button('Проверить'));
	await settled();
}

beforeEach(() => {
	Element.prototype.scrollIntoView = scrolled;
	for (const fn of [api.probeThirdParty, api.probeThirdPartyFile, api.confirmThirdParty, api.cancelPending]) fn.mockResolvedValue(undefined);
});
afterEach(() => {
	locale.set('ru');
	scrolled.mockReset();
	Object.values(api).forEach((fn) => fn.mockReset());
});

describe('ссылка', () => {
	it('probe sends the url and clears the field', async () => {
		await show();
		expect(button('Проверить').disabled).toBe(true);
		await check(` ${LINK} `);
		expect(api.probeThirdParty).toHaveBeenCalledExactlyOnceWith(LINK);
		expect(field().value).toBe('');
		expect(document.body.innerHTML).not.toContain('secret');
	});

	it('a refused link stays in the field with the reason', async () => {
		await show();
		api.probeThirdParty.mockRejectedValue(new ApiError('invalid_body', 'нужен адрес https://', 400));
		await check('http://example.org/a');
		expect(field().value).toBe('http://example.org/a');
		expect(screen.getByRole('alert').textContent).toContain('Не выполнено: ссылка не подходит, нужен адрес https://');
	});

	it('is locked while another operation runs', async () => {
		await show({ operation: single('firc', 'install') });
		await fireEvent.input(field(), { target: { value: LINK } });
		expect(button('Проверить').disabled).toBe(true);
	});

	it('probe error is shown', async () => {
		await show({ probeError: { kind: 'probe', code: 'download_failed', message: 'HTTP 404' } });
		const text = screen.getByRole('alert').textContent;
		expect(text).toContain('Не удалось проверить архив: архив не скачался');
		expect(text).toContain('HTTP 404');
		expect(text).toContain('Проверьте ссылку и интернет на роутере.');
	});

	it('a failed check of a link to an installed component is shown here', async () => {
		const list = [row('x-foo', { title: both('Чужой'), source: 'thirdParty' })];
		await show({}, list);
		answer({ probeError: { kind: 'probe', name: 'x-foo', title: both('Чужой'), code: 'version_mismatch', message: 'другой контракт' } }, list);
		await check();
		expect(screen.getByRole('alert').textContent).toContain('Не удалось проверить архив «Чужой»: компонент собран для другой версии AWG Manager');
	});

	it('a failed replacement of an installed component is shown here', async () => {
		const list = [row('x-foo', { title: both('Чужой'), source: 'thirdParty' })];
		await show({ pending: pending({ installed: '0.4' }) }, list);
		answer({ errors: { 'x-foo': { code: 'internal', message: 'файл занят', kind: 'install' } } }, list);
		await fireEvent.click(button('Установить'));
		await settled();
		expect(screen.getByRole('alert').textContent).toContain('Не удалось обновить «Чужой»: внутренняя ошибка AWG Manager');
	});

	it('a later failure of the updated component keeps its own kind', async () => {
		const list = [row('x-foo', { source: 'thirdParty' })];
		const { state } = await show({ operation: single('x-foo', 'probe') }, list);
		answer({ errors: { 'x-foo': { code: 'internal', message: 'файл занят', kind: 'uninstall', force: false, settings: 'keep' } } }, list);
		await state.reload();
		await settled();
		expect(screen.getByRole('alert').textContent).toContain('Не удалось удалить «x-foo»: внутренняя ошибка AWG Manager');
	});

	it('a failed update of an installed component is shown here too', async () => {
		const list = [row('x-foo', { source: 'thirdParty' })];
		const { state } = await show({ operation: single('x-foo', 'probe') }, list);
		answer({ errors: { 'x-foo': { code: 'download_failed', message: 'HTTP 404', kind: 'install' } } }, list);
		await state.reload();
		await settled();
		expect(screen.getByRole('alert').textContent).toContain('Не удалось обновить «x-foo»: архив не скачался');
	});

	it('an old failure of a component is not taken for a failed check', async () => {
		await show({ errors: { 'x-foo': { code: 'internal', message: 'x', kind: 'install' } } }, [row('x-foo', { source: 'thirdParty' })]);
		expect(screen.queryByRole('alert')).toBeNull();
	});
});

describe('список сторонних', () => {
	const tg = external('x-tg', { title: both('Телеграм'), description: both('Прокси для Telegram'), author: 'Пётр', url: 'https://h/tg' });
	const vl = external('x-vl', { title: both('Входы'), url: 'https://h/vl' });

	it('lists what is not installed, with author', async () => {
		await show({ external: [tg, vl, external('x-done', { title: both('Уже'), installed: true })] });
		expect(screen.getByText('Телеграм')).toBeTruthy();
		expect(screen.getByText('Прокси для Telegram')).toBeTruthy();
		expect(screen.getByText('Автор: Пётр')).toBeTruthy();
		expect(screen.getByText('Входы')).toBeTruthy();
		expect(screen.queryByText('Уже')).toBeNull();
	});

	it('check of a row probes its url', async () => {
		await show({ external: [tg, vl] });
		await fireEvent.click(button('Проверить «Входы»'));
		await settled();
		expect(api.probeThirdParty).toHaveBeenCalledExactlyOnceWith('https://h/vl');
		expect(api.getCatalog).toHaveBeenCalledTimes(2);
	});

	it('is locked while another operation runs', async () => {
		await show({ external: [tg], operation: single('firc', 'install') });
		expect(button('Проверить «Телеграм»').disabled).toBe(true);
	});

	it('is locked while the request is in flight', async () => {
		await show({ external: [tg, vl] });
		api.probeThirdParty.mockReturnValue(new Promise(() => {}));
		await fireEvent.click(button('Проверить «Телеграм»'));
		expect(button('Проверить «Входы»').disabled).toBe(true);
	});

	it.each([
		['a running check', { operation: single('x-tg', 'probe') }],
		['a downloaded archive', { pending: pending() }],
	])('is hidden with the form during %s', async (_, over) => {
		await show({ external: [tg], ...over });
		expect(screen.queryByText('Телеграм')).toBeNull();
	});
});

describe('загрузка', () => {
	it('shows the progress and can be cancelled', async () => {
		const { state } = await show({ operation: single(null, 'probe') });
		expect(screen.getByText('Скачивается…')).toBeTruthy();
		state.progress = { name: null, step: 'download', done: MIB, total: 2 * MIB };
		await settled();
		expect(screen.getByText('Скачивается, 1 из 2 МБ')).toBeTruthy();
		// Сервер размера не назвал.
		state.progress = { name: null, step: 'download', done: 1.5 * MIB, total: 0 };
		await settled();
		expect(screen.getByText('Скачивается, 1,5 МБ')).toBeTruthy();
		answer({});
		await fireEvent.click(button('Отменить'));
		await settled();
		expect(api.cancelPending).toHaveBeenCalledOnce();
		expect(field()).toBeTruthy();
	});

	it.each([
		['a running check', { operation: single('x-foo', 'probe') }, 1],
		['a downloaded archive', { pending: pending() }, 1],
		['nothing', {}, 0],
	])('is brought into view for %s', async (_, over, times) => {
		await show(over);
		await settled();
		expect(scrolled).toHaveBeenCalledTimes(times);
	});
});

describe('скачанное', () => {
	it('shows the source from the core, not the typed url', async () => {
		await show();
		answer({ pending: pending() });
		await check();
		expect(value('Источник')).toBe('https://example.org/foo.tar.zst');
		expect(document.body.innerHTML).not.toContain('secret');
	});

	it('tells everything needed to decide', async () => {
		await show({
			modules: [entry('tg', { title: both('Телеграм') }), entry('firc', { title: both('FIRC') })],
			pending: pending({
				public: ['/api/m/x-foo/hook'],
				reads: ['firc.groups', 'x-bar.items'],
				shares: ['x-foo.items'],
				requires: { modules: ['firc', 'tg'], kmod: false },
				missing: ['tg'],
				installed: '0.4',
				installedSource: 'https://other.example/foo.tar.zst',
			}),
		});
		expect(value('Название')).toBe('Foo x-foo');
		expect(value('Маршрутизация')).toBeUndefined();
		expect(value('Автор')).toBe('Ivan');
		expect(value('Версия')).toBe('0.5 установлена 0.4');
		expect(value('Сейчас установлен из')).toBe('https://other.example/foo.tar.zst');
		expect(value('SHA-256')).toBe(SHA);
		expect(value('Права')).toBe('видит туннели, меняет настройки роутера, future.right');
		expect(value('Открыто без входа')).toBe('/api/m/x-foo/hook');
		expect(value('Читает у других компонентов')).toBe('firc.groups, x-bar.items');
		expect(value('Открывает другим компонентам')).toBe('x-foo.items');
		expect(value('Нужны компоненты')).toBe('FIRC, Телеграм');
		expect(value('Размер')).toBe('2 МБ, распакованный — 5 МБ');
		expect(screen.getByText('Не хватает: Телеграм. Без этого компонент не запустится.')).toBeTruthy();
		expect(screen.getByText('Компонент получит полный доступ к роутеру.')).toBeTruthy();
	});

	it('says nothing about neighbours when there are none', async () => {
		await show({ pending: pending() });
		expect(value('Читает у других компонентов')).toBeUndefined();
		expect(value('Открывает другим компонентам')).toBeUndefined();
	});

	it('an engine says whom it replaces', async () => {
		const shoes = row('shoes', { title: both('Движок прокси'), exclusive: { group: 'routing', holder: 'shoes' } });
		await show({ pending: pending({ title: both('x-foo'), exclusive: { group: 'routing', locks: [] } }) }, [shoes]);
		expect(value('Маршрутизация')).toContain('Заменит «Движок прокси». Настройки сохранятся.');
		// Название и есть имя: второй раз не нужно.
		expect(value('Название')).toBe('x-foo');
	});

	it('confirm sends the shown sha256', async () => {
		const { onconfirmed } = await show({ pending: pending() });
		await fireEvent.click(button('Установить'));
		expect(api.confirmThirdParty).toHaveBeenCalledExactlyOnceWith(SHA, undefined);
		await settled();
		expect(onconfirmed).toHaveBeenCalledOnce();
	});

	it('a refused confirm shows the new archive and the reason', async () => {
		const { onconfirmed } = await show({ pending: pending() });
		api.confirmThirdParty.mockRejectedValue(new ApiError('conflict', 'скачан другой архив', 409));
		answer({ pending: pending({ sha256: 'b'.repeat(64) }) });
		await fireEvent.click(button('Установить'));
		await settled();
		expect(onconfirmed).not.toHaveBeenCalled();
		expect(value('SHA-256')).toBe('b'.repeat(64));
		expect(screen.getByRole('alert').textContent).toContain('скачан другой архив');
	});

	it('same archive hides install', async () => {
		await show({ pending: pending({ same: true, installed: '0.5' }) });
		expect(screen.getByText('Обновлений нет: этот архив уже установлен.')).toBeTruthy();
		expect(screen.queryByRole('button', { name: 'Установить' })).toBeNull();
	});

	it('cancel forgets the archive', async () => {
		await show({ pending: pending() });
		answer({});
		await fireEvent.click(button('Отменить'));
		await settled();
		expect(api.cancelPending).toHaveBeenCalledOnce();
		expect(field()).toBeTruthy();
	});

	it('local file preview shows local source and confirms without url', async () => {
		const { onconfirmed } = await show({ pending: pending({ source: undefined }) });
		expect(value('Источник')).toBe('Локальный файл');
		await fireEvent.click(button('Установить'));
		expect(api.confirmThirdParty).toHaveBeenCalledExactlyOnceWith(SHA, undefined);
		await settled();
		expect(onconfirmed).toHaveBeenCalledOnce();
	});

	it('local file engine swap confirms with replaced engine and no url', async () => {
		const shoes = row('shoes', { title: both('Движок прокси'), exclusive: { group: 'routing', holder: 'shoes' } });
		const { onconfirmed } = await show(
			{ pending: pending({ source: undefined, exclusive: { group: 'routing', locks: [] } }) },
			[shoes],
		);
		expect(value('Источник')).toBe('Локальный файл');
		await fireEvent.click(button('Установить'));
		await settled();
		await fireEvent.click(button('Заменить'));
		expect(api.confirmThirdParty).toHaveBeenCalledExactlyOnceWith(SHA, 'shoes');
		await settled();
		expect(onconfirmed).toHaveBeenCalledOnce();
	});
});

describe('локальный файл', () => {
	const fileInput = () => screen.getByTestId<HTMLInputElement>('third-party-file');
	const archive = (bytes = [0x28, 0xb5, 0x2f, 0xfd], name = 'x-foo.tar.zst') =>
		new File([new Uint8Array(bytes)], name, { type: 'application/zstd' });
	const oversized = () => {
		const file = archive([1]);
		Object.defineProperty(file, 'size', { value: 64 * MIB + 1 });
		return file;
	};

	it('picking a file uploads raw archive and transitions to pending preview', async () => {
		await show();
		const clickSpy = vi.spyOn(fileInput(), 'click');
		await fireEvent.click(button('Установить из файла'));
		expect(clickSpy).toHaveBeenCalledOnce();

		const f = archive();
		answer({ pending: pending({ source: undefined }) });
		await fireEvent.change(fileInput(), { target: { files: [f] } });
		await settled();

		expect(api.probeThirdPartyFile).toHaveBeenCalledOnce();
		expect(api.probeThirdPartyFile.mock.calls[0][0]).toBe(f);
		expect(api.probeThirdPartyFile.mock.calls[0][1]).toBeInstanceOf(AbortSignal);
		expect(value('Источник')).toBe('Локальный файл');
		expect(value('SHA-256')).toBe(SHA);
	});

	it('drag-and-drop shows overlay and uploads dropped file', async () => {
		await show();
		const section = screen.getByRole('region', { name: 'Сторонний компонент' });
		const f = archive();
		const dataTransfer = { types: ['Files'], files: [f] };

		await fireEvent.dragEnter(section, { dataTransfer });
		expect(screen.getByText('Отпустите архив .tar.zst')).toBeTruthy();

		// Вложенный dragenter/dragleave не снимает подсветку.
		await fireEvent.dragEnter(section, { dataTransfer });
		await fireEvent.dragLeave(section, { dataTransfer });
		expect(screen.getByText('Отпустите архив .tar.zst')).toBeTruthy();

		answer({ operation: single(null, 'probe') });
		await fireEvent.drop(section, { dataTransfer });
		await settled();

		expect(screen.queryByText('Отпустите архив .tar.zst')).toBeNull();
		expect(api.probeThirdPartyFile).toHaveBeenCalledOnce();
		expect(api.probeThirdPartyFile.mock.calls[0][0]).toBe(f);
	});

	it('rejects empty and oversized files before calling the core', async () => {
		await show();
		await fireEvent.change(fileInput(), { target: { files: [archive([])] } });
		expect(api.probeThirdPartyFile).not.toHaveBeenCalled();
		expect(screen.getByRole('alert').textContent).toContain('Не выполнено: файл пустой');

		await fireEvent.change(fileInput(), { target: { files: [oversized()] } });
		expect(api.probeThirdPartyFile).not.toHaveBeenCalled();
		expect(screen.getByRole('alert').textContent).toContain('Не выполнено: файл больше 64 МБ');
	});

	it('shows file-specific refusal on 400 invalid_body and 413 body_too_large', async () => {
		await show();
		api.probeThirdPartyFile.mockRejectedValueOnce(new ApiError('invalid_body', 'пустое тело', 400));
		await fireEvent.change(fileInput(), { target: { files: [archive()] } });
		await settled();
		expect(screen.getByRole('alert').textContent).toContain('Не выполнено: файл не подходит, нужен архив .tar.zst');
		expect(screen.getByRole('alert').textContent).not.toContain('https://');

		api.probeThirdPartyFile.mockRejectedValueOnce(new ApiError('body_too_large', 'лимит 64 МиБ', 413));
		await fireEvent.change(fileInput(), { target: { files: [archive()] } });
		await settled();
		expect(screen.getByRole('alert').textContent).toContain('Не выполнено: файл больше 64 МБ');
	});

	it('shows uploading state and cancels cleanly without an error', async () => {
		await show();
		let aborted = false;
		api.probeThirdPartyFile.mockImplementationOnce(
			(_file: Blob, signal?: AbortSignal) =>
				new Promise((_resolve, reject) => {
					signal?.addEventListener('abort', () => {
						aborted = true;
						reject(new DOMException('Aborted', 'AbortError'));
					});
				}),
		);

		await fireEvent.change(fileInput(), { target: { files: [archive()] } });
		expect(screen.getByText('Загружается файл…')).toBeTruthy();

		await fireEvent.click(button('Отменить'));
		await settled();

		expect(aborted).toBe(true);
		expect(api.cancelPending).toHaveBeenCalledOnce();
		expect(screen.queryByRole('alert')).toBeNull();
		expect(button('Установить из файла')).toBeTruthy();
	});

	it('is locked while another operation runs and ignores drops', async () => {
		await show({ operation: single('firc', 'install') });
		expect(button('Установить из файла').disabled).toBe(true);
		const section = screen.getByRole('region', { name: 'Сторонний компонент' });
		const f = archive();
		await fireEvent.drop(section, { dataTransfer: { types: ['Files'], files: [f] } });
		await settled();
		expect(api.probeThirdPartyFile).not.toHaveBeenCalled();
	});

	it('renders English labels for file upload and local source', async () => {
		locale.set('en');
		await show();
		expect(button('Install from file')).toBeTruthy();
		expect(screen.getByText('.tar.zst archive up to 64 MB. You can also drag and drop a file here.')).toBeTruthy();

		await fireEvent.change(fileInput(), { target: { files: [archive([])] } });
		expect(screen.getByRole('alert').textContent).toContain('the file is empty');
	});

	it('keeps a stray file from leaving the page, without uploading it', async () => {
		const files = { types: ['Files'], files: [archive()], dropEffect: 'copy' };
		await show({ operation: single('firc', 'install') });
		// `fireEvent` отдаёт `false`, когда умолчание браузера отменено.
		expect(await fireEvent.dragOver(document.body, { dataTransfer: files })).toBe(false);
		expect(files.dropEffect).toBe('none');
		expect(await fireEvent.drop(document.body, { dataTransfer: files })).toBe(false);
		expect(await fireEvent.drop(screen.getByRole('region'), { dataTransfer: files })).toBe(false);
		expect(api.probeThirdPartyFile).not.toHaveBeenCalled();
		// Не файл (ссылка, выделенный текст) — не наше дело.
		expect(await fireEvent.drop(document.body, { dataTransfer: { types: ['text/plain'], files: [] } })).toBe(true);
	});

	it('the zone itself accepts the drag', async () => {
		await show();
		const files = { types: ['Files'], files: [archive()], dropEffect: 'copy' };
		expect(await fireEvent.dragOver(screen.getByRole('region'), { dataTransfer: files })).toBe(false);
		expect(files.dropEffect).toBe('copy');
	});

	it('a failed cancel is shown, and a second press sends nothing', async () => {
		const { state } = await show();
		api.probeThirdPartyFile.mockImplementationOnce(
			(_file: Blob, signal?: AbortSignal) =>
				new Promise((_resolve, reject) => signal?.addEventListener('abort', () => reject(new DOMException('Aborted', 'AbortError')))),
		);
		api.cancelPending.mockRejectedValue(new Error('нет связи'));
		// Перечитывание держится: кнопка ещё на экране.
		let release = () => {};
		vi.spyOn(state, 'reload').mockReturnValue(new Promise<void>((r) => (release = r)));

		await fireEvent.change(fileInput(), { target: { files: [archive()] } });
		const cancel = button('Отменить');
		await fireEvent.click(cancel);
		await fireEvent.click(cancel);
		release();
		await settled();

		expect(api.cancelPending).toHaveBeenCalledOnce();
		expect(screen.getByRole('alert').textContent).toContain('нет связи');
	});

	it('uploads the handed file on open, replacing a waiting archive', async () => {
		const f = archive();
		handOver(f);
		await show({ pending: pending() });
		await settled();
		expect(api.probeThirdPartyFile.mock.calls.map((c) => c[0])).toEqual([f]);
		expect(hasHanded()).toBe(false);
		expect(scrolled).toHaveBeenCalled();
	});

	it('says that a handed file is too large', async () => {
		handOver(oversized());
		await show();
		await settled();
		expect(screen.getByRole('alert').textContent).toContain('файл больше 64 МБ');
		expect(api.probeThirdPartyFile).not.toHaveBeenCalled();
		expect(scrolled).toHaveBeenCalled();
	});
});
