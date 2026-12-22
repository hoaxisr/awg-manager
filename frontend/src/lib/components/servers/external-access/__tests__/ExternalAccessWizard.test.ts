import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/svelte';
import { m } from '$lib/i18n';
import { api } from '$lib/api/client';
import { notifications } from '$lib/stores/notifications';
import type { PreflightResponse, ServerPlanRecord, WizardPlanRequest } from '$lib/types/serverWizard';
import type { TgWebProxyConfig, TgWebProxyStatus, XrayConfig, XrayStatus } from '$lib/types';
import type { XrayRealityState } from '$lib/types/xray';
import ExternalAccessWizard from '../ExternalAccessWizard.svelte';
import connectionSource from '../ExtWizardStepConnection.svelte?raw';
import { ruleFor } from '$lib/test-utils/cssRules';

vi.mock('$lib/api/client', () => ({
	api: {
		getXrayReality: vi.fn(),
		getWizardCapabilities: vi.fn(),
		runWizardPreflight: vi.fn(),
		createWizardPlan: vi.fn(),
		applyWizardPlan: vi.fn(),
		getWizardJob: vi.fn(),
		cancelWizardJob: vi.fn(),
		revealWizardCredentials: vi.fn(),
		updateXrayReality: vi.fn(),
		getXrayClientLinks: vi.fn(),
		verifyWizard: vi.fn(),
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

	// Отказ «нужно восстановление» приходит кодом — показываем свой текст, не английский.
	it('применение в восстановлении — переведённое сообщение по коду ответа', async () => {
		const raw = 'system in recovery_required state: manual intervention required';
		vi.mocked(api.applyWizardPlan).mockRejectedValueOnce(
			Object.assign(new Error(raw), { status: 503, body: { error: true, message: raw, code: 'RECOVERY_REQUIRED' } })
		);
		mount();
		await toReview();
		await fireEvent.click(button(m.common_apply())!);
		await waitFor(() => expect(notifications.error).toHaveBeenCalledWith(m.servers_ext_wiz_err_recovery()));
	});

	// Мутация: снять в realityStep2Valid условие «сайт — IP, SNI пуст».
	it('Reality с сайтом-IP без SNI — «Далее» недоступна, пока SNI не указан', async () => {
		vi.mocked(api.getXrayReality).mockResolvedValue({
			settings: { enabled: true, port: 2053, transport: 'tcp', dest: '203.0.113.5:443', server_names: [], public_key: 'PBK', short_ids: ['ab'], fingerprint: 'chrome', public_host: '198.51.100.7' },
			runtime: { running: true, active_conns: 0 }, server_enabled: true, clients_count: 0, wan_port_open: true,
			network: { public_host: '198.51.100.7', white_ip: true, gray_ip: false }, dest_presets: [], port_candidates: [], suggested_port: 2053,
		} as unknown as XrayRealityState);
		render(ExternalAccessWizard, {
			props: {
				open: true, initialKind: 'xray', onclose: vi.fn(),
				initialInput: {
					xrayConfig: { enabled: true, public_domain: '', endpoints: [], clients: [] } as unknown as XrayConfig,
					xrayStatus: null, xrayTuning: null, tgConfig: null, tgStatus: null, dispatcherConfig: null,
				},
			},
		});
		await next();
		await next();
		const sni = await screen.findByLabelText<HTMLInputElement>(/^SNI \(serverName\)/);
		expect(screen.getByText(m.servers_xray_reality_sni_required_ip())).toBeTruthy();
		expect(button(m.proxy_wizard_next())?.disabled).toBe(true);
		await fireEvent.input(sni, { target: { value: 'www.example.com' } });
		await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(false));
	});

	// Сервис в восстановлении: отказ виден на первом шаге, дальше не пускает.
	// «Далее» с loading тоже недоступна: сначала дождаться конца загрузки,
	// иначе тест прошёл бы и без запрета по восстановлению.
	const settled = () => waitFor(() => expect(button(m.proxy_wizard_next())?.getAttribute('aria-busy')).not.toBe('true'));

	it('Telegram в восстановлении — сообщение на первом шаге, «Далее» недоступна', async () => {
		render(ExternalAccessWizard, {
			props: {
				open: true, initialKind: 'tgwebproxy', onclose: vi.fn(),
				initialInput: {
					xrayConfig: null, xrayStatus: null, xrayTuning: null, tgConfig: tgConfig(),
					tgStatus: { installed: true, running: false, recovery_required: true } as unknown as TgWebProxyStatus,
					dispatcherConfig: null,
				},
			},
		});
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain(m.servers_ext_wiz_recovery_service({ service: 'Telegram' }));
		await settled();
		expect(button(m.proxy_wizard_next())?.disabled).toBe(true);
	});

	it('VLESS в восстановлении — сообщение на первом шаге, «Далее» недоступна', async () => {
		render(ExternalAccessWizard, {
			props: {
				open: true, initialKind: 'xray', onclose: vi.fn(),
				initialInput: {
					xrayConfig: { enabled: true, public_domain: 'v.example.com', endpoints: [], clients: [] } as unknown as XrayConfig,
					xrayStatus: { installed: true, running: false, recovery_required: true } as XrayStatus,
					xrayTuning: null, tgConfig: null, tgStatus: null, dispatcherConfig: null,
				},
			},
		});
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain(m.servers_ext_wiz_recovery_service({ service: 'VLESS' }));
		await settled();
		expect(button(m.proxy_wizard_next())?.disabled).toBe(true);
	});

	it('координатор в восстановлении — сообщение на первом шаге, «Далее» недоступна', async () => {
		vi.mocked(api.getWizardCapabilities).mockResolvedValue({
			egress_options: [], recovery_required: true,
		} as unknown as Awaited<ReturnType<typeof api.getWizardCapabilities>>);
		mount();
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain(m.servers_ext_wiz_err_recovery());
		await settled();
		expect(button(m.proxy_wizard_next())?.disabled).toBe(true);
	});

	it('«отключить другой сервис» при другом в восстановлении — запрет на первом шаге', async () => {
		render(ExternalAccessWizard, {
			props: {
				open: true, initialKind: 'xray', onclose: vi.fn(),
				initialInput: {
					xrayConfig: { enabled: true, public_domain: 'v.example.com', endpoints: [], clients: [] } as unknown as XrayConfig,
					xrayStatus: { installed: true, running: true } as XrayStatus,
					xrayTuning: null, tgConfig: tgConfig(),
					tgStatus: { installed: true, running: true, recovery_required: true } as unknown as TgWebProxyStatus,
					dispatcherConfig: null,
				},
			},
		});
		// Настроены оба — мастер открыт на «оба»; выбираем только VLESS.
		await settled();
		await fireEvent.click(screen.getByRole('button', { name: (n) => n.includes(m.servers_ext_wiz_s1_vless_title()) }));
		await settled();
		expect(screen.queryByRole('alert')).toBeNull();
		expect(button(m.proxy_wizard_next())?.disabled).toBe(false);
		await fireEvent.click(screen.getByRole('checkbox'));
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain(m.servers_ext_wiz_recovery_service({ service: 'Telegram' }));
		expect(button(m.proxy_wizard_next())?.disabled).toBe(true);
	});

	const xrayInput = () => ({
		xrayConfig: { enabled: true, public_domain: 'v.example.com', public_port: 443, endpoints: [], clients: [] } as unknown as XrayConfig,
		xrayStatus: null, xrayTuning: null, tgConfig: null, tgStatus: null, dispatcherConfig: null,
	});

	it('очищенный публичный порт — поле пустое, «Укажите порт», «Далее» недоступна', async () => {
		render(ExternalAccessWizard, { props: { open: true, initialKind: 'xray', onclose: vi.fn(), initialInput: xrayInput() } });
		await next();
		await next();
		await settled();
		await fireEvent.click(screen.getByRole('button', { name: m.servers_ext_wiz_s3_advanced() }));
		const port = screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_public_port());
		expect(port.value).toBe('443');
		expect(button(m.proxy_wizard_next())?.disabled).toBe(false);
		await fireEvent.input(port, { target: { value: '' } });
		expect(port.value).toBe('');
		expect(screen.getByText(m.servers_port_required())).toBeTruthy();
		await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(true));
	});

	it('карточка «Reality параллельно»: щелчок по тексту включает её', async () => {
		render(ExternalAccessWizard, { props: { open: true, initialKind: 'xray', onclose: vi.fn(), initialInput: xrayInput() } });
		await next();
		await fireEvent.click(await screen.findByRole('button', { name: m.servers_ext_wiz_s2_change_scheme() }));
		const toggle = await screen.findByRole<HTMLInputElement>('checkbox', { name: m.servers_ext_wiz_s2_reality_also() });
		expect(toggle.checked).toBe(false);
		const title = screen.getByText(m.servers_ext_wiz_s2_reality_also());
		expect(ruleFor(connectionSource, '.reality-opt-body', title.closest('.reality-opt-body'))).toMatch(/cursor:\s*pointer/);
		await fireEvent.click(title);
		await waitFor(() => expect(toggle.checked).toBe(true));
	});

	it('публичный порт 0 — ошибка диапазона; свёрнутый блок — причина под переключателем', async () => {
		render(ExternalAccessWizard, { props: { open: true, initialKind: 'xray', onclose: vi.fn(), initialInput: xrayInput() } });
		await next();
		await next();
		await settled();
		const toggle = screen.getByRole('button', { name: m.servers_ext_wiz_s3_advanced() });
		await fireEvent.click(toggle);
		const port = screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_public_port());
		await fireEvent.input(port, { target: { value: '0' } });
		expect(screen.getByText(m.servers_port_range({ min: '1', max: '65535' }))).toBeTruthy();
		await fireEvent.input(port, { target: { value: '' } });
		await fireEvent.click(toggle);
		expect(screen.getByRole('alert').textContent).toContain(m.servers_port_required());
		expect(button(m.proxy_wizard_next())?.disabled).toBe(true);
	});

	// Мутация: общий заголовок «Ссылки Reality нет» для обоих шагов.
	it.each([
		['Reality не применился', 'updateXrayReality', () => m.servers_ext_wiz_err_reality_apply()],
		['Reality применился, ссылки нет', 'getXrayClientLinks', () => m.servers_xray_reality_link_failed()],
	] as const)('%s — назван именно этот шаг', async (_name, failing, title) => {
		vi.mocked(api.getXrayReality).mockResolvedValue({
			settings: { enabled: true, port: 2053, transport: 'tcp', dest: 'www.example.com:443', server_names: ['www.example.com'], public_key: 'PBK', short_ids: ['ab'], fingerprint: 'chrome', public_host: '198.51.100.7' },
			runtime: { running: true, active_conns: 0 }, server_enabled: true, clients_count: 0, wan_port_open: true,
			network: { public_host: '198.51.100.7', white_ip: true, gray_ip: false }, dest_presets: [], port_candidates: [], suggested_port: 2053,
		} as unknown as XrayRealityState);
		vi.mocked(api.getWizardJob).mockResolvedValue({ id: 'job-1', phase: 'succeeded', progress: 100, current_step: '', result_available: true } as unknown as Job);
		vi.mocked(api.revealWizardCredentials).mockResolvedValue({ kind: 'xray', uuid: 'u1' });
		vi.mocked(api.verifyWizard).mockRejectedValue(new Error('не проверяем'));
		vi.mocked(api.updateXrayReality).mockResolvedValue(null as unknown as XrayRealityState);
		vi.mocked(api[failing]).mockRejectedValue(new Error('Порт занят'));
		render(ExternalAccessWizard, { props: { open: true, initialKind: 'xray', onclose: vi.fn(), initialInput: xrayInput() } });
		await toReview();
		await fireEvent.click(button(m.common_apply())!);
		expect(await screen.findByText(`${title()}: Порт занят`)).toBeTruthy();
	});

	it('MTProto на порту диспетчера — текст про диспетчер (поле видно)', async () => {
		mount(tgConfig({ direct_port: 9009 }));
		await next();
		await next();
		expect(await screen.findByText(m.servers_ext_wiz_s3_direct_port_dispatcher({ port: 9009 }))).toBeTruthy();
	});

	it('MTProto на порту диспетчера, блок свёрнут — тот же текст под переключателем', async () => {
		mount(tgConfig({ scenario: 'dual', public_hostname: 'tg.example.com', direct_port: 9009 }));
		await next();
		await next();
		const alert = await screen.findByRole('alert');
		expect(alert.textContent).toContain(m.servers_ext_wiz_s3_direct_port_dispatcher({ port: 9009 }));
	});

	it('публичный порт 70000 — «Далее» недоступна, свёрнутый блок называет диапазон', async () => {
		render(ExternalAccessWizard, { props: { open: true, initialKind: 'xray', onclose: vi.fn(), initialInput: xrayInput() } });
		await next();
		await next();
		await settled();
		const toggle = screen.getByRole('button', { name: m.servers_ext_wiz_s3_advanced() });
		await fireEvent.click(toggle);
		await fireEvent.input(screen.getByLabelText<HTMLInputElement>(m.servers_ext_wiz_s3_public_port()), { target: { value: '70000' } });
		await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(true));
		await fireEvent.click(toggle);
		expect(screen.getByRole('alert').textContent).toContain(m.servers_port_range({ min: '1', max: '65535' }));
	});

	it('порт источника: негодный закрывает «Далее», пустой — нет (порт диспетчера)', async () => {
		render(ExternalAccessWizard, { props: { open: true, initialKind: 'xray', onclose: vi.fn(), initialInput: xrayInput() } });
		await next();
		await next();
		await settled();
		const origin = screen.getByLabelText<HTMLInputElement>(m.servers_wizard_result_param_port());
		expect(button(m.proxy_wizard_next())?.disabled).toBe(false);
		await fireEvent.input(origin, { target: { value: '70000' } });
		await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(true));
		await fireEvent.input(origin, { target: { value: '' } });
		await waitFor(() => expect(button(m.proxy_wizard_next())?.disabled).toBe(false));
	});
});
