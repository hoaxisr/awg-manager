import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { api } from '$lib/api/client';
import { notifications } from '$lib/stores/notifications';
import type { PreflightResponse, ServerPlanRecord, WizardPlanRequest } from '$lib/types/serverWizard';
import type { TgWebProxyConfig, XrayConfig } from '$lib/types';
import type { XrayRealityState } from '$lib/types/xray';
import ExternalAccessWizard from '../ExternalAccessWizard.svelte';

vi.mock('$lib/api/client', () => ({
	api: {
		getXrayReality: vi.fn(),
		getWizardCapabilities: vi.fn(),
		runWizardPreflight: vi.fn(),
		createWizardPlan: vi.fn(),
		applyWizardPlan: vi.fn(),
		getWizardJob: vi.fn(),
		cancelWizardJob: vi.fn(),
	},
}));
vi.mock('$lib/stores/notifications', () => ({
	notifications: { success: vi.fn(), error: vi.fn(), warning: vi.fn(), info: vi.fn() },
}));

type Job = Awaited<ReturnType<typeof api.getWizardJob>>;

const PREFLIGHT_OK: PreflightResponse = { can_proceed: true, has_warnings: false, checks: [], fingerprint: '' };

let plans = 0;

function tgConfig(over: Partial<TgWebProxyConfig> = {}): TgWebProxyConfig {
	return {
		enabled: true, scenario: 'direct_fake_tls', listen_port: 8085, admin_port: 8086, public_hostname: '',
		direct_host: '203.0.113.10', direct_port: 8443, tls_domain: 'www.google.com', carrier_mode: 'websocket',
		upstream_device: 'direct', secret: '00112233445566778899aabbccddeeff', backend: '127.0.0.1:2398',
		...over,
	};
}

function mount(cfg = tgConfig(), xrayConfig: XrayConfig | null = null) {
	const onclose = vi.fn();
	const view = render(ExternalAccessWizard, {
		props: {
			open: true, initialKind: 'tgwebproxy', onclose,
			initialInput: { xrayConfig, xrayStatus: null, xrayTuning: null, tgConfig: cfg, tgStatus: null, dispatcherConfig: null },
		},
	});
	return { onclose, rerender: view.rerender };
}

const button = (name: string) => screen.queryByRole<HTMLButtonElement>('button', { name });

async function next() {
	await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(false));
	await fireEvent.click(button(m.proxy_wizard_next())!);
}

async function toReview() {
	for (let i = 0; i < 4; i++) await next();
	await waitFor(() => expect(button(m.common_apply())?.disabled).toBe(false));
}

describe('ExternalAccessWizard', () => {
	beforeEach(() => {
		vi.clearAllMocks();
		plans = 0;
		vi.mocked(api.getXrayReality).mockResolvedValue(null as unknown as XrayRealityState);
		vi.mocked(api.getWizardCapabilities).mockResolvedValue({
			egress_options: [{ id: 'direct', kind: 'direct', name: 'WAN', iface: 'direct', available: true }],
		} as unknown as Awaited<ReturnType<typeof api.getWizardCapabilities>>);
		vi.mocked(api.runWizardPreflight).mockResolvedValue(PREFLIGHT_OK);
		vi.mocked(api.createWizardPlan).mockImplementation(
			async (_kind, request: WizardPlanRequest) =>
				({ plan_id: `plan-${++plans}`, request, plan: { summary: '', items: [], restart_required: true, state_fingerprint: '' } }) as unknown as Awaited<ReturnType<typeof api.createWizardPlan>>
		);
		vi.mocked(api.applyWizardPlan).mockResolvedValue({ job_id: 'job-1' });
	});
	afterEach(cleanup);

	// Мутации: убрать jobStopped из finish; не сбрасывать applyPhase или planRecord в backToReview.
	for (const phase of ['failed', 'cancelled', 'recovery_required'] as const) {
		it(`после «${phase}» есть «Закрыть» и «Назад к проверке», повтор идёт с новым планом`, async () => {
			vi.mocked(api.getWizardJob).mockResolvedValue({ id: 'job-1', phase, progress: 40, current_step: '', result_available: false } as unknown as Job);
			const { onclose } = mount();
			await toReview();
			await fireEvent.click(button(m.common_apply())!);
			await waitFor(() => expect(button(m.servers_ext_wiz_back_to_review())).not.toBeNull());
			expect(button(m.servers_wizard_apply_cancel())).toBeNull();

			let resolvePreflight: (r: PreflightResponse) => void = () => {};
			vi.mocked(api.runWizardPreflight).mockReturnValueOnce(new Promise((r) => (resolvePreflight = r)));
			await fireEvent.click(button(m.servers_ext_wiz_back_to_review())!);
			expect(button(m.common_apply())?.disabled).toBe(true); // старый план сброшен сразу
			resolvePreflight(PREFLIGHT_OK);
			await waitFor(() => expect(button(m.common_apply())?.disabled).toBe(false));
			expect(button(m.common_back())).not.toBeNull();
			await fireEvent.click(button(m.common_apply())!);
			await waitFor(() => expect(api.applyWizardPlan).toHaveBeenLastCalledWith('tgwebproxy', 'plan-2'));

			await waitFor(() => expect(button(m.servers_ext_wiz_back_to_review())).not.toBeNull());
			const close = screen.getAllByRole('button', { name: m.common_close() }).filter((b) => !b.classList.contains('modal-close'));
			expect(close).toHaveLength(1);
			await fireEvent.click(close[0]);
			expect(onclose).toHaveBeenCalled();
		});
	}

	// Мутация: не сбрасывать preflight/planRecord в начале prepareStep5Plan.
	it('сбой проверки не оставляет прежний план', async () => {
		mount();
		await toReview();
		await fireEvent.click(button(m.common_back())!);
		vi.mocked(api.runWizardPreflight).mockRejectedValueOnce(new Error('сеть'));
		await next();
		await waitFor(() => expect(api.runWizardPreflight).toHaveBeenCalledTimes(2));
		await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(false));
		expect(button(m.common_apply())).toBeNull(); // остались на прежнем шаге
		await next();
		await waitFor(() => expect(button(m.common_apply())?.disabled).toBe(false));
		await fireEvent.click(button(m.common_apply())!);
		await waitFor(() => expect(api.applyWizardPlan).toHaveBeenCalledWith('tgwebproxy', 'plan-2'));
	});

	// Мутации: убрать $effect или сравнение planKey; не сбрасывать план в начале prepareStep5Plan.
	it('черновик изменился под планом — план строится заново, при сбое «Применить» недоступна', async () => {
		let resolveNet: (s: XrayRealityState) => void = () => {};
		vi.mocked(api.getXrayReality).mockImplementation((refresh) =>
			refresh ? new Promise((r) => (resolveNet = r)) : Promise.resolve(null as unknown as XrayRealityState)
		);
		mount(
			tgConfig({ scenario: 'dual', direct_host: '', public_hostname: 'tg.example.com' }),
			{ connection_way: 'direct', origin_type: 'public_address' } as XrayConfig
		);
		await toReview();
		expect(vi.mocked(api.createWizardPlan).mock.calls[0][1].direct_host).toBe('tg.example.com');

		let rejectPreflight: (e: Error) => void = () => {};
		vi.mocked(api.runWizardPreflight).mockReturnValueOnce(new Promise((_, r) => (rejectPreflight = r)));
		resolveNet({
			settings: { enabled: false }, network: { public_host: '', white_ip: true, gray_ip: false, external_ip: '198.51.100.10' },
		} as unknown as XrayRealityState);
		await waitFor(() => expect(api.runWizardPreflight).toHaveBeenCalledTimes(2));
		expect(button(m.common_apply())?.disabled).toBe(true);
		rejectPreflight(new Error('сеть'));
		await waitFor(() => expect(button(m.common_back())?.disabled).toBe(false));
		expect(button(m.common_apply())?.disabled).toBe(true);

		await fireEvent.click(button(m.common_back())!);
		await next();
		await waitFor(() => expect(api.createWizardPlan).toHaveBeenCalledTimes(2));
		expect(vi.mocked(api.createWizardPlan).mock.calls[1][1].direct_host).toBe('198.51.100.10');
		await waitFor(() => expect(button(m.common_apply())?.disabled).toBe(false));
		await fireEvent.click(button(m.common_apply())!);
		await waitFor(() => expect(api.applyWizardPlan).toHaveBeenCalledWith('tgwebproxy', 'plan-2'));
	});

	// Мутация: показывать ошибку порта только внутри «Дополнительно».
	it('ошибка порта видна при свёрнутом «Дополнительно»', async () => {
		mount(tgConfig({ scenario: 'dual', direct_port: 443, public_hostname: 'tg.example.com' }));
		await next();
		await next();
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain(m.servers_ext_wiz_s3_direct_port_invalid());
		expect(button(m.proxy_wizard_next())?.disabled).toBe(true);
	});

	// Мутации: снять любую из проверок planSeq; не растить planSeq при закрытии.
	for (const stage of ['preflight', 'plan', 'error'] as const) {
		it(`ответ на построение плана (${stage}) после закрытия не трогает новый мастер`, async () => {
			const { rerender } = mount();
			for (let i = 0; i < 3; i++) await next();
			let settle: () => void = () => {};
			if (stage === 'plan') {
				vi.mocked(api.createWizardPlan).mockReturnValueOnce(
					new Promise((r) => (settle = () => r({ plan_id: 'stale', plan: { items: [] } } as unknown as ServerPlanRecord)))
				);
			} else {
				vi.mocked(api.runWizardPreflight).mockReturnValueOnce(
					new Promise((r, reject) => (settle = () => (stage === 'error' ? reject(new Error('поздно')) : r(PREFLIGHT_OK))))
				);
			}
			await next();
			await rerender({ open: false });
			await rerender({ open: true });
			await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(false));
			for (let i = 0; i < 3; i++) await next();
			// Новый мастер строит свой план: прежний ответ не снимает его занятость.
			let resolveNew: (r: PreflightResponse) => void = () => {};
			vi.mocked(api.runWizardPreflight).mockReturnValueOnce(new Promise((r) => (resolveNew = r)));
			await next();
			settle();
			await new Promise((r) => setTimeout(r, 0));
			expect(button(m.common_apply())).toBeNull();
			expect(button(m.proxy_wizard_next())?.disabled).toBe(true);
			expect(notifications.error).not.toHaveBeenCalled();
			resolveNew(PREFLIGHT_OK);
			await waitFor(() => expect(button(m.common_apply())?.disabled).toBe(false));
			await fireEvent.click(button(m.common_apply())!);
			await waitFor(() => expect(api.applyWizardPlan).toHaveBeenCalled());
			expect(vi.mocked(api.applyWizardPlan).mock.calls[0][1]).not.toBe('stale');
		});
	}

	// Мутация: не растить planSeq при закрытии.
	it('поздний план не перебрасывает заново открытый мастер на последний шаг', async () => {
		const { rerender } = mount();
		for (let i = 0; i < 3; i++) await next();
		let resolveOld: (r: PreflightResponse) => void = () => {};
		vi.mocked(api.runWizardPreflight).mockReturnValueOnce(new Promise((r) => (resolveOld = r)));
		await next();
		await rerender({ open: false });
		await rerender({ open: true });
		await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(false));
		resolveOld(PREFLIGHT_OK);
		await new Promise((r) => setTimeout(r, 0));
		expect(button(m.common_apply())).toBeNull();
		expect(api.createWizardPlan).not.toHaveBeenCalled();
	});

	it('не перезаписывает ручной публичный порт VLESS при смене схемы подключения', async () => {
		vi.mocked(api.getWizardCapabilities).mockResolvedValue({
			egress_options: [{ id: 'direct', kind: 'direct', name: 'WAN', iface: 'direct', available: true }],
			keendns: {
				state: 'ready',
				enabled: true,
				domain: 'home.keenetic.pro',
				mode: 'cloud',
				cert_ok: false,
				publications: [],
				wan_ip_private: true,
				ssl_port: 8443,
				ssl_port_cloud_allowed: true,
			},
		} as unknown as Awaited<ReturnType<typeof api.getWizardCapabilities>>);

		render(ExternalAccessWizard, {
			props: {
				open: true,
				initialKind: 'xray',
				onclose: vi.fn(),
				initialInput: {
					xrayConfig: null,
					xrayStatus: null,
					xrayTuning: null,
					tgConfig: null,
					tgStatus: null,
					dispatcherConfig: null,
				},
			},
		});

		// Шаг 1 -> Шаг 2: выбираем «Домен роутера» (direct) -> Шаг 3: порт автоподставился из Keenetic ssl_port=8443.
		await next();
		await fireEvent.click(screen.getByText(m.servers_ext_model_scheme_router_domain()));
		await next();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_ext_wiz_s3_advanced() }));
		const portInput = screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_public_port());
		await waitFor(() => expect(portInput.value).toBe('8443'));

		// Без ручного ввода: переключение на внешний CDN ставит publicPort=443, возврат на direct — снова 8443.
		await fireEvent.click(button(m.common_back())!);
		await fireEvent.click(screen.getByText(m.servers_ext_model_scheme_own_domain()));
		await next();
		expect(screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_public_port()).value).toBe('443');

		await fireEvent.click(button(m.common_back())!);
		await fireEvent.click(screen.getByText(m.servers_ext_model_scheme_router_domain()));
		await next();
		const portDirectAgain = screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_public_port());
		expect(portDirectAgain.value).toBe('8443');

		// Пользователь вручную меняет публичный порт на 2053.
		await fireEvent.input(portDirectAgain, { target: { value: '2053' } });
		expect(portDirectAgain.value).toBe('2053');

		// Возвращаемся на шаг 2, переключаем схему на внешний CDN и обратно на домен роутера.
		await fireEvent.click(button(m.common_back())!);
		await fireEvent.click(screen.getByText(m.servers_ext_model_scheme_own_domain()));
		await fireEvent.click(screen.getByText(m.servers_ext_model_scheme_router_domain()));

		// Возвращаемся на шаг 3 — ручной порт 2053 должен сохраниться.
		await next();
		const portAfter = screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_public_port());
		expect(portAfter.value).toBe('2053');
	});

	it('восстанавливает publicDomain существующей публикации KeenDNS после перехода на внешний CDN и возврата на direct', async () => {
		vi.mocked(api.getWizardCapabilities).mockResolvedValue({
			egress_options: [{ id: 'direct', kind: 'direct', name: 'WAN', iface: 'direct', available: true }],
			keendns: {
				state: 'ready',
				enabled: true,
				domain: 'home.keenetic.pro',
				mode: 'cloud',
				cert_ok: false,
				publications: [
					{
						label: 'tg',
						fqdn: 'tg.home.keenetic.pro',
						upstream_host: '127.0.0.1',
						upstream_port: 9009,
						compatible: true,
					},
				],
				wan_ip_private: true,
				ssl_port: 8443,
				ssl_port_cloud_allowed: true,
			},
		} as unknown as Awaited<ReturnType<typeof api.getWizardCapabilities>>);

		render(ExternalAccessWizard, {
			props: {
				open: true,
				initialKind: 'tgwebproxy',
				onclose: vi.fn(),
				initialInput: {
					xrayConfig: null,
					xrayStatus: null,
					xrayTuning: null,
					tgConfig: null,
					tgStatus: null,
					dispatcherConfig: null,
				},
			},
		});

		// Серый WAN + KeenDNS: мастер стартует в direct + existing publication 'tg'.
		await next();
		await next();
		await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(false));

		// На шаге 3 нажимаем «Перейти на внешний CDN» (очищает publicDomain), вводим CDN-домен,
		// затем возвращаемся на шаг 2 и выбираем direct.
		await fireEvent.click(screen.getByRole('button', { name: m.servers_ext_wiz_kd_switch_ext_cdn({ port: 8443 }) }));
		const cdnInput = screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_ext_phone_addr());
		await fireEvent.input(cdnInput, { target: { value: 'cdn.example.com' } });
		expect(cdnInput.value).toBe('cdn.example.com');

		await fireEvent.click(button(m.common_back())!);
		await fireEvent.click(screen.getByText(m.servers_ext_model_scheme_router_domain()));
		await next();

		// На шаге 3 домен существующей публикации восстановлен (без утечки cdn.example.com) — доходим до шага 5 и проверяем план.
		await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(false));
		await next();
		await next();
		await waitFor(() => expect(api.createWizardPlan).toHaveBeenCalledTimes(1));
		expect(vi.mocked(api.createWizardPlan).mock.calls[0][1].public_domain).toBe('tg.home.keenetic.pro');
	});

	it('сбрасывает отдельный CDN-домен Telegram при возврате из external_https в direct в режиме both', async () => {
		vi.mocked(api.getWizardCapabilities).mockResolvedValue({
			egress_options: [{ id: 'direct', kind: 'direct', name: 'WAN', iface: 'direct', available: true }],
			keendns: {
				state: 'ready',
				enabled: true,
				domain: 'home.keenetic.pro',
				mode: 'cloud',
				cert_ok: false,
				publications: [
					{
						label: 'connect',
						fqdn: 'connect.home.keenetic.pro',
						upstream_host: '127.0.0.1',
						upstream_port: 9009,
						compatible: true,
					},
				],
				wan_ip_private: true,
				ssl_port: 8443,
				ssl_port_cloud_allowed: true,
			},
		} as unknown as Awaited<ReturnType<typeof api.getWizardCapabilities>>);

		render(ExternalAccessWizard, {
			props: {
				open: true,
				initialKind: 'both',
				onclose: vi.fn(),
				initialInput: {
					xrayConfig: null,
					xrayStatus: null,
					xrayTuning: null,
					tgConfig: null,
					tgStatus: null,
					dispatcherConfig: null,
				},
			},
		});

		// Шаг 1 -> шаг 2: выбираем direct -> шаг 3 (существующая публикация KeenDNS).
		await next();
		await fireEvent.click(screen.getByText(m.servers_ext_model_scheme_router_domain()));
		await next();
		await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(false));

		// Переходим на внешний CDN, включаем отдельный домен для Telegram и вводим CDN-адреса.
		await fireEvent.click(screen.getByRole('button', { name: m.servers_ext_wiz_kd_switch_ext_cdn({ port: 8443 }) }));
		const separateTgCheckbox = screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_separate_tg());
		await fireEvent.click(separateTgCheckbox);
		const tgDomainInput = screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_tg_domain());
		await fireEvent.input(tgDomainInput, { target: { value: 'tg.cdn.example.com' } });
		expect(tgDomainInput.value).toBe('tg.cdn.example.com');

		// Возвращаемся на шаг 2 и выбираем direct — отдельный CDN-домен Telegram не должен утечь или заблокировать шаг 3.
		await fireEvent.click(button(m.common_back())!);
		await fireEvent.click(screen.getByText(m.servers_ext_model_scheme_router_domain()));
		await next();

		await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(false));
		await next();
		await next();
		await waitFor(() => expect(api.createWizardPlan).toHaveBeenCalledTimes(1));
		expect(vi.mocked(api.createWizardPlan).mock.calls[0][1].public_domain).toBe('connect.home.keenetic.pro');
		expect(vi.mocked(api.createWizardPlan).mock.calls[0][1].tg_public_domain).toBeUndefined();
	});

	it('переключает origin на https:443 при переходе direct -> external_https без ssl_port в KeenDNS discovery', async () => {
		vi.mocked(api.getWizardCapabilities).mockResolvedValue({
			egress_options: [{ id: 'direct', kind: 'direct', name: 'WAN', iface: 'direct', available: true }],
			keendns: {
				state: 'ready',
				enabled: true,
				domain: 'home.keenetic.pro',
				mode: 'cloud',
				cert_ok: false,
				publications: [
					{
						label: 'tg',
						fqdn: 'tg.home.keenetic.pro',
						upstream_host: '127.0.0.1',
						upstream_port: 9009,
						compatible: true,
					},
				],
				wan_ip_private: true,
			},
		} as unknown as Awaited<ReturnType<typeof api.getWizardCapabilities>>);

		render(ExternalAccessWizard, {
			props: {
				open: true,
				initialKind: 'tgwebproxy',
				onclose: vi.fn(),
				initialInput: {
					xrayConfig: null,
					xrayStatus: null,
					xrayTuning: null,
					tgConfig: null,
					tgStatus: null,
					dispatcherConfig: null,
				},
			},
		});

		// Шаг 1 -> шаг 2 -> шаг 3 (в direct активируется существующая публикация KeenDNS, originScheme остаётся http:9009).
		await next();
		await next();
		await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(false));

		// Возвращаемся на шаг 2 и переключаем схему на внешний CDN (без ssl_port в discovery) -> шаг 3.
		await fireEvent.click(button(m.common_back())!);
		await fireEvent.click(screen.getByText(m.servers_ext_model_scheme_own_domain()));
		await next();

		const cdnInput = screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_ext_phone_addr());
		await fireEvent.input(cdnInput, { target: { value: 'cdn.example.com' } });
		await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(false));

		await next();
		await next();
		await waitFor(() => expect(api.createWizardPlan).toHaveBeenCalledTimes(1));
		expect(vi.mocked(api.createWizardPlan).mock.calls[0][1].origin_scheme).toBe('https');
		expect(vi.mocked(api.createWizardPlan).mock.calls[0][1].origin_port).toBe(443);
	});

	it('сбрасывает скрытый отдельный CDN-домен Telegram при переключении external_https -> direct в manual-режиме both', async () => {
		vi.mocked(api.getWizardCapabilities).mockResolvedValue({
			egress_options: [{ id: 'direct', kind: 'direct', name: 'WAN', iface: 'direct', available: true }],
			keendns: {
				state: 'ready',
				enabled: true,
				domain: 'home.keenetic.pro',
				mode: 'direct',
				cert_ok: true,
				publications: [],
				wan_ip_private: false,
				ssl_port: 443,
				ssl_port_cloud_allowed: true,
			},
		} as unknown as Awaited<ReturnType<typeof api.getWizardCapabilities>>);

		render(ExternalAccessWizard, {
			props: {
				open: true,
				initialKind: 'both',
				onclose: vi.fn(),
				initialInput: {
					xrayConfig: null,
					xrayStatus: null,
					xrayTuning: null,
					tgConfig: null,
					tgStatus: null,
					dispatcherConfig: null,
				},
			},
		});

		// Шаг 1 -> шаг 2 (external_https) -> шаг 3: переходим в manual, вводим два CDN-домена.
		await next();
		await fireEvent.click(screen.getByText(m.servers_ext_model_scheme_own_domain()));
		await next();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_ext_wiz_kd_manual() }));
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_ext_phone_addr()), {
			target: { value: 'vless.cdn.example.com' },
		});
		await fireEvent.click(screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_separate_tg()));
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_tg_domain()), {
			target: { value: 'tg.cdn.example.com' },
		});

		// Возвращаемся на шаг 2 и переключаем схему на direct -> manual домен, отдельный CDN-домен Telegram сброшен.
		await fireEvent.click(button(m.common_back())!);
		await fireEvent.click(screen.getByText(m.servers_ext_model_scheme_router_domain()));
		await next();
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_phone_addr()), {
			target: { value: 'connect.home.keenetic.pro' },
		});

		await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(false));
		await next();
		await next();
		await waitFor(() => expect(api.createWizardPlan).toHaveBeenCalledTimes(1));
		expect(vi.mocked(api.createWizardPlan).mock.calls[0][1].connection_way).toBe('direct');
		expect(vi.mocked(api.createWizardPlan).mock.calls[0][1].public_domain).toBe('connect.home.keenetic.pro');
		expect(vi.mocked(api.createWizardPlan).mock.calls[0][1].tg_public_domain).toBeUndefined();
	});

	it('в Edit Mode различает стандартные порты схемы и ручной порт VLESS при смене direct <-> external_https', async () => {
		const kdCaps = {
			egress_options: [{ id: 'direct', kind: 'direct', name: 'WAN', iface: 'direct', available: true }],
			keendns: {
				state: 'ready',
				enabled: true,
				domain: 'home.keenetic.pro',
				mode: 'cloud',
				cert_ok: false,
				publications: [],
				wan_ip_private: true,
				ssl_port: 8443,
				ssl_port_cloud_allowed: true,
			},
		} as unknown as Awaited<ReturnType<typeof api.getWizardCapabilities>>;
		vi.mocked(api.getWizardCapabilities).mockResolvedValue(kdCaps);

		// 1) Сохранённый direct:8443 (совпадает с ssl_port Keenetic) -> смена на external_https сбрасывает на 443.
		const first = render(ExternalAccessWizard, {
			props: {
				open: true,
				initialKind: 'xray',
				onclose: vi.fn(),
				initialInput: {
					xrayConfig: {
						enabled: true,
						connection_way: 'direct',
						public_domain: 'connect.home.keenetic.pro',
						public_port: 8443,
						listen_port: 9008,
						dispatcher_port: 9009,
						path: '/cdn-bridge/',
						clients: [{ id: 'uuid-1', remark: 'Phone', enabled: true }],
					} as unknown as XrayConfig,
					xrayStatus: null,
					xrayTuning: null,
					tgConfig: null,
					tgStatus: null,
					dispatcherConfig: null,
				},
			},
		});
		await next();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_ext_wiz_s2_change_scheme() }));
		await fireEvent.click(screen.getByText(m.servers_ext_model_scheme_own_domain()));
		await next();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_ext_wiz_s3_advanced() }));
		expect(screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_public_port()).value).toBe('443');
		first.unmount();

		// 2) Сохранённый external_https:443 -> смена на direct + create KeenDNS автоподставляет ssl_port=8443.
		const second = render(ExternalAccessWizard, {
			props: {
				open: true,
				initialKind: 'xray',
				onclose: vi.fn(),
				initialInput: {
					xrayConfig: {
						enabled: true,
						connection_way: 'external_https',
						public_domain: 'cdn.example.com',
						public_port: 443,
						listen_port: 9008,
						dispatcher_port: 9009,
						path: '/cdn-bridge/',
						clients: [{ id: 'uuid-1', remark: 'Phone', enabled: true }],
					} as unknown as XrayConfig,
					xrayStatus: null,
					xrayTuning: null,
					tgConfig: null,
					tgStatus: null,
					dispatcherConfig: null,
				},
			},
		});
		await next();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_ext_wiz_s2_change_scheme() }));
		await fireEvent.click(screen.getByText(m.servers_ext_model_scheme_router_domain()));
		await next();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_ext_wiz_kd_create() }));
		await fireEvent.click(screen.getByRole('button', { name: m.servers_ext_wiz_s3_advanced() }));
		expect(screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_public_port()).value).toBe('8443');
		second.unmount();

		// 3) Сохранённый кастомный порт 2053 сохраняется при смене direct <-> external_https.
		render(ExternalAccessWizard, {
			props: {
				open: true,
				initialKind: 'xray',
				onclose: vi.fn(),
				initialInput: {
					xrayConfig: {
						enabled: true,
						connection_way: 'direct',
						public_domain: 'connect.home.keenetic.pro',
						public_port: 2053,
						listen_port: 9008,
						dispatcher_port: 9009,
						path: '/cdn-bridge/',
						clients: [{ id: 'uuid-1', remark: 'Phone', enabled: true }],
					} as unknown as XrayConfig,
					xrayStatus: null,
					xrayTuning: null,
					tgConfig: null,
					tgStatus: null,
					dispatcherConfig: null,
				},
			},
		});
		await next();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_ext_wiz_s2_change_scheme() }));
		await fireEvent.click(screen.getByText(m.servers_ext_model_scheme_own_domain()));
		await fireEvent.click(screen.getByText(m.servers_ext_model_scheme_router_domain()));
		await next();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_ext_wiz_s3_advanced() }));
		expect(screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_public_port()).value).toBe('2053');
	});
});
