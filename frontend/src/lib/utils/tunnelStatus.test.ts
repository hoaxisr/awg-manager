import { describe, expect, it } from 'vitest';
import { isTunnelOn } from './tunnelStatus';

describe('isTunnelOn', () => {
	it('включён: running, starting, broken', () => {
		for (const s of ['running', 'starting', 'broken']) expect(isTunnelOn(s)).toBe(true);
	});
	it('needs_start — не включён: клик должен запускать', () => {
		for (const s of ['needs_start', 'stopped', 'disabled', 'not_created']) expect(isTunnelOn(s)).toBe(false);
	});
});
