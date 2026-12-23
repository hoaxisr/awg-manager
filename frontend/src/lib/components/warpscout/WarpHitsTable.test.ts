import { afterEach, describe, expect, it, vi } from 'vitest';
import { cleanup, render, screen, within } from '@testing-library/svelte';
import type { WarpHit } from '$lib/types/warpscout';
import WarpHitsTable from './WarpHitsTable.svelte';
import source from './WarpHitsTable.svelte?raw';
import { m } from '$lib/i18n';
import { phoneBlock, phoneGrid, ruleFor } from '$lib/test-utils/cssRules';

afterEach(cleanup);

const hit = (endpoint: string): WarpHit => ({ endpoint, pingMs: 20, handshakeMs: 10, colo: 'HEL', loc: 'FI', tgOk: true }) as WarpHit;

describe('WarpHitsTable', () => {
	it('uses the shared kv-table', () => {
		render(WarpHitsTable, { hits: [hit('162.159.192.1:2408')], oncreate: vi.fn(), onswap: vi.fn() });
		expect(document.querySelector('table.kv-table')).not.toBeNull();
		expect(document.querySelector('table.hits')).toBeNull();
	});

	it('on a phone places every cell in the grid and hides none', () => {
		render(WarpHitsTable, { hits: [hit('162.159.192.1:2408')], oncreate: vi.fn(), onswap: vi.fn() });
		const grid = phoneGrid(source, document.querySelector('tbody tr')!);
		expect(grid.hidden).toEqual([]);
		for (const a of ['ep', 'geo', 'lat', 'tg', 'actions', 'menu']) {
			expect(grid.cells.get(a)?.classList.contains(`col-${a}`)).toBe(true);
		}
	});

	it('says what the Telegram mark means, also on a phone without the table header', () => {
		const hits = [hit('162.159.192.1:2408'), { ...hit('162.159.192.2:2408'), tgOk: false }];
		render(WarpHitsTable, { hits, oncreate: vi.fn(), onswap: vi.fn() });
		const [ok, none] = screen.getAllByRole('row').slice(1);
		expect(within(ok).getByRole('img', { name: m.freevpn_hit_tg_ok() }).textContent).toBe('✓');
		expect(within(none).getByRole('img', { name: m.freevpn_hit_tg_none() }).textContent).toBe('—');
		const label = ok.querySelector('.col-tg .tg-label');
		expect(label?.textContent).toBe('Telegram');
		expect(ruleFor(phoneBlock(source), '.tg-label', label)).toContain('display: inline');
	});
});
