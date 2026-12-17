import { describe, it, expect } from 'vitest';
import { tunnelEngineVisibility, shouldShowSingboxListTab, subscriptionsAvailability } from './tunnelTabVisibility';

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

	it('hides when the sing-box engine is not shown', () => {
		expect(shouldShowSingboxListTab({ ...base, showSingboxTabs: false, savedCount: 2 })).toBe(false);
	});
});

describe('subscriptionsAvailability', () => {
	const base = {
		engineLoading: false,
		fircSelected: false,
		singboxRunning: false,
		singboxInstalled: false,
		singboxStatusLoading: false,
		listLoading: false,
		savedCount: 0,
	};

	it('AWGM Route выбран — firc', () => {
		expect(subscriptionsAvailability({ ...base, fircSelected: true, savedCount: 3 })).toBe('firc');
	});
	it('sing-box не установлен, подписок нет — not-installed', () => {
		expect(subscriptionsAvailability(base)).toBe('not-installed');
	});
	it('не установлен, но подписки сохранены — available', () => {
		expect(subscriptionsAvailability({ ...base, savedCount: 2 })).toBe('available');
	});
	it('движок ещё не известен — loading, даже при сохранённых подписках', () => {
		expect(subscriptionsAvailability({ ...base, engineLoading: true, singboxInstalled: true })).toBe('loading');
	});
	it('статус грузится — loading', () => {
		expect(subscriptionsAvailability({ ...base, singboxStatusLoading: true })).toBe('loading');
	});
	it('не установлен, список грузится — loading', () => {
		expect(subscriptionsAvailability({ ...base, listLoading: true })).toBe('loading');
	});
	it('установлен — available, список не нужен', () => {
		expect(subscriptionsAvailability({ ...base, singboxInstalled: true, listLoading: true })).toBe('available');
	});
	it('sing-box установлен — available', () => {
		expect(subscriptionsAvailability({ ...base, singboxInstalled: true })).toBe('available');
	});
});
