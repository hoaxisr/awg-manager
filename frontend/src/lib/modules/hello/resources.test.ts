// @vitest-environment node
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { HELLO_RESOURCES } from './resources';

describe('hello resources', () => {
	it('resources match manifest both ways', () => {
		const path = new URL('../../../../../rust/crates/awgm-mod-hello/manifest.json', import.meta.url);
		const manifest = JSON.parse(readFileSync(path, 'utf-8')) as { resources: string[]; streams: string[] };
		expect(new Set([...manifest.resources, ...manifest.streams])).toEqual(new Set(HELLO_RESOURCES));
	});
});
