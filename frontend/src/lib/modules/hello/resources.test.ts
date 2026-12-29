// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { manifestKeys } from '$lib/test-utils/manifestKeys';
import { HELLO_RESOURCES } from './resources';

describe('hello resources', () => {
	it('resources match manifest both ways', () => {
		expect(manifestKeys('hello')).toEqual(new Set(HELLO_RESOURCES));
	});
});
