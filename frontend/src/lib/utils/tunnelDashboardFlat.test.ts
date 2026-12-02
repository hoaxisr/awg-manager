import { describe, it, expect } from 'vitest';
import { buildFlatDashboardItems, tunnelEngineVisibility, shouldShowSingboxListTab } from './tunnelDashboardFlat';

describe('buildFlatDashboardItems', () => {
	it('keeps category order and sorts alphabetically within each group', () => {
		const items = buildFlatDashboardItems({
			awg: [{ id: 'z-tunnel', name: 'Zulu AWG' } as never],
			system: [{ id: 'sys-1', interfaceName: 'wg-sys', description: 'Mike system' } as never],
			external: [{ interfaceName: 'ext-alpha' } as never],
			awg3: [{ id: 'awg3-x', tag: 'Charlie AWG3', host: 'h:1' } as never],
			fircProxies: [{ id: 'firc-p1', device: 'tunvless0', description: 'Delta FIRC' } as never],
			singbox: [{ tag: 'Bravo SB' } as never],
			fircSubscriptions: [{ id: 'firc-s1', device: 'tunvless1', description: 'Echo FIRC Sub' } as never],
			subscriptionsActive: [
				{
					subscription: { id: 'sub-a', label: 'Alpha sub' },
					activeMember: { tag: 'm1' },
				} as never,
			],
			subscriptionsStopped: [{ id: 'sub-off', label: 'Stopped sub' } as never],
		});

		expect(items.map((item) => item.kind)).toEqual([
			'awg-managed',
			'awg-system',
			'awg-external',
			'awg3',
			'firc-proxy',
			'singbox',
			'firc-subscription',
			'sub-active',
			'sub-stopped',
		]);
		expect(items.map((item) => item.name)).toEqual([
			'Zulu AWG',
			'Mike system',
			'ext-alpha',
			'Charlie AWG3',
			'Delta FIRC',
			'Bravo SB',
			'Echo FIRC Sub',
			'Alpha sub',
			'Stopped sub',
		]);
	});

	it('does not interleave categories by name', () => {
		const items = buildFlatDashboardItems({
			awg: [{ id: 'a', name: 'Zulu' } as never],
			system: [],
			external: [],
			awg3: [],
			singbox: [{ tag: 'Alpha SB' } as never],
			subscriptionsActive: [],
			subscriptionsStopped: [],
		});

		expect(items.map((item) => item.kind)).toEqual(['awg-managed', 'singbox']);
		expect(items[0].name).toBe('Zulu');
		expect(items[1].name).toBe('Alpha SB');
	});

	it('gives active and stopped subscriptions the same identity key', () => {
		const active = buildFlatDashboardItems({
			awg: [],
			system: [],
			external: [],
			awg3: [],
			singbox: [],
			subscriptionsActive: [
				{
					subscription: { id: 'sub-1', label: 'My sub' },
					activeMember: { tag: 'm1' },
				} as never,
			],
			subscriptionsStopped: [],
		});
		const stopped = buildFlatDashboardItems({
			awg: [],
			system: [],
			external: [],
			awg3: [],
			singbox: [],
			subscriptionsActive: [],
			subscriptionsStopped: [{ id: 'sub-1', label: 'My sub' } as never],
		});

		expect(active[0].kind).toBe('sub-active');
		expect(stopped[0].kind).toBe('sub-stopped');
		expect(active[0].key).toBe('sub:sub-1');
		expect(stopped[0].key).toBe('sub:sub-1');
	});
});

describe('tunnelEngineVisibility', () => {
	it('AWGM Route включён — только его', () => {
		for (const singboxRunning of [false, true]) {
			expect(tunnelEngineVisibility({ fircSelected: true, singboxRunning })).toEqual({ singbox: false, firc: true });
		}
	});
	it('работает sing-box — только он', () => {
		expect(tunnelEngineVisibility({ fircSelected: false, singboxRunning: true })).toEqual({ singbox: true, firc: false });
	});
	it('не работает ни один — оба набора, чтобы было из чего выбрать', () => {
		expect(tunnelEngineVisibility({ fircSelected: false, singboxRunning: false })).toEqual({ singbox: true, firc: true });
	});
});

describe('shouldShowSingboxListTab', () => {
	const base = { showSingboxTabs: true, singboxInstalledOrLoading: false, listLoading: false, savedCount: 0 };

	it('hides without sing-box and without saved entries', () => {
		expect(shouldShowSingboxListTab(base)).toBe(false);
	});

	it('shows when sing-box is installed or status is loading', () => {
		expect(shouldShowSingboxListTab({ ...base, singboxInstalledOrLoading: true })).toBe(true);
	});

	it('shows when saved entries exist even without sing-box', () => {
		expect(shouldShowSingboxListTab({ ...base, savedCount: 2 })).toBe(true);
	});

	it('shows while the list is still loading (no flicker)', () => {
		expect(shouldShowSingboxListTab({ ...base, listLoading: true })).toBe(true);
	});

	it('hides on a usage level without sing-box sections', () => {
		expect(shouldShowSingboxListTab({ ...base, showSingboxTabs: false, savedCount: 2 })).toBe(false);
	});
});
