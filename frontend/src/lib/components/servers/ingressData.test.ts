// Загрузчик данных страниц «Серверов», которых нет в сторе servers:
// грузит только запрошенное, SSE перечитывает только уже загруженное.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invalidateResource } from '$lib/stores/storeRegistry';

const api = vi.hoisted(() => ({
	getXrayServerStatus: vi.fn(),
	getTgWebProxyStatus: vi.fn(),
	getDispatcherConfig: vi.fn(),
	singboxRouterGetSettings: vi.fn(),
	listManagedLANSegments: vi.fn(),
}));
vi.mock('$lib/api/client', () => ({ api }));

import { IngressData } from '$lib/components/servers/ingressData.svelte';

let unsub: (() => void) | null = null;

beforeEach(() => {
	vi.clearAllMocks();
	api.getXrayServerStatus.mockResolvedValue({ running: true });
	api.getTgWebProxyStatus.mockResolvedValue({ running: false });
	api.getDispatcherConfig.mockResolvedValue({ running: false, routes: [] });
	api.singboxRouterGetSettings.mockResolvedValue({ ingressInterfaces: ['managed:Wireguard5'], routingEngine: 'firc' });
	api.listManagedLANSegments.mockResolvedValue([{ name: 'Bridge0', label: 'Home', subnet: '192.168.1.0/24' }]);
});

afterEach(() => {
	unsub?.();
	unsub = null;
});

describe('IngressData', () => {
	it('грузит только запрошенное', async () => {
		const d = new IngressData();
		await d.loadXray();
		expect(d.xray).toEqual({ running: true });
		expect(api.getXrayServerStatus).toHaveBeenCalledTimes(1);
		expect(api.getTgWebProxyStatus).not.toHaveBeenCalled();
		expect(api.getDispatcherConfig).not.toHaveBeenCalled();
		expect(api.singboxRouterGetSettings).not.toHaveBeenCalled();
		expect(api.listManagedLANSegments).not.toHaveBeenCalled();
	});

	it('старый ответ статуса, пришедший позже, не перетирает новый', async () => {
		const d = new IngressData();
		let releaseOld!: (v: unknown) => void;
		api.getXrayServerStatus.mockReturnValueOnce(new Promise((r) => (releaseOld = r)));
		api.getXrayServerStatus.mockResolvedValueOnce({ running: true });
		const first = d.loadXray();
		await d.loadXray();
		releaseOld({ running: false });
		await first;
		expect(d.xray).toEqual({ running: true });
	});

	it('старая ошибка, пришедшая позже, не ставит loadError поверх свежих данных', async () => {
		const d = new IngressData();
		let failOld!: (e: unknown) => void;
		api.getTgWebProxyStatus.mockReturnValueOnce(new Promise((_, rej) => (failOld = rej)));
		const first = d.loadTg();
		await d.loadTg();
		failOld(new Error('stale'));
		await first;
		expect(d.loadError.tg).toBeNull();
	});

	it('старый ответ настроек входящих не перетирает новый', async () => {
		const d = new IngressData();
		let releaseOld!: (v: unknown) => void;
		api.singboxRouterGetSettings.mockReturnValueOnce(new Promise((r) => (releaseOld = r)));
		const first = d.loadIngressSettings();
		await d.loadIngressSettings();
		releaseOld({ ingressInterfaces: [], routingEngine: 'sing-box' });
		await first;
		expect(d.singboxIngress).toEqual(['managed:Wireguard5']);
		expect(d.engine).toBe('firc');
	});

	it('настройки входящих и сегменты LAN раскладываются по полям', async () => {
		const d = new IngressData();
		await d.loadIngressSettings();
		await d.loadLanSegments();
		expect(d.singboxIngress).toEqual(['managed:Wireguard5']);
		expect(d.engine).toBe('firc');
		expect(d.lanSegments).toEqual([{ value: 'Bridge0', label: 'Home' }]);
	});

	it('ingressLoaded — только после успешного чтения настроек входящих', async () => {
		const d = new IngressData();
		expect(d.ingressLoaded).toBe(false);
		api.singboxRouterGetSettings.mockRejectedValueOnce(new Error('boom'));
		await d.loadIngressSettings();
		expect(d.ingressLoaded).toBe(false);
		await d.loadIngressSettings();
		expect(d.ingressLoaded).toBe(true);
	});

	it('ошибка загрузки — в loadError своего ключа, успех её снимает', async () => {
		const d = new IngressData();
		api.getTgWebProxyStatus.mockRejectedValueOnce(new Error('boom'));
		await d.loadTg();
		expect(d.tg).toBeNull();
		expect(d.loadError).toEqual({ xray: null, tg: new Error('boom'), dispatcher: null });
		await d.loadTg();
		expect(d.tg).toEqual({ running: false });
		expect(d.loadError.tg).toBeNull();
	});

	it('SSE servers.ingress перечитывает только загруженное', async () => {
		const d = new IngressData();
		unsub = d.subscribe();
		await d.loadXray();
		vi.clearAllMocks();
		invalidateResource('servers.ingress');
		await vi.waitFor(() => expect(api.getXrayServerStatus).toHaveBeenCalledTimes(1));
		expect(api.getTgWebProxyStatus).not.toHaveBeenCalled();
		expect(api.getDispatcherConfig).not.toHaveBeenCalled();
		expect(api.singboxRouterGetSettings).not.toHaveBeenCalled();
	});

	it('SSE firc перечитывает настройки входящих, если они загружены', async () => {
		const d = new IngressData();
		unsub = d.subscribe();
		await d.loadIngressSettings();
		await d.loadDispatcher();
		vi.clearAllMocks();
		api.singboxRouterGetSettings.mockResolvedValue({ ingressInterfaces: [], routingEngine: 'sing-box' });
		invalidateResource('firc');
		await vi.waitFor(() => expect(d.engine).toBe('sing-box'));
		expect(api.singboxRouterGetSettings).toHaveBeenCalledTimes(1);
		expect(api.getDispatcherConfig).not.toHaveBeenCalled();
	});

	it('после отписки SSE ничего не перечитывает', async () => {
		const d = new IngressData();
		const off = d.subscribe();
		await d.loadXray();
		await d.loadIngressSettings();
		off();
		vi.clearAllMocks();
		invalidateResource('servers.ingress');
		invalidateResource('firc');
		await Promise.resolve();
		expect(api.getXrayServerStatus).not.toHaveBeenCalled();
		expect(api.singboxRouterGetSettings).not.toHaveBeenCalled();
	});

	it('ingressLock выполняет записи по очереди', async () => {
		const d = new IngressData();
		const order: string[] = [];
		let release!: () => void;
		const first = d.ingressLock(() => new Promise<void>((r) => (release = () => { order.push('a'); r(); })));
		const second = d.ingressLock(async () => { order.push('b'); });
		await Promise.resolve();
		expect(order).toEqual([]);
		release();
		await Promise.all([first, second]);
		expect(order).toEqual(['a', 'b']);
	});
});
