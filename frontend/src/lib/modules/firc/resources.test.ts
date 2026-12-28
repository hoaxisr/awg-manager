// @vitest-environment node
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { MODULE_RESOURCE_KEYS } from '../resources';
import { FIRC_RESOURCES } from './resources';

describe('firc resources', () => {
	// Мутация: убрать ключ → красный.
	it('resources match manifest both ways', () => {
		const path = new URL('../../../../../rust/crates/awgm-mod-firc/manifest.json', import.meta.url);
		const manifest = JSON.parse(readFileSync(path, 'utf-8')) as { resources: string[]; streams: string[] };
		expect(new Set([...manifest.resources, ...manifest.streams])).toEqual(new Set(FIRC_RESOURCES));
	});

	// Мутация: не добавить ключи в сумму → красный.
	it('resources are reread after the event stream breaks', () => {
		expect(MODULE_RESOURCE_KEYS).toEqual(expect.arrayContaining([...FIRC_RESOURCES]));
	});
});
