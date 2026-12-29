// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { manifestKeys } from '$lib/test-utils/manifestKeys';
import { MODULE_RESOURCE_KEYS } from '../resources';
import { AWGSERVER_RESOURCES } from './resources';

describe('awgserver resources', () => {
	// Мутация: убрать ключ → красный.
	it('resources match manifest both ways', () => {
		expect(manifestKeys('awgserver')).toEqual(new Set(AWGSERVER_RESOURCES));
	});

	// Мутация: не добавить ключи в сумму → красный.
	it('resources are reread after the event stream breaks', () => {
		expect(MODULE_RESOURCE_KEYS).toEqual(expect.arrayContaining([...AWGSERVER_RESOURCES]));
	});
});
