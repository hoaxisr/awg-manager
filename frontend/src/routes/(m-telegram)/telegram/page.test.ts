// Страница модуля telegram: статус, ModuleDown, исполнитель (только чтение), настройки MTProto/TProxy,
// сохранность черновика при SSE-инвалидации, пользователи, раскрытие ссылок, B38 и сброс.
import '@testing-library/jest-dom/vitest';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, within } from '@testing-library/svelte';
import { tick } from 'svelte';
import { ApiError } from '$lib/api/core';
import { m } from '$lib/i18n';
import type {
	ActionRequest,
	ConfigPatch,
	EnginesResponse,
	LimitsResponse,
	PublicTelegramUser,
	ResetResult,
	RevealResponse,
	TelegramConfig,
	TelegramRuntimeStatus,
	TelegramState,
	TelegramStatus,
} from '$lib/modules/telegram';
import Page from './+page.svelte';

interface Deferred<T> {
	promise: Promise<T>;
	resolve: (v: T) => void;
	reject: (e: unknown) => void;
}
function deferred<T>(): Deferred<T> {
	let resolve!: (v: T) => void;
	let reject!: (e: unknown) => void;
	const promise = new Promise<T>((res, rej) => {
		resolve = res;
		reject = rej;
	});
	return { promise, resolve, reject };
}

const h = vi.hoisted(() => ({
	getStatus: vi.fn<() => Promise<TelegramStatus>>(),
	getState: vi.fn<() => Promise<TelegramState>>(),
	getConfig: vi.fn<() => Promise<TelegramConfig>>(),
	getEngines: vi.fn<() => Promise<EnginesResponse>>(),
	getLimits: vi.fn<() => Promise<LimitsResponse>>(),
	putConfig: vi.fn<(patch: ConfigPatch) => Promise<TelegramConfig>>(),
	postAction: vi.fn<(req: ActionRequest) => Promise<TelegramRuntimeStatus>>(),
	resetTelegram: vi.fn<() => Promise<ResetResult>>(),
	revealUser: vi.fn<(userId: string) => Promise<RevealResponse>>(),
	handlers: new Map<string, (reason?: string) => void>(),
}));

vi.mock('$lib/modules/telegram', async (orig) => ({
	...(await orig<typeof import('$lib/modules/telegram')>()),
	getStatus: h.getStatus,
	getState: h.getState,
	getConfig: h.getConfig,
	getEngines: h.getEngines,
	getLimits: h.getLimits,
	putConfig: h.putConfig,
	postAction: h.postAction,
	resetTelegram: h.resetTelegram,
	revealUser: h.revealUser,
}));
vi.mock('$lib/stores/storeRegistry', async (orig) => ({
	...(await orig<typeof import('$lib/stores/storeRegistry')>()),
	onResourceInvalidated: (key: string, fn: (reason?: string) => void) => {
		h.handlers.set(key, fn);
		return () => {
			h.handlers.delete(key);
		};
	},
}));
// Окружение, которого требует barrel layout (как в соседних page.test.ts).
vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
vi.stubGlobal(
	'ResizeObserver',
	class {
		observe() {}
		unobserve() {}
		disconnect() {}
	},
);
vi.mock('$app/navigation', () => ({ goto: vi.fn() }));
vi.mock('$app/stores', async () => {
	const { readable } = await import('svelte/store');
	return { page: readable({ url: new URL('http://localhost/telegram') }) };
});

import { TELEGRAM_CONFIG_RESOURCE, TELEGRAM_STATUS_RESOURCE } from '$lib/modules/telegram';

function userFixture(overrides: Partial<PublicTelegramUser> = {}): PublicTelegramUser {
	return {
		id: 'u1',
		remark: 'one',
		secretMasked: '********1111',
		enabled: true,
		createdAt: '2026-01-01T00:00:00Z',
		...overrides,
	};
}

function runtimeFixture(overrides: Partial<TelegramRuntimeStatus> = {}): TelegramRuntimeStatus {
	return {
		running: true,
		scenario: 'dual',
		port: 8085,
		directOnline: true,
		rawOnline: false,
		webProxyOnline: true,
		backendOnline: false,
		backendAddr: '127.0.0.1:2398',
		upstreamStatus: 'ok',
		carrierMode: 'websocket',
		publicHost: 'edge.example.com',
		directHost: '127.0.0.1',
		directPort: 8443,
		tlsDomain: 'example.com',
		secretMasked: '********abcdef',
		legacySecretMasked: '',
		legacyActive: false,
		legacyExpiredPendingReconcile: false,
		directWanError: '',
		webProxies: [],
		users: [],
		stats: {
			mtproto: { connectedCount: 2 },
			tproxy: {
				sessionsLive: 1,
				streamsLive: 3,
				backendDialsInFlight: 0,
				pendingBytes: 0,
				pendingItems: 0,
				sessionsCreatedTotal: 5,
				sessionsClosedTotal: 4,
				streamsOpenedTotal: 7,
				streamsRejectedTotal: 0,
				backendDialFailuresTotal: 0,
				bytesUpTotal: 100,
				bytesDownTotal: 200,
				limitHitsTotal: 0,
			},
		},
		...overrides,
	};
}

function stateFixture(overrides: Partial<TelegramState> = {}): TelegramState {
	return {
		module: 'telegram',
		ready: true,
		status: runtimeFixture(),
		transport: {
			webTproxy: 'listening',
			directMtproto: 'listening',
			rawMtproto: 'stopped',
			hostNetwork: 'untouched',
		},
		listeners: [{ id: 'ep-1', listen: '127.0.0.1:8084', admin: '127.0.0.1:8086' }],
		runtimeError: null,
		tproxyGeneration: 3,
		...overrides,
	};
}

function configFixture(overrides: Partial<TelegramConfig> = {}): TelegramConfig {
	return {
		schema: 1,
		enabled: false,
		scenario: 'dual',
		networkPreset: 'static_ip',
		listenPort: 8085,
		adminPort: 8086,
		publicHostname: 'edge.example.com',
		directHost: '127.0.0.1',
		directPort: 8443,
		secretMasked: '********abcdef',
		backend: '127.0.0.1:2398',
		carrierMode: 'websocket',
		upstreamDevice: '',
		upstreams: [],
		coverUpstream: '',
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
		...overrides,
	};
}

function enginesFixture(overrides: Partial<EnginesResponse> = {}): EnginesResponse {
	return {
		mtproto: {
			available: true,
			running: true,
			busy: false,
			saved: false,
			enabled: false,
			info: { direct: '127.0.0.1:8443', raw: null },
			error: null,
		},
		...overrides,
	};
}

function limitsFixture(overrides: Partial<LimitsResponse> = {}): LimitsResponse {
	return {
		totalRamMb: 512,
		lowRam: false,
		webEnabled: true,
		endpoints: [],
		...overrides,
	};
}

function revealFixture(overrides: Partial<RevealResponse> = {}): RevealResponse {
	return {
		userId: 'u1',
		userRemark: 'one',
		directHost: '127.0.0.1',
		directPort: 8443,
		tlsDomain: 'example.com',
		tgUrl: 'tg://proxy?server=127.0.0.1&port=8443&secret=SYNTH-DEMO-REVEAL',
		tmeUrl: 'https://t.me/proxy?server=127.0.0.1&port=8443&secret=SYNTH-DEMO-REVEAL',
		bridgeUrl: '',
		mtproxySecret: 'ddSYNTH-DEMO-REVEAL',
		mtproxyUrl: '',
		mtproxyTmeUrl: '',
		webProxies: [],
		...overrides,
	};
}

async function flush() {
	for (let i = 0; i < 12; i++) {
		await Promise.resolve();
		await tick();
	}
}

const saveButtons = () => screen.getAllByRole('button', { name: m.m_telegram_engine_save() });
const startBtn = () => screen.getByRole('button', { name: m.m_telegram_engine_action_start() });
const stopBtn = () => screen.getByRole('button', { name: m.m_telegram_engine_action_stop() });
const restartBtn = () => screen.getByRole('button', { name: m.m_telegram_engine_action_restart() });
const refreshBtn = () => screen.getByRole('button', { name: m.m_telegram_refresh() });

async function mountPage() {
	const utils = render(Page);
	await flush();
	return utils;
}

function userRow(id: string): HTMLElement {
	const row = screen.getByText(id).closest<HTMLElement>('div.rounded');
	if (!row) throw new Error(`user row ${id} not found`);
	return row;
}

beforeEach(() => {
	window.localStorage.clear();
	window.sessionStorage.clear();
	for (const fn of [
		h.getStatus,
		h.getState,
		h.getConfig,
		h.getEngines,
		h.getLimits,
		h.putConfig,
		h.postAction,
		h.resetTelegram,
		h.revealUser,
	]) {
		fn.mockReset();
	}
	h.handlers.clear();
	h.getStatus.mockResolvedValue({ module: 'telegram', ready: true } satisfies TelegramStatus);
	h.getState.mockResolvedValue(stateFixture());
	h.getConfig.mockResolvedValue(configFixture());
	h.getEngines.mockResolvedValue(enginesFixture());
	h.getLimits.mockResolvedValue(limitsFixture());
	h.putConfig.mockImplementation(async (patch: ConfigPatch) =>
		configFixture({
			enabled: patch.enabled ?? false,
			scenario: patch.scenario ?? 'dual',
			listenPort: patch.listenPort ?? 8085,
			directPort: patch.directPort ?? 8443,
		}),
	);
	h.postAction.mockResolvedValue(runtimeFixture());
	h.resetTelegram.mockResolvedValue({ server: 'telegram', reset: true, warnings: [] });
	h.revealUser.mockResolvedValue(revealFixture());
});

afterEach(cleanup);

describe('telegram page', () => {
	it('shows loading, then module status, runtime state, read-only engine and subscribes to both resources', async () => {
		const d = deferred<TelegramStatus>();
		h.getStatus.mockReturnValueOnce(d.promise);
		render(Page);
		await flush();
		expect(screen.getByText(m.m_telegram_loading())).toBeInTheDocument();
		expect(refreshBtn()).toBeDisabled();
		expect(startBtn()).toBeDisabled();
		expect(stopBtn()).toBeDisabled();
		expect(restartBtn()).toBeDisabled();
		expect(screen.queryByRole('alert')).toBeNull();
		expect([...h.handlers.keys()].sort()).toEqual([TELEGRAM_CONFIG_RESOURCE, TELEGRAM_STATUS_RESOURCE]);

		const body = Object.assign({ module: 'telegram', ready: false }, { secret: 'top-secret' });
		d.resolve(body);
		await flush();
		expect(screen.queryByText(m.m_telegram_loading())).toBeNull();
		expect(screen.getByText(m.m_telegram_status_module())).toBeInTheDocument();
		expect(screen.getByText('telegram')).toBeInTheDocument();
		expect(screen.getByText(m.m_telegram_ready_no())).toBeInTheDocument();
		expect(screen.queryByText('top-secret')).toBeNull();
		expect(screen.getByText(m.m_telegram_engine_status_title())).toBeInTheDocument();
		expect(screen.getAllByText(m.m_telegram_engine_scenario_dual()).length).toBeGreaterThan(0);
		expect(screen.getByText(m.m_telegram_engine_status_connected())).toBeInTheDocument();
		expect(screen.getByText('127.0.0.1:8443')).toBeInTheDocument();
		expect(screen.getByText(m.m_telegram_engine_engine_title())).toBeInTheDocument();
		expect(refreshBtn()).toBeEnabled();
		expect(startBtn()).toBeEnabled();
	});

	it('renders ModuleDown without fake controls when module is absent or stopped and recovers on retry', async () => {
		h.getStatus.mockRejectedValueOnce(new ApiError('module_unavailable', 'down', 503, { state: 'stopped' }));
		await mountPage();
		const alert = screen.getByRole('alert');
		expect(alert).toHaveTextContent(m.module_down_stopped({ title: m.m_telegram_title() }));
		expect(screen.queryByRole('button', { name: m.m_telegram_engine_action_start() })).toBeNull();
		expect(screen.queryByRole('button', { name: m.m_telegram_engine_save() })).toBeNull();

		await fireEvent.click(screen.getByRole('button', { name: m.module_down_retry() }));
		await flush();
		expect(screen.getByText(m.m_telegram_engine_status_title())).toBeInTheDocument();
		expect(startBtn()).toBeEnabled();
	});

	it('failed first load shows error, keeps action buttons disabled and refresh retries', async () => {
		const first = deferred<TelegramStatus>();
		h.getStatus.mockReturnValueOnce(first.promise);
		render(Page);
		first.reject(new Error('boom'));
		await flush();
		expect(screen.getByRole('alert')).toHaveTextContent('boom');
		expect(screen.queryByText(m.m_telegram_loading())).toBeNull();
		expect(screen.queryByText('telegram')).toBeNull();
		expect(startBtn()).toBeDisabled();
		expect(stopBtn()).toBeDisabled();
		expect(restartBtn()).toBeDisabled();
		expect(screen.getByRole('button', { name: m.m_telegram_engine_reset_button() })).toBeDisabled();
		expect(refreshBtn()).toBeEnabled();

		const retry = deferred<TelegramStatus>();
		h.getStatus.mockReturnValueOnce(retry.promise);
		const btn = refreshBtn();
		await fireEvent.click(btn);
		await flush();
		expect(screen.queryByRole('alert')).toBeNull();
		expect(screen.getByText(m.m_telegram_loading())).toBeInTheDocument();
		expect(btn).toBeDisabled();

		retry.resolve({ module: 'telegram', ready: true });
		await flush();
		expect(screen.getByText(m.m_telegram_ready_yes())).toBeInTheDocument();
		expect(screen.queryByText(m.m_telegram_loading())).toBeNull();
		expect(refreshBtn()).toBeEnabled();
	});

	it('refresh replaces status after response and keeps it while pending', async () => {
		await mountPage();
		const next = deferred<TelegramStatus>();
		h.getStatus.mockReturnValueOnce(next.promise);
		const btn = refreshBtn();
		await fireEvent.click(btn);
		await flush();
		expect(btn).toBeDisabled();
		expect(screen.queryByText(m.m_telegram_loading())).toBeNull();
		expect(screen.getByText(m.m_telegram_ready_yes())).toBeInTheDocument();

		h.getStatus.mockResolvedValueOnce({ module: 'telegram', ready: false });
		next.resolve({ module: 'telegram', ready: true });
		await flush();
		expect(screen.getByText(m.m_telegram_ready_yes())).toBeInTheDocument();
		expect(h.getStatus).toHaveBeenCalledTimes(2);
	});

	it('failed refresh keeps previous data and shows error', async () => {
		await mountPage();
		h.getStatus.mockRejectedValueOnce(new ApiError('unavailable', 'core down', 503));
		await fireEvent.click(refreshBtn());
		await flush();
		expect(screen.getByRole('alert')).toHaveTextContent('core down');
		expect(screen.getByText(m.m_telegram_engine_status_title())).toBeInTheDocument();
		expect(refreshBtn()).toBeEnabled();
	});

	it('invalidation refreshes and a late earlier response does not overwrite it', async () => {
		const d1 = deferred<TelegramStatus>();
		h.getStatus.mockReturnValueOnce(d1.promise);
		render(Page);
		await flush();
		const d2 = deferred<TelegramStatus>();
		h.getStatus.mockReturnValueOnce(d2.promise);
		h.handlers.get(TELEGRAM_STATUS_RESOURCE)?.('changed');
		expect(h.getStatus).toHaveBeenCalledTimes(2);
		d2.resolve({ module: 'telegram', ready: true });
		await flush();
		expect(screen.getByText(m.m_telegram_ready_yes())).toBeInTheDocument();

		d1.resolve({ module: 'telegram', ready: false });
		await flush();
		expect(screen.getByText(m.m_telegram_ready_yes())).toBeInTheDocument();
		expect(screen.queryByText(m.m_telegram_ready_no())).toBeNull();
		expect(refreshBtn()).toBeEnabled();
	});

	it('preserves unsaved config and user remark drafts across SSE config invalidation', async () => {
		h.getConfig.mockResolvedValue(configFixture({ listenPort: 8085, users: [userFixture({ remark: 'one' })] }));
		await mountPage();

		const listen = screen.getByLabelText(m.m_telegram_engine_config_listen_port());
		await fireEvent.input(listen, { target: { value: '9191' } });
		const row = within(userRow('u1'));
		const remark = row.getByLabelText(m.m_telegram_engine_user_remark());
		await fireEvent.input(remark, { target: { value: 'draft remark' } });

		h.getConfig.mockResolvedValue(configFixture({ listenPort: 8888, users: [userFixture({ remark: 'server' })] }));
		h.handlers.get(TELEGRAM_CONFIG_RESOURCE)?.('config_changed');
		await flush();

		expect(listen).toHaveValue('9191');
		expect(remark).toHaveValue('draft remark');
	});

	it('shows partial engines error, disables start/restart when executor state is unknown, keeps stop enabled', async () => {
		h.getEngines.mockRejectedValueOnce(new Error('network down'));
		await mountPage();
		expect(screen.getByText(m.m_telegram_engine_status_title())).toBeInTheDocument();
		expect(screen.getByText(m.m_telegram_engine_load_details_error())).toBeInTheDocument();
		expect(screen.getByText(m.m_telegram_engine_engine_missing())).toBeInTheDocument();
		expect(startBtn()).toBeDisabled();
		expect(restartBtn()).toBeDisabled();
		expect(stopBtn()).toBeEnabled();
	});

	it('runs start, stop, restart, restart_web and check_upstreams via the module action API', async () => {
		h.getConfig.mockResolvedValue(configFixture({ enabled: true }));
		await mountPage();
		expect(h.postAction).not.toHaveBeenCalled();

		await fireEvent.click(startBtn());
		await flush();
		expect(h.postAction).toHaveBeenNthCalledWith(1, { action: 'start' });
		await fireEvent.click(stopBtn());
		await flush();
		expect(h.postAction).toHaveBeenNthCalledWith(2, { action: 'stop' });
		await fireEvent.click(restartBtn());
		await flush();
		expect(h.postAction).toHaveBeenNthCalledWith(3, { action: 'restart' });
		await fireEvent.click(screen.getByRole('button', { name: m.m_telegram_engine_action_restart_web() }));
		await flush();
		expect(h.postAction).toHaveBeenNthCalledWith(4, { action: 'restart_web' });
		await fireEvent.click(screen.getByRole('button', { name: m.m_telegram_engine_action_check_upstreams() }));
		await flush();
		expect(h.postAction).toHaveBeenNthCalledWith(5, { action: 'check_upstreams' });
		expect(screen.getByText(m.m_telegram_engine_action_done())).toBeInTheDocument();
		expect(h.getStatus.mock.calls.length).toBeGreaterThan(1);
		// Управление идёт только через штатный /action, а не через /engines/start.
		for (const call of h.postAction.mock.calls) {
			expect(String(call[0].action)).not.toMatch(/^engines/);
		}
	});

	it('shows action failure from the module API', async () => {
		await mountPage();
		h.postAction.mockRejectedValueOnce(new ApiError('telegram.runtime_error', 'engine failed', 500));
		await fireEvent.click(stopBtn());
		await flush();
		expect(screen.getByRole('alert')).toHaveTextContent('engine failed');
		expect(stopBtn()).toBeEnabled();
	});

	it('hides restart_web in direct_fake_tls scenario', async () => {
		h.getConfig.mockResolvedValue(configFixture({ enabled: true, scenario: 'direct_fake_tls' }));
		h.getState.mockResolvedValue(stateFixture({ status: runtimeFixture({ scenario: 'direct_fake_tls' }) }));
		await mountPage();
		expect(screen.queryByRole('button', { name: m.m_telegram_engine_action_restart_web() })).toBeNull();
	});

	it('disables start and restart when MTProto executor is unavailable', async () => {
		h.getEngines.mockResolvedValue(
			enginesFixture({
				mtproto: {
					available: false,
					running: false,
					busy: false,
					saved: false,
					enabled: false,
					info: null,
					error: 'absent',
				},
			}),
		);
		await mountPage();
		expect(startBtn()).toBeDisabled();
		expect(restartBtn()).toBeDisabled();
		expect(stopBtn()).toBeEnabled();
		expect(screen.getByText(m.m_telegram_engine_engine_unavailable())).toBeInTheDocument();
		expect(screen.getByText(m.m_telegram_engine_engine_error_absent())).toBeInTheDocument();
	});

	it('saves config through PUT /config, clears the secret and reports success', async () => {
		const d = deferred<TelegramConfig>();
		h.putConfig.mockReturnValueOnce(d.promise);
		await mountPage();

		const listen = screen.getByLabelText(m.m_telegram_engine_config_listen_port());
		const scenario = screen.getByLabelText(m.m_telegram_engine_config_scenario());
		const secret = screen.getByLabelText(m.m_telegram_engine_config_secret());
		await fireEvent.input(listen, { target: { value: '9090' } });
		await fireEvent.change(scenario, { target: { value: 'cdn_http' } });
		await fireEvent.input(secret, { target: { value: 'SYNTH-SECRET-1' } });

		await fireEvent.click(saveButtons()[0]);
		await flush();
		expect(h.putConfig).toHaveBeenCalledTimes(1);
		const patch = h.putConfig.mock.calls[0][0];
		expect(patch.listenPort).toBe(9090);
		expect(patch.scenario).toBe('cdn_http');
		expect(patch.secret).toBe('SYNTH-SECRET-1');
		expect(patch.networkPreset).toBe('static_ip');
		expect(patch.endpoints).toHaveLength(1);

		d.resolve(configFixture({ listenPort: 9090, scenario: 'cdn_http' }));
		await flush();
		expect(screen.getByText(m.m_telegram_engine_config_saved())).toBeInTheDocument();
		expect(screen.getByLabelText(m.m_telegram_engine_config_secret())).toHaveValue('');
		expect(window.localStorage.length).toBe(0);
		expect(window.location.href).not.toContain('SYNTH-SECRET-1');
	});

	it('validates ports locally and does not call the API', async () => {
		await mountPage();
		const listen = screen.getByLabelText(m.m_telegram_engine_config_listen_port());
		await fireEvent.input(listen, { target: { value: '0' } });
		await fireEvent.click(saveButtons()[0]);
		await flush();
		expect(h.putConfig).not.toHaveBeenCalled();
		expect(screen.getByRole('alert')).toHaveTextContent(m.m_telegram_engine_error_port());
	});

	it('shows config save error and still clears the secret input', async () => {
		await mountPage();
		h.putConfig.mockRejectedValueOnce(new ApiError('telegram.port_conflict', 'port is busy', 400));
		const secret = screen.getByLabelText(m.m_telegram_engine_config_secret());
		await fireEvent.input(secret, { target: { value: 'SYNTH-SECRET-2' } });
		await fireEvent.click(saveButtons()[0]);
		await flush();
		expect(screen.getByRole('alert')).toHaveTextContent('port is busy');
		expect(screen.getByLabelText(m.m_telegram_engine_config_secret())).toHaveValue('');
	});

	it('creates, updates, toggles and deletes users with delete confirmation', async () => {
		h.getConfig.mockImplementation(async () => configFixture({ users: [userFixture()] }));
		await mountPage();

		const createTitle = screen.getByText(m.m_telegram_engine_user_create_title());
		const createBox = createTitle.parentElement;
		if (!createBox) throw new Error('create box missing');
		const create = within(createBox);
		await fireEvent.input(create.getByLabelText(m.m_telegram_engine_user_remark()), {
			target: { value: 'new user' },
		});
		await fireEvent.input(create.getByLabelText(m.m_telegram_engine_user_secret_optional()), {
			target: { value: 'SYNTHNEWSECRET' },
		});
		await fireEvent.click(create.getByRole('button', { name: m.m_telegram_engine_user_create() }));
		await flush();
		expect(h.postAction).toHaveBeenLastCalledWith({
			action: 'create_user',
			remark: 'new user',
			secret: 'SYNTHNEWSECRET',
		});
		expect(create.getByLabelText(m.m_telegram_engine_user_secret_optional())).toHaveValue('');

		const row = within(userRow('u1'));
		await fireEvent.click(row.getByRole('button', { name: m.m_telegram_engine_user_disable() }));
		await flush();
		expect(h.postAction).toHaveBeenLastCalledWith({
			action: 'update_user',
			userId: 'u1',
			enabled: false,
		});

		const rowAgain = within(userRow('u1'));
		await fireEvent.input(rowAgain.getByLabelText(m.m_telegram_engine_user_remark()), {
			target: { value: 'two' },
		});
		await fireEvent.input(rowAgain.getByLabelText(m.m_telegram_engine_user_new_secret()), {
			target: { value: 'SYNTHNEWPASS' },
		});
		await fireEvent.click(rowAgain.getByRole('button', { name: m.m_telegram_engine_save() }));
		await flush();
		expect(h.postAction).toHaveBeenLastCalledWith({
			action: 'update_user',
			userId: 'u1',
			remark: 'two',
			enabled: true,
			secret: 'SYNTHNEWPASS',
		});
		expect(within(userRow('u1')).getByLabelText(m.m_telegram_engine_user_new_secret())).toHaveValue('');

		const rowRegen = within(userRow('u1'));
		await fireEvent.click(rowRegen.getByLabelText(m.m_telegram_engine_user_regenerate_secret()));
		await fireEvent.click(rowRegen.getByRole('button', { name: m.m_telegram_engine_save() }));
		await flush();
		expect(h.postAction).toHaveBeenLastCalledWith({
			action: 'update_user',
			userId: 'u1',
			remark: 'two',
			enabled: true,
			regenerateSecret: true,
		});

		const callsBeforeDelete = h.postAction.mock.calls.length;
		const rowDelete = within(userRow('u1'));
		await fireEvent.click(rowDelete.getByRole('button', { name: m.m_telegram_engine_delete() }));
		expect(h.postAction).toHaveBeenCalledTimes(callsBeforeDelete);
		expect(screen.getByText(m.m_telegram_engine_delete_confirm_text())).toBeInTheDocument();
		await fireEvent.click(rowDelete.getByRole('button', { name: m.m_telegram_engine_cancel() }));
		expect(screen.queryByText(m.m_telegram_engine_delete_confirm_text())).toBeNull();
		expect(h.postAction).toHaveBeenCalledTimes(callsBeforeDelete);

		await fireEvent.click(rowDelete.getByRole('button', { name: m.m_telegram_engine_delete() }));
		await fireEvent.click(rowDelete.getByRole('button', { name: m.m_telegram_engine_delete_confirm() }));
		await flush();
		expect(h.postAction).toHaveBeenLastCalledWith({ action: 'delete_user', userId: 'u1' });
	});

	it('reveals links on demand, hides them and never stores secrets', async () => {
		h.getConfig.mockResolvedValue(configFixture({ users: [userFixture()] }));
		await mountPage();
		expect(screen.queryByText(/SYNTH-DEMO-REVEAL/)).toBeNull();

		const row = within(userRow('u1'));
		await fireEvent.click(row.getByRole('button', { name: m.m_telegram_engine_user_reveal() }));
		await flush();
		expect(h.revealUser).toHaveBeenCalledWith('u1');
		expect(screen.getByText('ddSYNTH-DEMO-REVEAL')).toBeInTheDocument();
		expect(window.localStorage.length).toBe(0);
		expect(window.sessionStorage.length).toBe(0);
		expect(window.location.href).not.toContain('SYNTH-DEMO-REVEAL');

		await fireEvent.click(screen.getByRole('button', { name: m.m_telegram_engine_reveal_hide() }));
		await flush();
		expect(screen.queryByText(/SYNTH-DEMO-REVEAL/)).toBeNull();

		await fireEvent.click(row.getByRole('button', { name: m.m_telegram_engine_user_reveal() }));
		await flush();
		expect(screen.getByText('ddSYNTH-DEMO-REVEAL')).toBeInTheDocument();
		await fireEvent.click(stopBtn());
		await flush();
		expect(screen.queryByText(/SYNTH-DEMO-REVEAL/)).toBeNull();
	});

	it('shows reveal error without arbitrary leak', async () => {
		h.getConfig.mockResolvedValue(configFixture({ users: [userFixture()] }));
		h.revealUser.mockRejectedValueOnce(new ApiError('telegram.rate_limited', 'too often', 429));
		await mountPage();
		const row = within(userRow('u1'));
		await fireEvent.click(row.getByRole('button', { name: m.m_telegram_engine_user_reveal() }));
		await flush();
		expect(screen.getByRole('alert')).toHaveTextContent('too often');
		expect(screen.queryByText(/SYNTH-DEMO-REVEAL/)).toBeNull();
	});

	it('rotates and revokes legacy secret through actions', async () => {
		h.getConfig.mockResolvedValue(configFixture({ legacyActive: true, legacySecretMasked: '****old' }));
		h.getState.mockResolvedValue(
			stateFixture({
				status: runtimeFixture({ legacyActive: true, legacySecretMasked: '****old' }),
			}),
		);
		await mountPage();
		expect(screen.getByText(/\*\*\*\*old/)).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: m.m_telegram_engine_legacy_revoke() }));
		await flush();
		expect(h.postAction).toHaveBeenLastCalledWith({ action: 'revoke_legacy' });
		await fireEvent.click(screen.getByRole('button', { name: m.m_telegram_engine_rotate_secret() }));
		expect(h.postAction).not.toHaveBeenCalledWith({ action: 'rotate_secret' });
		await fireEvent.click(screen.getByRole('button', { name: m.m_telegram_engine_rotate_confirm() }));
		await flush();
		expect(h.postAction).toHaveBeenLastCalledWith({ action: 'rotate_secret' });
	});

	it('confirms factory reset, re-syncs dirty form defaults and reports result or error', async () => {
		await mountPage();
		const listen = screen.getByLabelText(m.m_telegram_engine_config_listen_port());
		await fireEvent.input(listen, { target: { value: '9123' } });

		await fireEvent.click(screen.getByRole('button', { name: m.m_telegram_engine_reset_button() }));
		expect(h.resetTelegram).not.toHaveBeenCalled();
		expect(screen.getByText(m.m_telegram_engine_reset_confirm_text())).toBeInTheDocument();
		await fireEvent.click(screen.getByRole('button', { name: m.m_telegram_engine_cancel() }));
		expect(screen.queryByText(m.m_telegram_engine_reset_confirm_text())).toBeNull();
		expect(h.resetTelegram).not.toHaveBeenCalled();

		await fireEvent.click(screen.getByRole('button', { name: m.m_telegram_engine_reset_button() }));
		await fireEvent.click(screen.getByRole('button', { name: m.m_telegram_engine_reset_confirm() }));
		await flush();
		expect(h.resetTelegram).toHaveBeenCalledTimes(1);
		expect(screen.getByText(m.m_telegram_engine_reset_done())).toBeInTheDocument();
		expect(listen).toHaveValue('8085');

		h.resetTelegram.mockRejectedValueOnce(new ApiError('internal', 'reset failed', 500));
		await fireEvent.click(screen.getByRole('button', { name: m.m_telegram_engine_reset_button() }));
		await fireEvent.click(screen.getByRole('button', { name: m.m_telegram_engine_reset_confirm() }));
		await flush();
		expect(screen.getByRole('alert')).toHaveTextContent('reset failed');
	});

	it('shows low RAM warning and endpoints summary', async () => {
		h.getLimits.mockResolvedValue(limitsFixture({ lowRam: true, totalRamMb: 256 }));
		await mountPage();
		expect(screen.getByText(new RegExp(m.m_telegram_engine_low_ram()))).toBeInTheDocument();
		expect(screen.getByText(/256 MB/)).toBeInTheDocument();
		expect(screen.getAllByText(/edge\.example\.com/).length).toBeGreaterThan(0);
	});

	it('shows the WAN firewall reason panel with loopback fallback and no arbitrary fields', async () => {
		const unsafeStatus = Object.assign(
			runtimeFixture({ directHost: 'mt.example.com', directWanError: 'WAN firewall rule failed' }),
			{ secret: 'LEAK-ME' },
		);
		h.getState.mockResolvedValue(
			stateFixture({
				status: unsafeStatus,
				transport: {
					webTproxy: 'listening',
					directMtproto: 'listening',
					rawMtproto: 'listening',
					hostNetwork: 'wan_error',
				},
			}),
		);
		h.getEngines.mockResolvedValue(
			enginesFixture({
				mtproto: {
					available: true,
					running: true,
					busy: false,
					saved: false,
					enabled: false,
					info: { direct: '127.0.0.1:8443', raw: '127.0.0.1:2398' },
					error: null,
				},
			}),
		);
		await mountPage();
		const panel = screen.getByRole('alert');
		expect(panel).toHaveTextContent(m.m_telegram_engine_wan_title());
		expect(panel).toHaveTextContent(m.m_telegram_engine_wan_loopback_only());
		expect(panel).toHaveTextContent(m.m_telegram_engine_wan_reason());
		expect(panel).toHaveTextContent('WAN firewall rule failed');
		expect(panel).not.toHaveTextContent('LEAK-ME');
		expect(screen.getByText('127.0.0.1:8443')).toBeInTheDocument();
		expect(screen.getByText(m.m_telegram_engine_config_direct_host_hint())).toBeInTheDocument();
	});

	it('hides the WAN reason panel without directWanError', async () => {
		await mountPage();
		expect(screen.queryByRole('alert')).toBeNull();
		expect(screen.queryByText(m.m_telegram_engine_wan_loopback_only())).toBeNull();
		expect(screen.queryByText(m.m_telegram_engine_wan_reason())).toBeNull();
	});
});
