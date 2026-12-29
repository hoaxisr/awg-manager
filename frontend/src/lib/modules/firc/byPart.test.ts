// Какие запросы уходят, когда `fircd` назвал изменившуюся часть.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invalidateResource, LISTENER_COALESCE_MS } from '$lib/stores/storeRegistry';
import { AutolistStore } from './autolist.svelte';
import { CaptureStore } from './capture.svelte';
import { CheckStore } from './checkStore.svelte';
import { DesyncStore } from './desync.svelte';
import { DnsStatsStore } from './dnsStats.svelte';
import { EventsStore } from './events.svelte';
import { GroupsStore } from './groups.svelte';
import { FIRC_PARTS, type FircPart } from './resources';
import { SettingsDraft } from './settingsDraft.svelte';
import { TunnelsStore } from './tunnels.svelte';

const h = vi.hoisted(() => ({ get: vi.fn(), core: vi.fn() }));
vi.mock('./api', () => ({ v1: { get: h.get, post: async () => ({ nodes: [] }) } }));
vi.mock('$lib/api/tunnels', () => ({ list: h.core }));

beforeEach(() => {
	vi.useFakeTimers();
	h.core.mockResolvedValue([]);
	h.get.mockImplementation(async () => ({ groups: [], tunnels: [], interfaces: [], settings: {}, hosts: [], events: [], next: 0, boot: 'b' }));
});
afterEach(() => {
	vi.useRealTimers();
	vi.resetAllMocks();
});

const SETTINGS = '/system/settings';
const CASES: [string, () => { start(): () => void }, Partial<Record<FircPart, string[]>>][] = [
	['groups', () => new GroupsStore(), { groups: ['/groups?with_rules=true'], tunnels: ['/tunnels', '/tunnels/state'] }],
	['autolist', () => new AutolistStore(), { autolist: ['/system/autolist', SETTINGS], settings: ['/system/autolist', SETTINGS] }],
	['events', () => new EventsStore(), { journal: ['/system/events?since=0'] }],
	['capture', () => new CaptureStore(), { capture: ['/system/capture'] }],
	['dnsStats', () => new DnsStatsStore(), { settings: ['/system/dnsstats?limit=50'] }],
	['settings', () => new SettingsDraft(), { settings: [SETTINGS] }],
	['desync', () => new DesyncStore('d'), { strategies: ['/strategies', '/strategy-files'], tunnels: ['/tunnels', '/tunnels/state', '/tunnels/d/desync'] }],
	['check', () => new CheckStore(), { strategies: ['/strategy-check', '/strategy-finds'] }],
	[
		'tunnels',
		() => new TunnelsStore(),
		{ tunnels: ['/tunnels', '/tunnels/state'], groups: ['/groups'], speedtest: ['/tunnels'], strategies: ['/tunnels/state'] },
	],
];

describe('чтение по частям', () => {
	// Мутации: лишнее чтение у части; чтение по чужой части; часть не подключена.
	it.each(CASES)('%s: rereads the named part and nothing else', async (_, make, expected) => {
		const stop = make().start();
		await vi.advanceTimersByTimeAsync(0);
		for (const part of FIRC_PARTS) {
			h.get.mockClear();
			h.core.mockClear();
			invalidateResource('firc.data', part);
			await vi.advanceTimersByTimeAsync(LISTENER_COALESCE_MS);
			expect(h.get.mock.calls.map(([path]) => path), part).toEqual(expected[part] ?? []);
			expect(h.core, part).not.toHaveBeenCalled();
		}
		stop();
	});
});
