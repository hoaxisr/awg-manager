// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { readGroups } from './groupsFile';

describe('readGroups', () => {
	// Мутация: брать любой JSON → красный.
	it('accepts only what has a list of groups', () => {
		expect(readGroups('{"groups":[{"id":"a"}]}')).toEqual({ groups: [{ id: 'a' }] });
		for (const text of ['', 'null', '[]', '{}', '{"groups":{}}', 'name: x']) expect(readGroups(text), text).toBeNull();
	});
});
