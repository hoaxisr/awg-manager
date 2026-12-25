// @vitest-environment node
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { MODULE_RESOURCE_KEYS } from '../resources';
import { SHOES_RESOURCES } from './resources';

describe('shoes resources', () => {
	// Мутация: убрать ключ → красный.
	it('resources match manifest both ways', () => {
		const path = new URL('../../../../../rust/crates/awgm-mod-shoes/manifest.json', import.meta.url);
		const manifest = JSON.parse(readFileSync(path, 'utf-8')) as { resources: string[]; streams: string[] };
		expect(new Set([...manifest.resources, ...manifest.streams])).toEqual(new Set(SHOES_RESOURCES));
	});

	// Мутация: не добавить ключи в сумму → красный.
	it('resources are reread after the event stream breaks', () => {
		expect(MODULE_RESOURCE_KEYS).toEqual(expect.arrayContaining([...SHOES_RESOURCES]));
	});
});
