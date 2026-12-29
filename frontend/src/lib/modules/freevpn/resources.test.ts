// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { manifestKeys } from '$lib/test-utils/manifestKeys';
import { FREEVPN_RESOURCES } from './resources';

describe('freevpn resources', () => {
	it('resources match manifest both ways', () => {
		expect(manifestKeys('freevpn')).toEqual(new Set(FREEVPN_RESOURCES));
	});
});
