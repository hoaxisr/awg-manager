import { beforeEach, describe, expect, it, vi } from 'vitest';

const h = vi.hoisted(() => ({
	tunnels: { start: vi.fn(), stop: vi.fn(), importConfig: vi.fn(), linkGeneration: vi.fn(), updateConnectivity: vi.fn(), remove: vi.fn() },
	notifications: { success: vi.fn(), error: vi.fn(), warning: vi.fn() },
	api: { checkConnectivity: vi.fn() },
}));
vi.mock('$lib/stores/legacyTunnels', () => ({ tunnels: h.tunnels }));
vi.mock('$lib/stores/notifications', () => ({ notifications: h.notifications }));
vi.mock('$lib/api/client', () => ({ api: h.api }));

import { checkTunnelLink, importAndEnable, removeTunnel, toggleTunnel } from './tunnelActions';

const nl = { id: 'awg0', name: 'NL' };

beforeEach(() => {
	vi.resetAllMocks();
	h.tunnels.start.mockResolvedValue(undefined);
	h.tunnels.stop.mockResolvedValue(undefined);
});

describe('toggleTunnel', () => {
	it('работающий выключает, needs_start включает; имя — в уведомлении', async () => {
		await toggleTunnel({ ...nl, status: 'broken' });
		expect(h.tunnels.stop).toHaveBeenCalledWith('awg0');
		expect(h.notifications.success).toHaveBeenLastCalledWith('Туннель «NL» выключен');
		await toggleTunnel({ ...nl, status: 'needs_start' });
		expect(h.tunnels.start).toHaveBeenCalledWith('awg0');
		expect(h.notifications.success).toHaveBeenLastCalledWith('Туннель «NL» включён');
	});

	it('отказ: имя и причина словами, технический текст — в подробностях', async () => {
		h.tunnels.start.mockRejectedValue(new Error('wan down'));
		expect(await toggleTunnel({ ...nl, status: 'disabled' })).toBe(false);
		expect(h.notifications.error).toHaveBeenCalledWith('Не удалось включить «NL»: роутер вернул ошибку', { details: 'wan down' });
	});
});

describe('checkTunnelLink', () => {
	it('итог проверки — в стор, с поколением на момент начала', async () => {
		h.tunnels.linkGeneration.mockReturnValueOnce(3).mockReturnValue(4);
		h.api.checkConnectivity.mockResolvedValue({ connected: true, latency: 45 });
		await checkTunnelLink('awg0');
		expect(h.tunnels.updateConnectivity).toHaveBeenCalledWith('awg0', 3, true, 45);
	});

	it('отказ проверки — не «нет связи»: прежний итог цел; говорим только о ручной', async () => {
		h.api.checkConnectivity.mockRejectedValue(new TypeError('Failed to fetch'));
		await checkTunnelLink('awg0');
		expect(h.notifications.error).not.toHaveBeenCalled();
		await checkTunnelLink('awg0', 'NL');
		expect(h.notifications.error).toHaveBeenCalledWith('Не удалось проверить связь «NL»: панель не отвечает', { details: 'Failed to fetch' });
		expect(h.tunnels.updateConnectivity).not.toHaveBeenCalled();
	});
});

describe('importAndEnable', () => {
	const req = { content: '[Interface]', name: 'NL', backend: 'nativewg' as const };

	it('добавил и включил; «Выключить» в уведомлении останавливает', async () => {
		h.tunnels.importConfig.mockResolvedValue({ ...nl, warnings: ['ключ пропущен'] });
		expect(await importAndEnable(req)).toMatchObject(nl);
		expect(h.tunnels.start).toHaveBeenCalledWith('awg0');
		expect(h.notifications.warning).toHaveBeenCalledWith('ключ пропущен');
		const [text, opts] = h.notifications.success.mock.calls[0];
		expect(text).toBe('Туннель «NL» добавлен и включён');
		expect(opts.action.label).toBe('Выключить');
		opts.action.onclick();
		expect(h.tunnels.stop).toHaveBeenCalledWith('awg0');
	});

	it('не включился — туннель остаётся, причина в ошибке', async () => {
		h.tunnels.importConfig.mockResolvedValue(nl);
		h.tunnels.start.mockRejectedValue(new Error('адрес уже занят'));
		expect(await importAndEnable(req)).toMatchObject(nl);
		expect(h.notifications.success).not.toHaveBeenCalled();
		expect(h.notifications.error).toHaveBeenCalledWith('Туннель «NL» добавлен, но не включился: адрес уже занят', { details: undefined });
	});

	it('импорт не прошёл — включать нечего', async () => {
		h.tunnels.importConfig.mockRejectedValue(new Error('нет ключа'));
		expect(await importAndEnable(req)).toBeNull();
		expect(h.tunnels.start).not.toHaveBeenCalled();
		expect(h.notifications.error).toHaveBeenCalledWith('Не удалось добавить туннель: нет ключа', { details: undefined });
	});
});

describe('removeTunnel', () => {
	it('удалён', async () => {
		h.tunnels.remove.mockResolvedValue({ success: true, verified: true });
		expect(await removeTunnel(nl)).toBe('deleted');
		expect(h.notifications.success).toHaveBeenCalledWith('Туннель «NL» удалён');
	});

	it('на туннель ссылаются — отдаёт, кто; без уведомления', async () => {
		const details = { deviceProxy: true, routerRules: [], routerOther: [] };
		h.tunnels.remove.mockRejectedValue(Object.assign(new Error('tunnel_referenced'), { details }));
		expect(await removeTunnel(nl)).toBe(details);
		expect(h.notifications.error).not.toHaveBeenCalled();
	});

	it('отказ — имя и причина', async () => {
		h.tunnels.remove.mockRejectedValue(new Error('занято другой операцией'));
		expect(await removeTunnel(nl)).toBe('failed');
		expect(h.notifications.error).toHaveBeenCalledWith('Не удалось удалить «NL»: занято другой операцией', { details: undefined });
	});
});
