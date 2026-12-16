// Туннели AWGM Route живут только во вкладке AWGM Route (UI mt-c), как в mt-c:
// страница «Туннели» их не рисует и не опрашивает.
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { describe, expect, it } from 'vitest';

const read = (p: string) => readFileSync(resolve(process.cwd(), p), 'utf8');

describe('страница «Туннели» без туннелей firc', () => {
	it.each(['src/routes/tunnels/+page.svelte'])('%s', (file) => {
		const src = read(file);
		expect(src).not.toMatch(/FircTunnelsTabSection|FircTunnelEditModal|FircResource\w*Card|\bfircTunnels\b|createAndOpenFircTunnel|onCreateFircTunnel/);
	});
});
