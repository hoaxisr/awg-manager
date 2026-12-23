// @vitest-environment node
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { FREEVPN_RESOURCES } from './resources';

interface ManifestShape {
	name: string;
	resources: string[];
	streams: string[];
	menu: Array<{ section: string; id: string; href: string }>;
	ui: { routes: string[] };
}

describe('freevpn manifest integration', () => {
	const manifestPath = new URL('../../../../../rust/crates/awgm-mod-freevpn/manifest.json', import.meta.url);
	const manifest = JSON.parse(readFileSync(manifestPath, 'utf-8')) as ManifestShape;

	it('resources match manifest both ways', () => {
		expect(new Set([...manifest.resources, ...manifest.streams])).toEqual(new Set(FREEVPN_RESOURCES));
		expect(manifest.streams).toEqual([]);
	});

	it('route and menu entry point to /freevpn', () => {
		expect(manifest.name).toBe('freevpn');
		expect(manifest.ui.routes).toContain('/freevpn');
		expect(manifest.menu.some((item) => item.href === '/freevpn' && item.section === 'internet')).toBe(true);
	});
});
