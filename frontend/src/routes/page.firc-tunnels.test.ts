// Туннели AWGM Route живут только во вкладке AWGM Route (UI mt-c), как в mt-c:
// страница «Туннели» и её дашборд их не рисуют и не опрашивают.
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';

const read = (p: string) => readFileSync(resolve(process.cwd(), p), 'utf8');

describe('страница «Туннели» без туннелей firc', () => {
	it.each(['src/routes/+page.svelte', 'src/lib/components/tunnels/DashboardFlatSection.svelte', 'src/lib/components/tunnels/DashboardToolbar.svelte'])('%s', (file) => {
		const src = read(file);
		expect(src).not.toMatch(/FircTunnelsTabSection|FircTunnelEditModal|FircResource\w*Card|\bfircTunnels\b|createAndOpenFircTunnel|onCreateFircTunnel/);
	});

	it('плоский дашборд не знает видов firc', () => {
		expect(read('src/lib/utils/tunnelDashboardFlat.ts')).not.toMatch(/firc-proxy|firc-subscription/);
	});
});
