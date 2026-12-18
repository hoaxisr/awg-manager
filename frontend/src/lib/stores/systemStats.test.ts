import { beforeEach, describe, expect, it } from 'vitest';
import { get } from 'svelte/store';
import { applySystemStats, systemStats } from './systemStats';

const base = { memTotalKb: 245760, memAvailableKb: 81920, daemonRssKb: 31248, uptimeSec: 90000, daemonUptimeSec: 3600, cpuHistory: [], memUsedHistoryKb: [], rssHistoryKb: [] };

beforeEach(() => systemStats.set(null));

describe('systemStats', () => {
	it('до первого события — null', () => {
		expect(get(systemStats)).toBeNull();
	});

	it('событие кладётся в стор', () => {
		applySystemStats({ ...base, cpuPercent: 12.5, model: 'KN-1810' });
		expect(get(systemStats)).toEqual({ ...base, cpuPercent: 12.5, model: 'KN-1810' });
	});

	it('событие без CPU не затирает прошлое значение', () => {
		applySystemStats({ ...base, cpuPercent: 12.5 });
		applySystemStats({ ...base, memAvailableKb: 70000 });
		expect(get(systemStats)?.cpuPercent).toBe(12.5);
		expect(get(systemStats)?.memAvailableKb).toBe(70000);
	});
});
