import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render } from '@testing-library/svelte';
import type { WarpHit } from '$lib/types/warpscout';
import WarpHitsTable from './WarpHitsTable.svelte';
import source from './WarpHitsTable.svelte?raw';
import { phoneAreas, phoneBlock, phoneHidden } from '$lib/test-utils/cssRules';

afterEach(cleanup);

const hit = (endpoint: string): WarpHit => ({ endpoint, pingMs: 20, handshakeMs: 10, colo: 'HEL', loc: 'FI', tgOk: true }) as WarpHit;

describe('WarpHitsTable', () => {
	it('uses the shared kv-table', () => {
		render(WarpHitsTable, { hits: [hit('162.159.192.1:2408')], oncreate: vi.fn(), onswap: vi.fn() });
		expect(document.querySelector('table.kv-table')).not.toBeNull();
		expect(document.querySelector('table.hits')).toBeNull();
	});

	it('on a phone places every cell in the grid and hides none', () => {
		const block = phoneBlock(source);
		const hidden = phoneHidden(source).join(' ');
		for (const c of ['col-ep', 'col-geo', 'col-lat', 'col-tg', 'col-actions', 'col-menu']) {
			expect(hidden).not.toContain(c);
		}
		const areas = phoneAreas(source);
		for (const a of ['ep', 'geo', 'lat', 'tg', 'actions', 'menu']) {
			expect(areas).toMatch(new RegExp(`\\b${a}\\b`));
			expect(block).toContain(`grid-area: ${a};`);
		}
	});
});
