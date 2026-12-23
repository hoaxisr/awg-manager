import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { noteServerDate, serverNow } from './serverClock';

const NOW = Date.parse('2026-12-22T12:00:00Z');
const at = (ms: number) => new Date(NOW + ms).toUTCString();

describe('часы роутера', () => {
	beforeEach(() => void vi.useFakeTimers({ now: NOW }));
	afterEach(() => {
		noteServerDate(at(0));
		vi.useRealTimers();
	});

	it('расхождение берётся из заголовка Date и снимается, когда часы сошлись', () => {
		noteServerDate(at(-600_000));
		expect(serverNow()).toBe(NOW - 600_000);
		noteServerDate(at(0));
		expect(serverNow()).toBe(NOW);
	});

	it('секундная разница и пустой заголовок ничего не сдвигают', () => {
		noteServerDate(at(-1_000));
		noteServerDate(null);
		expect(serverNow()).toBe(NOW);
	});
});
