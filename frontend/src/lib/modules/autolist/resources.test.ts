// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { manifestKeys } from '$lib/test-utils/manifestKeys';
import { MODULE_RESOURCE_KEYS } from '../resources';
import { AUTOLIST_RESOURCES } from './resources';

describe('autolist resources', () => {
	it('match the manifest both ways and are known to the registry', () => {
		expect(manifestKeys('autolist')).toEqual(new Set(AUTOLIST_RESOURCES));
		expect(MODULE_RESOURCE_KEYS).toEqual(expect.arrayContaining([...AUTOLIST_RESOURCES]));
	});
});
