import { describe, expect, it } from 'vitest';
import {
	emptyFindJunkStatus,
	defaultAwgParams,
	type FindJunkStatus,
	type JunkAttempt,
} from './api';
import {
	JUNK_ATTEMPTS_DISPLAY_LIMIT,
	SCAN_HITS_DISPLAY_LIMIT,
	boundedDisplayText,
	buildFindJunkRequest,
	buildScanRequest,
	canApplyFindJunk,
	defaultFindJunkFormInput,
	defaultScanFormInput,
	usableJunkAttempt,
	validateIfnameInput,
	visibleJunkAttempts,
} from './scannerForms';

function attempt(over: Partial<JunkAttempt> = {}): JunkAttempt {
	return {
		attempt: 1,
		awg: defaultAwgParams(),
		profile: 'quic_initial',
		domain: 'example.com',
		working: 10,
		scanned: 10,
		total: 10,
		pct: 100,
		avgPingMs: 40,
		durationMs: 2500,
		incomplete: false,
		goodEnough: true,
		...over,
	};
}

function junkStatus(over: Partial<FindJunkStatus> = {}): FindJunkStatus {
	return { ...emptyFindJunkStatus(), ...over };
}

describe('scannerForms scan request builder', () => {
	it('builds a default bounded scan request', () => {
		const form = defaultScanFormInput();
		const built = buildScanRequest(form);
		expect(built).toEqual({
			ok: true,
			value: {
				filters: {
					protocol: 'awg',
					excludeColos: ['DME', 'LED'],
					allowedCountries: [],
					maxRttMs: 0,
					requireTelegram: false,
					maxCandidates: 0,
					ports: [],
					adaptive: false,
					searchSeconds: 0,
				},
				maxHits: 20,
				maxCandidates: 0,
				timeoutMs: 1500,
				endpoints: [],
				ifname: '',
			},
		});
		expect(defaultScanFormInput()).not.toBe(defaultScanFormInput());
	});

	it('parses filters, endpoints and interface name', () => {
		const form = {
			...defaultScanFormInput(),
			filters: {
				...defaultScanFormInput().filters,
				protocol: 'wg' as const,
				excludeColos: ' dme, led ',
				allowedCountries: 'nl de',
				maxRttMs: '250',
				ports: '443, 2408',
				requireTelegram: true,
			},
			maxHits: ' 50 ',
			maxCandidates: '1200',
			timeoutMs: '2000',
			endpoints: '198.51.100.1:2408, 198.51.100.2:2408\n198.51.100.1:2408',
			ifname: ' eth0 ',
		};
		const built = buildScanRequest(form);
		expect(built.ok).toBe(true);
		if (!built.ok) return;
		expect(built.value.filters).toMatchObject({
			protocol: 'wg',
			excludeColos: ['DME', 'LED'],
			allowedCountries: ['NL', 'DE'],
			maxRttMs: 250,
			ports: [443, 2408],
			requireTelegram: true,
			adaptive: false,
			searchSeconds: 0,
		});
		expect(built.value.maxHits).toBe(50);
		expect(built.value.maxCandidates).toBe(1200);
		expect(built.value.timeoutMs).toBe(2000);
		expect(built.value.endpoints).toEqual(['198.51.100.1:2408', '198.51.100.2:2408']);
		expect(built.value.ifname).toBe('eth0');
	});

	it('validates limits and falls back to backend defaults for empty optional fields', () => {
		const base = defaultScanFormInput();
		expect(buildScanRequest({ ...base, maxHits: '0' })).toEqual({
			ok: false,
			code: 'scan_max_hits_invalid',
		});
		expect(buildScanRequest({ ...base, maxHits: '101' })).toEqual({
			ok: false,
			code: 'scan_max_hits_invalid',
		});
		expect(buildScanRequest({ ...base, maxHits: '' })).toEqual({
			ok: false,
			code: 'scan_max_hits_invalid',
		});
		expect(buildScanRequest({ ...base, maxCandidates: '20001' })).toEqual({
			ok: false,
			code: 'scan_max_candidates_invalid',
		});
		const emptyOptional = buildScanRequest({
			...base,
			maxCandidates: '',
			timeoutMs: '',
		});
		expect(emptyOptional.ok && emptyOptional.value.maxCandidates).toBe(0);
		expect(emptyOptional.ok && emptyOptional.value.timeoutMs).toBe(0);
		expect(buildScanRequest({ ...base, timeoutMs: '99' })).toEqual({
			ok: false,
			code: 'scan_timeout_invalid',
		});
		expect(buildScanRequest({ ...base, timeoutMs: '30001' })).toEqual({
			ok: false,
			code: 'scan_timeout_invalid',
		});
		expect(buildScanRequest({ ...base, timeoutMs: '100' }).ok).toBe(true);
	});

	it('rejects invalid filters, endpoints and interface names', () => {
		const base = defaultScanFormInput();
		expect(
			buildScanRequest({ ...base, filters: { ...base.filters, maxRttMs: 'bad' } }),
		).toEqual({ ok: false, code: 'scan_filters_invalid' });
		expect(buildScanRequest({ ...base, endpoints: '198.51.100.1:2408, bad' })).toEqual({
			ok: false,
			code: 'scan_endpoint_invalid',
		});
		expect(validateIfnameInput('eth0')).toBe('eth0');
		expect(validateIfnameInput('')).toBe('');
		expect(validateIfnameInput('bad/if')).toBeNull();
		expect(validateIfnameInput('x'.repeat(16))).toBeNull();
		expect(buildScanRequest({ ...base, ifname: 'bad/if' })).toEqual({
			ok: false,
			code: 'ifname_invalid',
		});
		const many = Array.from(
			{ length: 20_001 },
			(_, i) => `10.0.${Math.floor(i / 254)}.${(i % 254) + 1}:2408`,
		).join('\n');
		expect(buildScanRequest({ ...base, endpoints: many })).toEqual({
			ok: false,
			code: 'scan_endpoints_too_many',
		});
	});

	it('keeps display bounds explicit', () => {
		expect(SCAN_HITS_DISPLAY_LIMIT).toBe(50);
		expect(JUNK_ATTEMPTS_DISPLAY_LIMIT).toBe(20);
	});
});

describe('scannerForms find-junk request builder', () => {
	it('builds default and normalized find-junk requests', () => {
		expect(buildFindJunkRequest(defaultFindJunkFormInput())).toEqual({
			ok: true,
			value: {
				i1Profile: 'random',
				hostPreset: '',
				domains: '',
				maxAttempts: 10,
				thresholdPct: 95,
				perSubnet: 2,
				ifname: '',
				autoApply: false,
			},
		});
		const built = buildFindJunkRequest({
			i1Profile: ' DNS ',
			hostPreset: ' CDN ',
			domains: ' Example.COM, example.org. ',
			maxAttempts: '30',
			thresholdPct: '100',
			perSubnet: '5',
			ifname: 'ppp0',
			autoApply: true,
		});
		expect(built).toEqual({
			ok: true,
			value: {
				i1Profile: 'dns',
				hostPreset: 'cdn',
				domains: 'example.com, example.org',
				maxAttempts: 30,
				thresholdPct: 100,
				perSubnet: 5,
				ifname: 'ppp0',
				autoApply: true,
			},
		});
		const custom = buildFindJunkRequest({
			...defaultFindJunkFormInput(),
			domains: 'example.com',
		});
		expect(custom.ok && custom.value.hostPreset).toBe('custom');
	});

	it('validates find-junk form bounds', () => {
		const base = defaultFindJunkFormInput();
		expect(buildFindJunkRequest({ ...base, i1Profile: 'weird' })).toEqual({
			ok: false,
			code: 'junk_i1_invalid',
		});
		expect(buildFindJunkRequest({ ...base, hostPreset: 'weird' })).toEqual({
			ok: false,
			code: 'junk_host_preset_invalid',
		});
		expect(buildFindJunkRequest({ ...base, domains: 'localhost' })).toEqual({
			ok: false,
			code: 'junk_domains_invalid',
		});
		expect(buildFindJunkRequest({ ...base, maxAttempts: '0' })).toEqual({
			ok: false,
			code: 'junk_attempts_invalid',
		});
		expect(buildFindJunkRequest({ ...base, maxAttempts: '31' })).toEqual({
			ok: false,
			code: 'junk_attempts_invalid',
		});
		expect(buildFindJunkRequest({ ...base, thresholdPct: '49' })).toEqual({
			ok: false,
			code: 'junk_threshold_invalid',
		});
		expect(buildFindJunkRequest({ ...base, thresholdPct: '101' })).toEqual({
			ok: false,
			code: 'junk_threshold_invalid',
		});
		expect(buildFindJunkRequest({ ...base, perSubnet: '0' })).toEqual({
			ok: false,
			code: 'junk_per_subnet_invalid',
		});
		expect(buildFindJunkRequest({ ...base, perSubnet: '6' })).toEqual({
			ok: false,
			code: 'junk_per_subnet_invalid',
		});
		expect(buildFindJunkRequest({ ...base, ifname: 'bad/if' })).toEqual({
			ok: false,
			code: 'ifname_invalid',
		});
	});
});

describe('scannerForms find-junk result selection', () => {
	it('marks only usable completed attempts as applicable', () => {
		expect(usableJunkAttempt(attempt())).toBe(true);
		expect(usableJunkAttempt(attempt({ incomplete: true }))).toBe(false);
		expect(usableJunkAttempt(attempt({ total: 0 }))).toBe(false);
		expect(usableJunkAttempt(attempt({ working: 0 }))).toBe(false);
		const running = junkStatus({ runId: 1, running: true, attempts: [attempt()] });
		expect(canApplyFindJunk(running, attempt())).toBe(false);
		const ready = junkStatus({ runId: 1, attempts: [attempt()], applied: false });
		expect(canApplyFindJunk(ready, attempt())).toBe(true);
		expect(canApplyFindJunk(ready, attempt({ incomplete: true }))).toBe(false);
		const noRun = junkStatus({ runId: 0, attempts: [attempt()] });
		expect(canApplyFindJunk(noRun, attempt())).toBe(false);
		const applied = junkStatus({ runId: 1, attempts: [attempt({ attempt: 2 })], applied: true, appliedAttempt: 2 });
		expect(canApplyFindJunk(applied, attempt({ attempt: 2 }))).toBe(false);
		expect(canApplyFindJunk(applied, attempt({ attempt: 1 }))).toBe(true);
	});

	it('bounds attempts while keeping the best one visible', () => {
		const attempts = Array.from({ length: 25 }, (_, i) => attempt({ attempt: i + 1 }));
		const status = junkStatus({ attempts, best: attempts[0] });
		const visible = visibleJunkAttempts(status, 5);
		expect(visible.items.map((a) => a.attempt)).toEqual([1, 22, 23, 24, 25]);
		expect(visible.hidden).toBe(20);
		const small = visibleJunkAttempts(junkStatus({ attempts: attempts.slice(0, 3), best: attempts[2] }), 5);
		expect(small.items.map((a) => a.attempt)).toEqual([1, 2, 3]);
		expect(small.hidden).toBe(0);
		const current = visibleJunkAttempts(junkStatus({ attempts, best: attempts[24] }), 5);
		expect(current.items.map((a) => a.attempt)).toEqual([21, 22, 23, 24, 25]);
		expect(current.hidden).toBe(20);
		const single = visibleJunkAttempts(junkStatus({ attempts, best: attempts[0] }), 1);
		expect(single.items.map((a) => a.attempt)).toEqual([1]);
		expect(single.hidden).toBe(24);
	});

	it('bounds server status text for display', () => {
		expect(boundedDisplayText('  one\n two\tthree  ')).toBe('one two three');
		expect(boundedDisplayText('')).toBe('');
		const long = boundedDisplayText('x'.repeat(500), 50);
		expect(Array.from(long)).toHaveLength(50);
		expect(long.endsWith('…')).toBe(true);
	});
});
