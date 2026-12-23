// @vitest-environment node
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { getStatus } from './api';

vi.mock('$lib/i18n', () => {
	const target: Record<string, () => string> = {};
	const m = new Proxy(target, { get: (_target, prop) => () => String(prop) });
	return { m };
});

// Without FREEVPN_CONTRACT_FIXTURES the suite is skipped.
const fixturesDir = process.env.FREEVPN_CONTRACT_FIXTURES?.trim() ?? '';
const hasFixtures = fixturesDir.length > 0;
const URL_STATUS = '/api/m/freevpn/status';
const FORBIDDEN_KEYS = new Set([
	'privatekey', 'private_key', 'conf', 'oauth', 'secret', 'seed_b64', 'seedb64',
	'presharedkey', 'preshared_key', 'token', 'config', 'password',
]);

const fetchMock = vi.fn();

beforeEach(() => {
	vi.stubGlobal('fetch', fetchMock);
});

afterEach(() => {
	fetchMock.mockReset();
	vi.unstubAllGlobals();
});

function asRecord(value: unknown, label: string): Record<string, unknown> {
	if (typeof value !== 'object' || value === null || Array.isArray(value)) {
		throw new Error(`${label}: expected JSON object`);
	}
	return value as Record<string, unknown>;
}

function expectNoForbiddenKeys(value: unknown): void {
	if (Array.isArray(value)) {
		value.forEach(expectNoForbiddenKeys);
		return;
	}
	if (typeof value !== 'object' || value === null) return;
	for (const [key, item] of Object.entries(value)) {
		expect(FORBIDDEN_KEYS.has(key.toLowerCase())).toBe(false);
		expectNoForbiddenKeys(item);
	}
}

describe.skipIf(!hasFixtures)('freevpn contract fixtures', () => {
	for (const stage of ['clean', 'synthetic'] as const) {
		it(`${stage} install: GET /status works and exposes only contract fields`, async () => {
			const file = join(fixturesDir, 'freevpn', `${stage}.json`);
			const root = asRecord(JSON.parse(readFileSync(file, 'utf8')), file);
			expect(root.module).toBe('freevpn');
			expect(root.stage).toBe(stage);
			const payloads = asRecord(root.payloads, `${file}: payloads`);
			expectNoForbiddenKeys(payloads);
			expect(URL_STATUS in payloads).toBe(true);
			const statusPayload = payloads[URL_STATUS];
			fetchMock.mockResolvedValueOnce(
				new Response(JSON.stringify(statusPayload), {
					status: 200,
					headers: { 'Content-Type': 'application/json' },
				}),
			);
			const status = await getStatus();
			expect(status).toEqual({ module: 'freevpn', ready: true });
			expect(fetchMock.mock.calls.map((call) => call[0])).toEqual([URL_STATUS]);
			expect(fetchMock.mock.calls[0][1]).toBeUndefined();
		});
	}
});
