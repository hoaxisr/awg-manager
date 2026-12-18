import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render } from '@testing-library/svelte';
import type { WarpHit } from '$lib/types/warpscout';
import WarpHitsTable from './WarpHitsTable.svelte';

afterEach(cleanup);

const hit = (endpoint: string): WarpHit => ({ endpoint, pingMs: 20, handshakeMs: 10, colo: 'HEL', loc: 'FI', tgOk: true }) as WarpHit;

describe('WarpHitsTable', () => {
	it('uses the shared kv-table', () => {
		render(WarpHitsTable, { hits: [hit('162.159.192.1:2408')], oncreate: vi.fn(), onswap: vi.fn() });
		expect(document.querySelector('table.kv-table')).not.toBeNull();
		expect(document.querySelector('table.hits')).toBeNull();
	});
});
