import { describe, it, expect } from 'vitest';
import { tunnelEngineVisibility, shouldShowSingboxListTab } from './tunnelTabVisibility';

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
