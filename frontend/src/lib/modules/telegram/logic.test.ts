// @vitest-environment node
import { describe, expect, it } from 'vitest';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import type { TelegramConfig } from './api';
import {
	apiErrorText,
	blankEndpoint,
	blankUpstream,
	buildConfigPatch,
	configFormEquals,
	emptyConfigForm,
	engineErrorText,
	formFromConfig,
	moduleDown,
	presetDefaultCarrier,
	scenarioLabel,
} from './logic';

function sampleConfig(): TelegramConfig {
	return {
		schema: 1,
		enabled: false,
		scenario: 'dual',
		listenPort: 8085,
		adminPort: 8086,
		publicHostname: 'edge.example.com',
		directHost: '127.0.0.1',
		directPort: 8443,
		secretMasked: '********abcdef',
		backend: '127.0.0.1:2398',
		carrierMode: 'websocket',
		upstreamDevice: '',
		coverUpstream: '',
		upstreams: [
			{
				id: 'up-1',
				kind: 'socks5',
				device: '',
				address: '127.0.0.1:1080',
				username: 'user',
				passwordSet: true,
				weight: 2,
				enabled: true,
			},
		],
		tlsDomain: 'example.com',
		legacyActive: false,
		legacySecretMasked: '',
		endpoints: [
			{
				id: 'ep-1',
				hostname: 'edge.example.com',
				listenPort: 8084,
				adminPort: 8086,
				description: '',
				preset: 'static_ip',
				carrierMode: 'websocket-lanes',
				isCdn: false,
				enabled: true,
				externalBackend: false,
				publicUpstream: '',
				basePath: '',
			},
		],
		users: [],
	};
}

describe('telegram config form logic', () => {
	it('formFromConfig never copies secrets and starts with empty secret fields', () => {
		const form = formFromConfig(sampleConfig());
		expect(form.secret).toBe('');
		expect(form.upstreams[0].password).toBe('');
		expect(form.upstreams[0].passwordSet).toBe(true);
		expect(form.endpoints[0].preset).toBe('static_ip');
		expect(form.listenPort).toBe('8085');
		expect(form.coverUpstream).toBe('');
	});

	it('configFormEquals detects clean vs dirty forms including secrets and nested rows', () => {
		const a = formFromConfig(sampleConfig());
		const b = formFromConfig(sampleConfig());
		expect(configFormEquals(a, b)).toBe(true);

		b.listenPort = '9090';
		expect(configFormEquals(a, b)).toBe(false);
		b.listenPort = '8085';

		b.secret = 'draft-secret';
		expect(configFormEquals(a, b)).toBe(false);
		b.secret = '';

		b.endpoints[0].hostname = 'other.example.com';
		expect(configFormEquals(a, b)).toBe(false);
		b.endpoints[0].hostname = 'edge.example.com';

		b.upstreams[0].password = 'draft-pass';
		expect(configFormEquals(a, b)).toBe(false);
	});

	it('buildConfigPatch omits empty secret and preserves saved upstream password', () => {
		const original = sampleConfig();
		const form = formFromConfig(original);
		const { patch, issues } = buildConfigPatch(form, original);
		expect(issues).toEqual([]);
		expect(patch).not.toHaveProperty('secret');
		expect(patch.networkPreset).toBeUndefined();
		expect(patch.upstreams).toEqual([
			{
				id: 'up-1',
				kind: 'socks5',
				device: '',
				address: '127.0.0.1:1080',
				username: 'user',
				weight: 2,
				enabled: true,
			},
		]);
		expect(patch.upstreams?.[0]).not.toHaveProperty('password');
		expect(patch.endpoints?.[0].preset).toBe('static_ip');
		expect(patch.endpoints?.[0].listenPort).toBe(8084);
	});

	it('buildConfigPatch trims and includes non-empty secret and passwords', () => {
		const original = sampleConfig();
		const form = formFromConfig(original);
		form.secret = '  new-secret  ';
		form.upstreams[0].password = '  pass  ';
		form.networkPreset = 'keendns';
		form.directHost = ' 0.0.0.0 ';
		form.endpoints[0].publicUpstream = ' http://127.0.0.1:9000 ';
		const { patch, issues } = buildConfigPatch(form, original);
		expect(issues).toEqual([]);
		expect(patch.secret).toBe('new-secret');
		expect(patch.upstreams?.[0].password).toBe('  pass  ');
		expect(patch.networkPreset).toBe('keendns');
		expect(patch.directHost).toBe('0.0.0.0');
		expect(patch.endpoints?.[0].publicUpstream).toBe('http://127.0.0.1:9000');
	});

	it('reports invalid ports and weights', () => {
		const original = sampleConfig();
		const form = formFromConfig(original);
		form.listenPort = '0';
		form.directPort = 'abc';
		form.endpoints[0].listenPort = '70000';
		form.upstreams[0].weight = '0';
		const { issues } = buildConfigPatch(form, original);
		expect(issues.map((i) => i.path)).toEqual([
			'listenPort',
			'directPort',
			'endpoints.0.listenPort',
			'upstreams.0.weight',
		]);
		expect(issues.at(-1)?.code).toBe('invalid_weight');
	});

	it('allows zero admin port for endpoint with external backend', () => {
		const original = sampleConfig();
		const form = formFromConfig(original);
		const ep = blankEndpoint(1);
		ep.adminPort = '0';
		ep.externalBackend = true;
		form.endpoints = [ep];
		const { issues } = buildConfigPatch(form, original);
		expect(issues).toEqual([]);
	});

	it('supports blank endpoint and upstream templates', () => {
		const ep = blankEndpoint(2);
		expect(ep.id).toBe('ep-3');
		expect(ep.listenPort).toBe('8090');
		expect(ep.adminPort).toBe('8092');
		const up = blankUpstream(0);
		expect(up.id).toBe('up-1');
		expect(up.weight).toBe('1');
		expect(emptyConfigForm().endpoints).toEqual([]);
	});

	it('buildConfigPatch explicitly clears networkPreset when reset to empty', () => {
		const original = { ...sampleConfig(), networkPreset: 'keendns' as const };
		const form = formFromConfig(original);
		form.networkPreset = '';
		const { patch, issues } = buildConfigPatch(form, original);
		expect(issues).toEqual([]);
		expect(patch.networkPreset).toBe('');
	});

	it('presetDefaultCarrier maps presets', () => {
		expect(presetDefaultCarrier('cdn_keendns')).toBe('https-lanes');
		expect(presetDefaultCarrier('cdn_static')).toBe('https-lanes');
		expect(presetDefaultCarrier('keendns')).toBe('websocket-lanes');
		expect(presetDefaultCarrier('static_ip')).toBe('websocket-lanes');
		expect(presetDefaultCarrier('')).toBeNull();
	});

	it('formFromConfig preserves coverUpstream so saving does not wipe it', () => {
		const original = { ...sampleConfig(), coverUpstream: 'http://127.0.0.1:9000' };
		const form = formFromConfig(original);
		expect(form.coverUpstream).toBe('http://127.0.0.1:9000');
		const { patch, issues } = buildConfigPatch(form, original);
		expect(issues).toEqual([]);
		expect(patch.coverUpstream).toBe('http://127.0.0.1:9000');
	});

	it('classifies ModuleDown states from core proxy errors', () => {
		expect(moduleDown(new ApiError('not_found', 'missing', 404))).toEqual({ kind: 'absent', state: '' });
		expect(moduleDown(new ApiError('module_unavailable', 'down', 503, { state: 'failed' }))).toEqual({
			kind: 'stopped',
			state: 'failed',
		});
		expect(moduleDown(new ApiError('unavailable', 'busy', 503))).toBeNull();
		expect(moduleDown(new Error('network'))).toBeNull();
	});

	it('maps errors without leaking arbitrary text or raw engine codes', () => {
		expect(apiErrorText(new TypeError('Failed to fetch secret'), 'fallback')).toBe('fallback');
		expect(apiErrorText(new ApiError('invalid_response', 'raw', 200), 'fallback')).toBe(
			m.m_telegram_invalid_status(),
		);
		expect(apiErrorText(new ApiError('telegram.port_conflict', 'port is busy', 400), 'fallback')).toBe(
			'port is busy',
		);
		expect(engineErrorText('absent')).toBe(m.m_telegram_engine_engine_error_absent());
		expect(engineErrorText('engine_unavailable')).toBe(m.m_telegram_engine_engine_error_absent());
		expect(engineErrorText('bind_direct_failed')).toBe(m.m_telegram_engine_engine_error_bind());
		expect(engineErrorText('bind_raw_failed')).toBe(m.m_telegram_engine_engine_error_bind());
		expect(engineErrorText('port_conflict')).toBe(m.m_telegram_engine_engine_error_bind());
		expect(engineErrorText('invalid_config')).toBe(m.m_telegram_engine_engine_error_config());
		expect(engineErrorText('no_active_secret')).toBe(m.m_telegram_engine_engine_error_config());
		expect(engineErrorText('start_timeout')).toBe(m.m_telegram_engine_engine_error_start());
		expect(engineErrorText('direct_listener_failed')).toBe(m.m_telegram_engine_engine_error_start());
		expect(engineErrorText('raw_listener_failed')).toBe(m.m_telegram_engine_engine_error_start());
		expect(engineErrorText('engine_rejected')).toBe(m.m_telegram_engine_engine_error_start());
		expect(engineErrorText('engine_error')).toBe(m.m_telegram_engine_engine_error_generic());
		expect(engineErrorText('unknown-code')).toBe(m.m_telegram_engine_engine_error_generic());
		expect(scenarioLabel('direct_fake_tls')).toBe(m.m_telegram_engine_scenario_direct_fake_tls());
	});
});
