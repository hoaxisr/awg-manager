// @vitest-environment node
import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { MODULE_RESOURCE_KEYS } from '../resources';
import { TELEGRAM_RESOURCES } from './resources';

describe('telegram resources', () => {
	// Мутация: убрать или переименовать ключ в resources.ts или manifest.json → красный.
	it('resources match manifest both ways', () => {
		const path = new URL('../../../../../rust/crates/awgm-mod-telegram/manifest.json', import.meta.url);
		const manifest = JSON.parse(readFileSync(path, 'utf-8')) as { resources: string[]; streams: string[] };
		expect(new Set([...manifest.resources, ...manifest.streams])).toEqual(new Set(TELEGRAM_RESOURCES));
	});

	// Мутация: не добавить ключи в MODULE_RESOURCE_KEYS → красный.
	it('resources are reread after the event stream breaks', () => {
		expect(MODULE_RESOURCE_KEYS).toEqual(expect.arrayContaining([...TELEGRAM_RESOURCES]));
	});

	it('all resource keys use the telegram. module prefix', () => {
		expect(TELEGRAM_RESOURCES.length).toBeGreaterThan(0);
		for (const key of TELEGRAM_RESOURCES) {
			expect(key.startsWith('telegram.')).toBe(true);
		}
	});
});
