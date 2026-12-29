import { expect, it } from 'vitest';
import { dropPlace } from './dropPlace';

// Мутация: не сдвигать место, когда строка едет вниз.
it('a dropped row lands at the edge it was dropped on', () => {
	const keys = ['a', 'b', 'c'];
	expect(dropPlace(keys, 'a', 'c', 'after')).toEqual({ from: 0, to: 2 });
	expect(dropPlace(keys, 'a', 'c', 'before')).toEqual({ from: 0, to: 1 });
	expect(dropPlace(keys, 'c', 'a', 'before')).toEqual({ from: 2, to: 0 });
	expect(dropPlace(keys, 'a', 'b', 'before')).toBeNull();
	expect(dropPlace(keys, 'x', 'b', 'before')).toBeNull();
});
