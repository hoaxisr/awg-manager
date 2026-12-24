// @vitest-environment node
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { FREEVPN_RESOURCES } from './resources';

describe('freevpn resources', () => {
	it('resources match manifest both ways', () => {
		const path = new URL('../../../../../rust/crates/awgm-mod-freevpn/manifest.json', import.meta.url);
		const manifest = JSON.parse(readFileSync(path, 'utf-8')) as { resources: string[]; streams: string[] };
		expect(new Set([...manifest.resources, ...manifest.streams])).toEqual(new Set(FREEVPN_RESOURCES));
	});
});
