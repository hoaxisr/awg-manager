import { describe, it, expect } from 'vitest';
import { humanLabel, switchConsequences } from './switchConsequences';

describe('humanLabel', () => {
	it('maps modes to Russian labels', () => {
		expect(humanLabel('off')).toBe('Выключен');
		expect(humanLabel('tproxy')).toBe('TPROXY');
		expect(humanLabel('fakeip-tun')).toBe('FakeIP');
		expect(humanLabel('policy-tun')).toBe('Политики + tun');
	});
});

describe('switchConsequences', () => {
	it('enabling from off lists bring-up steps without TPROXY teardown', () => {
		const items = switchConsequences('off', 'fakeip-tun');
		expect(items.some((s) => s.includes('tun-inbound'))).toBe(true);
		expect(items.some((s) => s.includes('OpkgTun'))).toBe(true);
		expect(items.some((s) => s.includes('NDMS auto-маршрут'))).toBe(true);
		// no TPROXY teardown when coming from off
		expect(items.some((s) => s.includes('TPROXY'))).toBe(false);
	});

	it('enabling from tproxy adds the TPROXY teardown step', () => {
		const items = switchConsequences('tproxy', 'fakeip-tun');
		expect(items.some((s) => s.includes('TPROXY-цепочек'))).toBe(true);
	});

	it('switching out to off describes route removal and retained bindings without TPROXY bring-up', () => {
		const items = switchConsequences('fakeip-tun', 'off');
		expect(items.some((s) => s.includes('снимет маршруты NDMS'))).toBe(true);
		expect(items.some((s) => s.includes('сохранения привязок политик'))).toBe(true);
		expect(items.some((s) => s.includes('OpkgTun останется выключенным'))).toBe(true);
		expect(items.join(' ')).not.toContain('TPROXY');
	});

	it('switching out to tproxy appends the TPROXY bring-up step', () => {
		const items = switchConsequences('fakeip-tun', 'tproxy');
		expect(items.some((s) => s.includes('Поднятие iptables TPROXY-перехвата'))).toBe(true);
	});

	it('off→tproxy lists tproxy bring-up (non-empty, no DHCP DNS)', () => {
		const items = switchConsequences('off', 'tproxy');
		expect(items.length).toBeGreaterThan(0);
		expect(items.join(' ')).toContain('TPROXY');
		expect(items.join(' ')).not.toContain('DHCP DNS');
	});
	it('tproxy→off lists tproxy teardown (non-empty)', () => {
		const items = switchConsequences('tproxy', 'off');
		expect(items.length).toBeGreaterThan(0);
		expect(items.join(' ')).toContain('TPROXY');
	});
	it('fakeip→tproxy includes fakeip teardown AND tproxy bring-up', () => {
		const joined = switchConsequences('fakeip-tun', 'tproxy').join(' ');
		expect(joined).toContain('OpkgTun');
		expect(joined).toContain('TPROXY');
	});
	it('tproxy→fakeip includes tproxy teardown AND fakeip bring-up', () => {
		const joined = switchConsequences('tproxy', 'fakeip-tun').join(' ');
		expect(joined).toContain('TPROXY');
		expect(joined).toContain('OpkgTun');
	});
	it('off→policy-tun lists the interface + policy binding, no fakeip DNS', () => {
		const items = switchConsequences('off', 'policy-tun');
		const joined = items.join(' ');
		expect(joined).toContain('OpkgTun');
		expect(joined).toContain('политик');
		expect(joined).not.toContain('fakeip');
		// приходим из off — чужого teardown быть не должно
		expect(joined).not.toContain('Снятие');
	});
	it('tproxy→policy-tun keeps the shared routing rules and tears TPROXY down', () => {
		const joined = switchConsequences('tproxy', 'policy-tun').join(' ');
		expect(joined).toContain('TPROXY-цепочек');
		expect(joined).toContain('outbounds сохраняются');
	});
	it('policy-tun→off restores segment NAT and disables the interface', () => {
		const joined = switchConsequences('policy-tun', 'off').join(' ');
		expect(joined).toContain('OpkgTun выключен');
		expect(joined).toContain('NAT сегментов восстановлен');
	});
});
