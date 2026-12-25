import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import type {
	CarrierMode,
	ConfigPatch,
	NetworkPreset,
	Scenario,
	TelegramConfig,
	UpstreamHealth,
	UpstreamKind,
	UpstreamPatch,
	WebProxyEndpoint,
} from './api';

export interface EndpointForm {
	id: string;
	hostname: string;
	listenPort: string;
	adminPort: string;
	description: string;
	preset: string;
	carrierMode: string;
	isCdn: boolean;
	enabled: boolean;
	externalBackend: boolean;
	publicUpstream: string;
	basePath: string;
}

export interface UpstreamForm {
	id: string;
	kind: UpstreamKind;
	device: string;
	address: string;
	username: string;
	password: string;
	passwordSet: boolean;
	weight: string;
	enabled: boolean;
}

export interface ConfigForm {
	enabled: boolean;
	scenario: string;
	networkPreset: string;
	listenPort: string;
	adminPort: string;
	publicHostname: string;
	directHost: string;
	directPort: string;
	backend: string;
	carrierMode: string;
	upstreamDevice: string;
	coverUpstream: string;
	tlsDomain: string;
	secret: string;
	endpoints: EndpointForm[];
	upstreams: UpstreamForm[];
}

export interface FormIssue {
	path: string;
	code: 'invalid_port' | 'invalid_weight';
}

export interface PatchResult {
	patch: ConfigPatch;
	issues: FormIssue[];
}

export interface ModuleDownState {
	kind: 'absent' | 'stopped';
	state: string;
}

export const SCENARIO_VALUES: readonly Scenario[] = ['dual', 'direct_fake_tls', 'cdn_http'];
export const PRESET_VALUES: readonly NetworkPreset[] = ['cdn_keendns', 'cdn_static', 'keendns', 'static_ip'];
export const CARRIER_VALUES: readonly CarrierMode[] = ['https', 'https-lanes', 'websocket', 'websocket-lanes'];

export function presetDefaultCarrier(preset: string): CarrierMode | null {
	switch (preset) {
		case 'cdn_keendns':
		case 'cdn_static':
			return 'https-lanes';
		case 'keendns':
		case 'static_ip':
			return 'websocket-lanes';
		default:
			return null;
	}
}

export function blankEndpoint(index: number): EndpointForm {
	return {
		id: `ep-${index + 1}`,
		hostname: '',
		listenPort: String(8084 + index * 3),
		adminPort: String(8086 + index * 3),
		description: '',
		preset: '',
		carrierMode: '',
		isCdn: false,
		enabled: true,
		externalBackend: false,
		publicUpstream: '',
		basePath: '',
	};
}

export function blankUpstream(index: number): UpstreamForm {
	return {
		id: `up-${index + 1}`,
		kind: 'direct',
		device: '',
		address: '',
		username: '',
		password: '',
		passwordSet: false,
		weight: '1',
		enabled: true,
	};
}

export function emptyConfigForm(): ConfigForm {
	return {
		enabled: false,
		scenario: 'dual',
		networkPreset: '',
		listenPort: '8085',
		adminPort: '8086',
		publicHostname: '',
		directHost: '',
		directPort: '8443',
		backend: '127.0.0.1:2398',
		carrierMode: 'websocket',
		upstreamDevice: '',
		coverUpstream: '',
		tlsDomain: '',
		secret: '',
		endpoints: [],
		upstreams: [],
	};
}

export function formFromConfig(cfg: TelegramConfig): ConfigForm {
	return {
		enabled: cfg.enabled,
		scenario: cfg.scenario,
		networkPreset: cfg.networkPreset ?? '',
		listenPort: String(cfg.listenPort),
		adminPort: String(cfg.adminPort),
		publicHostname: cfg.publicHostname,
		directHost: cfg.directHost,
		directPort: String(cfg.directPort),
		backend: cfg.backend,
		carrierMode: cfg.carrierMode,
		upstreamDevice: cfg.upstreamDevice,
		coverUpstream: cfg.coverUpstream,
		tlsDomain: cfg.tlsDomain,
		secret: '',
		endpoints: cfg.endpoints.map((ep) => ({
			id: ep.id,
			hostname: ep.hostname,
			listenPort: String(ep.listenPort),
			adminPort: String(ep.adminPort),
			description: ep.description,
			preset: ep.preset ?? '',
			carrierMode: ep.carrierMode ?? '',
			isCdn: ep.isCdn,
			enabled: ep.enabled,
			externalBackend: ep.externalBackend,
			publicUpstream: ep.publicUpstream,
			basePath: ep.basePath,
		})),
		// Пароль upstream никогда не хранится в PublicConfig: только признак passwordSet.
		upstreams: cfg.upstreams.map((u) => ({
			id: u.id,
			kind: u.kind,
			device: u.device,
			address: u.address,
			username: u.username,
			password: '',
			passwordSet: u.passwordSet,
			weight: String(u.weight),
			enabled: u.enabled,
		})),
	};
}

/** Сравнение снимков формы: защищает несохранённый ввод от затирания при SSE-инвалидации. */
export function configFormEquals(a: ConfigForm, b: ConfigForm): boolean {
	if (
		a.enabled !== b.enabled ||
		a.scenario !== b.scenario ||
		a.networkPreset !== b.networkPreset ||
		a.listenPort !== b.listenPort ||
		a.adminPort !== b.adminPort ||
		a.publicHostname !== b.publicHostname ||
		a.directHost !== b.directHost ||
		a.directPort !== b.directPort ||
		a.backend !== b.backend ||
		a.carrierMode !== b.carrierMode ||
		a.upstreamDevice !== b.upstreamDevice ||
		a.coverUpstream !== b.coverUpstream ||
		a.tlsDomain !== b.tlsDomain ||
		a.secret !== b.secret ||
		a.endpoints.length !== b.endpoints.length ||
		a.upstreams.length !== b.upstreams.length
	) {
		return false;
	}
	for (let i = 0; i < a.endpoints.length; i++) {
		const ae = a.endpoints[i];
		const be = b.endpoints[i];
		if (
			ae.id !== be.id ||
			ae.hostname !== be.hostname ||
			ae.listenPort !== be.listenPort ||
			ae.adminPort !== be.adminPort ||
			ae.description !== be.description ||
			ae.preset !== be.preset ||
			ae.carrierMode !== be.carrierMode ||
			ae.isCdn !== be.isCdn ||
			ae.enabled !== be.enabled ||
			ae.externalBackend !== be.externalBackend ||
			ae.publicUpstream !== be.publicUpstream ||
			ae.basePath !== be.basePath
		) {
			return false;
		}
	}
	for (let i = 0; i < a.upstreams.length; i++) {
		const au = a.upstreams[i];
		const bu = b.upstreams[i];
		if (
			au.id !== bu.id ||
			au.kind !== bu.kind ||
			au.device !== bu.device ||
			au.address !== bu.address ||
			au.username !== bu.username ||
			au.password !== bu.password ||
			au.passwordSet !== bu.passwordSet ||
			au.weight !== bu.weight ||
			au.enabled !== bu.enabled
		) {
			return false;
		}
	}
	return true;
}

function parseScenario(v: string): Scenario {
	switch (v) {
		case 'direct_fake_tls':
		case 'cdn_http':
		case 'dual':
			return v;
		default:
			return 'dual';
	}
}

function parseOptionalPreset(v: string): NetworkPreset | undefined {
	switch (v) {
		case 'cdn_keendns':
		case 'cdn_static':
		case 'keendns':
		case 'static_ip':
			return v;
		default:
			return undefined;
	}
}

function parseCarrier(v: string): CarrierMode {
	switch (v) {
		case 'https':
		case 'https-lanes':
		case 'websocket':
		case 'websocket-lanes':
			return v;
		default:
			return 'websocket';
	}
}

function parseOptionalCarrier(v: string): CarrierMode | undefined {
	switch (v) {
		case 'https':
		case 'https-lanes':
		case 'websocket':
		case 'websocket-lanes':
			return v;
		default:
			return undefined;
	}
}

function parseInteger(raw: string): number | null {
	const trimmed = raw.trim();
	if (!/^[0-9]{1,5}$/.test(trimmed)) return null;
	const n = Number(trimmed);
	return Number.isInteger(n) ? n : null;
}

function parsePort(raw: string, path: string, issues: FormIssue[]): number {
	const n = parseInteger(raw);
	if (n === null || n < 1 || n > 65535) {
		issues.push({ path, code: 'invalid_port' });
		return 0;
	}
	return n;
}

function parseEndpointPort(raw: string, path: string, issues: FormIssue[], allowZero = false): number {
	const n = parseInteger(raw);
	if (n === null || n < (allowZero ? 0 : 1) || n > 65535) {
		issues.push({ path, code: 'invalid_port' });
		return 0;
	}
	return n;
}

function parseWeight(raw: string, path: string, issues: FormIssue[]): number {
	const n = parseInteger(raw);
	if (n === null || n < 1 || n > 65535) {
		issues.push({ path, code: 'invalid_weight' });
		return 1;
	}
	return n;
}

/** Собирает строгий ConfigPatch из формы; пустой секрет никогда не отправляется. */
export function buildConfigPatch(form: ConfigForm, _original: TelegramConfig): PatchResult {
	const issues: FormIssue[] = [];
	const patch: ConfigPatch = {
		enabled: form.enabled,
		scenario: parseScenario(form.scenario),
		listenPort: parsePort(form.listenPort, 'listenPort', issues),
		adminPort: parsePort(form.adminPort, 'adminPort', issues),
		publicHostname: form.publicHostname.trim(),
		directHost: form.directHost.trim(),
		directPort: parsePort(form.directPort, 'directPort', issues),
		backend: form.backend.trim(),
		carrierMode: parseCarrier(form.carrierMode),
		upstreamDevice: form.upstreamDevice.trim(),
		coverUpstream: form.coverUpstream.trim(),
		tlsDomain: form.tlsDomain.trim(),
		endpoints: form.endpoints.map((ep, i): WebProxyEndpoint => {
			const preset = parseOptionalPreset(ep.preset);
			const carrierMode = parseOptionalCarrier(ep.carrierMode);
			return {
				id: ep.id.trim(),
				hostname: ep.hostname.trim(),
				listenPort: parseEndpointPort(ep.listenPort, `endpoints.${i}.listenPort`, issues),
				adminPort: parseEndpointPort(ep.adminPort, `endpoints.${i}.adminPort`, issues, true),
				description: ep.description.trim(),
				...(preset === undefined ? {} : { preset }),
				...(carrierMode === undefined ? {} : { carrierMode }),
				isCdn: ep.isCdn,
				enabled: ep.enabled,
				externalBackend: ep.externalBackend,
				publicUpstream: ep.publicUpstream.trim(),
				basePath: ep.basePath.trim(),
			};
		}),
		upstreams: form.upstreams.map((u, i): UpstreamPatch => {
			const password = u.password === '' ? undefined : u.password;
			return {
				id: u.id.trim(),
				kind: u.kind,
				device: u.device.trim(),
				address: u.address.trim(),
				username: u.username.trim(),
				...(password === undefined ? {} : { password }),
				weight: parseWeight(u.weight, `upstreams.${i}.weight`, issues),
				enabled: u.enabled,
			};
		}),
	};
	const networkPreset = parseOptionalPreset(form.networkPreset);
	if (networkPreset !== undefined) {
		patch.networkPreset = networkPreset;
	} else if (_original.networkPreset !== undefined) {
		patch.networkPreset = '';
	}
	const secret = form.secret.trim();
	if (secret !== '') patch.secret = secret;
	return { patch, issues };
}

/** Отказ первичной загрузки: модуля нет или он не запущен. */
export function moduleDown(e: unknown): ModuleDownState | null {
	if (!(e instanceof ApiError)) return null;
	if (e.code === 'not_found') return { kind: 'absent', state: '' };
	if (e.code === 'module_unavailable') {
		const state = typeof e.details?.state === 'string' ? e.details.state : '';
		return { kind: 'stopped', state };
	}
	return null;
}

/** Безопасный текст ошибки API: произвольные ошибки сети/сервера не показываются. */
export function apiErrorText(e: unknown, fallback: string): string {
	if (e instanceof ApiError) {
		if (e.code === 'invalid_response') return m.m_telegram_invalid_status();
		return e.message.trim() !== '' ? e.message : fallback;
	}
	return fallback;
}

export function engineErrorText(code: string | null): string {
	switch (code) {
		case 'absent':
		case 'unavailable':
		case 'engine_unavailable':
			return m.m_telegram_engine_engine_error_absent();
		case 'not_implemented':
			return m.m_telegram_engine_engine_error_not_implemented();
		case 'port_conflict':
		case 'bind_direct_failed':
		case 'bind_raw_failed':
			return m.m_telegram_engine_engine_error_bind();
		case 'invalid_config':
		case 'invalid_listen':
		case 'invalid_port':
		case 'no_active_secret':
		case 'invalid_user':
		case 'invalid_secret':
			return m.m_telegram_engine_engine_error_config();
		case 'start_failed':
		case 'start_timeout':
		case 'engine_rejected':
		case 'direct_listener_failed':
		case 'raw_listener_failed':
			return m.m_telegram_engine_engine_error_start();
		default:
			return m.m_telegram_engine_engine_error_generic();
	}
}

export function scenarioLabel(v: string): string {
	switch (v) {
		case 'direct_fake_tls':
			return m.m_telegram_engine_scenario_direct_fake_tls();
		case 'cdn_http':
			return m.m_telegram_engine_scenario_cdn_http();
		default:
			return m.m_telegram_engine_scenario_dual();
	}
}

export function presetLabel(v: string): string {
	switch (v) {
		case 'cdn_keendns':
			return m.m_telegram_engine_preset_cdn_keendns();
		case 'cdn_static':
			return m.m_telegram_engine_preset_cdn_static();
		case 'keendns':
			return m.m_telegram_engine_preset_keendns();
		case 'static_ip':
			return m.m_telegram_engine_preset_static_ip();
		default:
			return m.m_telegram_engine_preset_default();
	}
}

export function carrierLabel(v: string): string {
	switch (v) {
		case 'https':
			return m.m_telegram_engine_carrier_https();
		case 'https-lanes':
			return m.m_telegram_engine_carrier_https_lanes();
		case 'websocket':
			return m.m_telegram_engine_carrier_websocket();
		case 'websocket-lanes':
			return m.m_telegram_engine_carrier_websocket_lanes();
		default:
			return v;
	}
}

export function upstreamKindLabel(v: string): string {
	return v === 'socks5' ? 'SOCKS5' : m.m_telegram_engine_upstream_kind_direct();
}

export function upstreamStatusLabel(v: UpstreamHealth): string {
	switch (v) {
		case 'degraded':
			return m.m_telegram_engine_upstream_degraded();
		case 'interface_down':
			return m.m_telegram_engine_upstream_down();
		default:
			return m.m_telegram_engine_upstream_ok();
	}
}

export function transportStateLabel(v: string): string {
	switch (v) {
		case 'listening':
			return m.m_telegram_engine_transport_listening();
		case 'stopped':
			return m.m_telegram_engine_transport_stopped();
		case 'not_implemented':
			return m.m_telegram_engine_transport_not_implemented();
		case 'error':
			return m.m_telegram_engine_transport_error();
		default:
			return v;
	}
}

export function yesNo(v: boolean): string {
	// Отдельные ключи от m_telegram_ready_*: статус модуля остаётся единственным их местом.
	return v ? m.m_telegram_engine_yes() : m.m_telegram_engine_no();
}
