import { describe, it, expect, vi } from 'vitest';
import { singboxRows, type SingboxRowHandlers } from './singboxRows';
import type { SingboxTunnel, Subscription, SubscriptionMember } from '$lib/types';

function tunnel(over: Partial<SingboxTunnel> = {}): SingboxTunnel {
	return {
		tag: 'vless-nl',
		protocol: 'vless',
		server: 'nl.example',
		port: 443,
		security: 'reality',
		transport: 'tcp',
		listenPort: 1080,
		proxyInterface: 'Proxy0',
		connectivity: { connected: true, latency: null },
		kernelInterface: 't2s0',
		running: true,
		...over,
	};
}

function card(over: Partial<Subscription> = {}) {
	const member: SubscriptionMember = { tag: 'sub-1-a', label: 'DE node', protocol: 'trojan', server: 'de.example', port: 8443 };
	return { subscription: { id: 'sub-1', label: 'My sub', url: '', path: '', lastError: undefined, ...over } as Subscription, activeMember: member };
}

function handlers(over: Partial<SingboxRowHandlers> = {}): SingboxRowHandlers {
	return {
		openTunnel: vi.fn(),
		openSubscription: vi.fn(),
		serverVisible: () => false,
		toggleServer: vi.fn(),
		latestRate: () => ({ rx: 0, tx: 0 }),
		...over,
	};
}

describe('singboxRows', () => {
	it('у выходов нет переключателя', () => {
		const [r] = singboxRows([tunnel()], [], handlers(), new Map());
		expect(r.toggle).toBeUndefined();
		expect(r.name).toBe('vless-nl');
		expect(r.type).toBe('VLESS');
	});

	it('состояние — задержка в мс, зелёная', () => {
		const [r] = singboxRows([tunnel()], [], handlers(), new Map([['vless-nl', [90, 84]]]));
		expect(r.state.label).toBe('84 мс');
		expect(r.state.tone).toBe('success');
	});

	it('медленная — жёлтая', () => {
		const [r] = singboxRows([tunnel()], [], handlers(), new Map([['vless-nl', [350]]]));
		expect(r.state.label).toBe('350 мс');
		expect(r.state.tone).toBe('warning');
	});

	it('первый же таймаут — красная, «нет ответа»', () => {
		const [r] = singboxRows([tunnel()], [], handlers(), new Map([['vless-nl', [120, 0]]]));
		expect(r.state).toEqual({ label: 'нет ответа', tone: 'danger' });
	});

	it('нет замера — «—» серым', () => {
		const [r] = singboxRows([tunnel()], [], handlers(), new Map());
		expect(r.state).toEqual({ label: '—', tone: 'muted' });
	});

	it('остановленный выход — серый, без задержки', () => {
		const [r] = singboxRows([tunnel({ running: false })], [], handlers(), new Map([['vless-nl', [84]]]));
		expect(r.state.tone).toBe('muted');
		expect(r.state.label).not.toContain('84');
	});

	it('узел подписки: имя узла, в «Типе» имя подписки, замер по тегу узла', () => {
		const rows = singboxRows([tunnel()], [card()], handlers(), new Map([['sub-1-a', [120]]]));
		expect(rows).toHaveLength(2);
		const sub = rows[1];
		expect(sub.key).toBe('sub:sub-1');
		expect(sub.name).toBe('DE node');
		expect(sub.type).toBe('Trojan');
		expect(sub.typeSub).toBe('My sub');
		expect(sub.toggle).toBeUndefined();
		expect(sub.state.label).toBe('120 мс');
	});

	it('ошибка подписки показывается в состоянии красным', () => {
		const [r] = singboxRows([], [card({ lastError: 'fetch failed' })], handlers(), new Map());
		expect(r.state).toMatchObject({ label: 'fetch failed', tone: 'danger' });
	});

	it('имя и глаз вызывают обработчики', () => {
		const h = handlers({ serverVisible: () => true });
		const rows = singboxRows([tunnel()], [card()], h, new Map());
		rows[0].onopen?.();
		rows[0].server?.ontoggle();
		rows[1].onopen?.();
		expect(h.openTunnel).toHaveBeenCalledWith('vless-nl');
		expect(h.toggleServer).toHaveBeenCalledWith('vless-nl');
		expect(h.openSubscription).toHaveBeenCalledWith('sub-1');
		expect(rows[0].server).toMatchObject({ host: 'nl.example', port: '443', hidden: false });
	});

	it('трафик — скорость текстом', () => {
		const [r] = singboxRows([tunnel()], [], handlers({ latestRate: () => ({ rx: 125_000, tx: 0 }) }), new Map());
		expect(r.traffic).toMatch(/^↓ .+ ↑ .+$/);
	});
});
