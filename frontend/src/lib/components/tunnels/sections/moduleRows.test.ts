import { beforeEach, describe, expect, it, vi } from 'vitest';
import { guestCheck, moduleTunnel } from '$lib/test-utils/moduleTunnel.test-helper';

const h = vi.hoisted(() => ({ set: vi.fn(), refetch: vi.fn(), error: vi.fn() }));
vi.mock('$lib/api/moduleTunnels', () => ({ setModuleTunnelEnabled: h.set, listModuleTunnels: vi.fn() }));
vi.mock('$lib/stores/moduleTunnels', () => ({ moduleTunnels: { refetch: h.refetch } }));
vi.mock('$lib/stores/notifications', () => ({ notifications: { success: vi.fn(), error: h.error, warning: vi.fn() } }));

import { toggleModuleTunnel } from '$lib/utils/setModuleTunnelEnabled';
import { moduleRows } from './moduleRows';

const NOW = 1_798_450_000_000;
const view = { busy: {}, title: (name: string) => (name === 'x-wdtt' ? 'WDTT Client' : 'Мост'), toggle: vi.fn() };
const nb = (s: string | undefined) => s?.replace(/ /g, ' ');

const SEVEN = [
	moduleTunnel({ check: guestCheck({ state: 'ok', last: { at: 0, ok: true, latencyMs: 41 } }), rx: 1024, tx: 0 }),
	moduleTunnel({
		id: 'x-wdtt:pl',
		check: guestCheck({ state: 'down', fails: 3, failingSince: NOW / 1000 - 240, last: { at: 0, ok: false, cause: 'no_link' } }),
	}),
	moduleTunnel({ id: 'x-wdtt:nl', state: 'connecting', note: 'Жду ответа сервера' }),
	moduleTunnel({ id: 'x-wdtt:fi', state: 'reconnecting', note: { ru: 'Связь потеряна', en: 'Link lost' } }),
	moduleTunnel({ id: 'x-wdtt:se', state: 'error', note: 'Сервер отклонил ключ', href: '/x/x-wdtt/se' }),
	moduleTunnel({ id: 'x-wdtt:sp', state: 'stopped', enabled: false, rx: 0, tx: 0 }),
	moduleTunnel({ id: 'x-bridge:of', module: 'x-bridge', moduleState: 'failed', kind: 'VLESS', state: 'unknown' }),
];

beforeEach(() => {
	vi.resetAllMocks();
	vi.useFakeTimers({ now: NOW });
});

describe('строки туннелей компонентов', () => {
	it('семь строк макета: тексты, тона, пояснения и ссылки', () => {
		const got = moduleRows(SEVEN, view).map((r) => [
			r.state!.label,
			r.state!.tone,
			r.state!.sub,
			r.state!.action?.href,
			typeof r.cells!.check === 'object' ? [nb(r.cells!.check.text), r.cells!.check.tone] : r.cells!.check,
		]);
		expect(got).toEqual([
			['Работает', 'success', undefined, undefined, ['41 мс', 'success']],
			['Работает', 'success', undefined, undefined, ['Нет связи · 4 минуты', 'danger']],
			['Подключается', 'warning', 'Жду ответа сервера', undefined, ''],
			['Подключается снова', 'warning', 'Связь потеряна', undefined, ''],
			['Ошибка', 'danger', 'Сервер отклонил ключ', '/x/x-wdtt/se', ''],
			['Выключен', 'muted', undefined, undefined, ''],
			['Нет данных', 'muted', 'Компонент «Мост» не работает', '/updates', ''],
		]);
		const rows = moduleRows(SEVEN, view);
		expect([rows[0].traffic && nb(rows[0].traffic), rows[5].traffic]).toEqual(['↓ 1 КБ ↑ 0 Б', undefined]);
		expect([rows[0].href, rows[0].type, rows[0].typeSub]).toEqual(['/tunnels/module/x-wdtt%3Ade', 'WDTT', 'компонент WDTT Client']);
	});

	it('модуль не работает — переключатель заперт с причиной; положение неизвестно — посередине', () => {
		const [off, unknown] = moduleRows([SEVEN[6], moduleTunnel({ enabled: undefined })], view);
		expect([off.toggle!.disabled, off.toggle!.title]).toEqual([true, 'Компонент «Мост» не работает']);
		expect([unknown.toggle!.mixed, unknown.toggle!.disabled]).toEqual([true, undefined]);
	});

	it('нет ответа считается по порогу; «не та связь» называется своим именем', () => {
		const cell = (cause: 'no_link' | 'not_warp') =>
			moduleRows([moduleTunnel({ check: guestCheck({ state: 'failing', fails: 2, last: { at: 0, ok: false, cause } }) })], view)[0].cells!.check;
		expect(cell('no_link')).toEqual({ text: 'Нет ответа · 2 из 3', tone: 'warning' });
		expect(cell('not_warp')).toEqual({ text: 'WARP не работает · 2 из 3', tone: 'warning' });
	});

	it('переключатель шлёт обратное положение и ждёт перечитывания', async () => {
		await toggleModuleTunnel(moduleTunnel({ enabled: true }));
		expect(h.set).toHaveBeenCalledWith('x-wdtt:de', false);
		expect(h.refetch).toHaveBeenCalled();
	});

	it('отказ модуля — его текст в уведомлении', async () => {
		h.set.mockRejectedValue(new Error('занят другим действием'));
		await toggleModuleTunnel(moduleTunnel({ enabled: false }));
		expect(h.error.mock.calls[0][0]).toBe('Не удалось включить «Германия»: занят другим действием');
	});
});
