<script lang="ts">
	// Страница Telegram-прокси в виде роутера: плашки «не установлен / не
	// настроен», раздел «Прокси» (строки, ссылки, пользователи) и окна.
	// Статус приходит со страницы (IngressData); конфиг и выходы раздел читает
	// сам, по servers.ingress перечитывает конфиг.
	import { onMount, tick, untrack } from 'svelte';
	import { api } from '$lib/api/client';
	import { onResourceInvalidated } from '$lib/stores/storeRegistry';
	import { m, formatLocale } from '$lib/i18n';
	import { notifications } from '$lib/stores/notifications';
	import { failure, notifyActionFailure, notifyDeleteFailure } from '$lib/utils/failure';
	import {
		lastServerVerification,
		recordServerVerification,
		pickFresherVerificationReport,
		clearServerVerification,
	} from '$lib/stores/serverVerification';
	import { LoadError } from '$lib/components/layout';
	import { Badge, Button, ConfirmModal, FieldHint, Modal } from '$lib/components/ui';
	import type { TelegramUser, TgWebProxyConfig, TgWebProxyStatus } from '$lib/types';
	import type { VerificationReport } from '$lib/types/serverWizard';
	import ExternalAccessWizard from '../external-access/ExternalAccessWizard.svelte';
	import ConnectionChecks from '../wizard/ConnectionChecks.svelte';
	import { EXTERNAL_ACCESS_LABELS } from '../external-access/connectionLabels';
	import { computeConfigFingerprint, directWanState } from '../external-access/externalAccessModel';
	import TgProxyEgressModal from '../telegram-proxy/TgProxyEgressModal.svelte';
	import TgProxyResetModal from '../telegram-proxy/TgProxyResetModal.svelte';
	import TgProxyRevealModal from '../telegram-proxy/TgProxyRevealModal.svelte';
	import {
		egressChoices,
		egressEntriesFrom,
		egressUnavailable,
		fallbackEgressEntries,
		overallState,
		partialReason,
		shortEgressSummary,
		type EgressEntry,
		tgError,
	} from '../telegram-proxy/tgProxyModel';
	import TgSettingsEditor from './TgSettingsEditor.svelte';
	import TgUserNameEditor from './TgUserNameEditor.svelte';
	import TgUsersTable from './TgUsersTable.svelte';

	interface Props {
		status: TgWebProxyStatus;
		/** Перечитать статус (IngressData.loadTg). */
		onrefresh: () => void | Promise<void>;
	}

	let { status, onrefresh }: Props = $props();

	let config = $state<TgWebProxyConfig | null>(null);
	let loadError = $state.raw<unknown>(null);
	let egressEntries = $state<EgressEntry[]>([{ value: 'direct', name: '', available: true }]);
	// Ответ устаревшего чтения не перетирает более свежий.
	let seq = 0;

	async function load(): Promise<void> {
		const my = ++seq;
		try {
			const [c, caps] = await Promise.all([
				api.getTgWebProxyConfig(),
				api.getWizardCapabilities('tgwebproxy').catch(() => null),
			]);
			if (my !== seq) return;
			config = c;
			egressEntries = caps
				? egressEntriesFrom(caps.egress_options ?? [], c.upstream_device)
				: fallbackEgressEntries(c.upstream_device);
			loadError = null;
		} catch (e) {
			if (my === seq) loadError = tgError(e);
		}
	}

	// Конфиг меняют правки и рантайм; выходы — при открытии страницы и окна
	// «Выход» и после правок.
	async function reload(): Promise<void> {
		// Первая загрузка ещё идёт: перечитать целиком, иначе её выходы отброшены.
		if (!config) return load();
		const my = ++seq;
		try {
			const c = await api.getTgWebProxyConfig();
			if (my === seq) config = c;
		} catch {
			// Прежние данные остаются; следующая подсказка перечитает снова.
		}
	}

	/** Своя правка прошла: забыть раскрытые ссылки, перечитать конфиг и статус. */
	async function changed(): Promise<void> {
		reveal?.invalidate();
		await Promise.all([load(), onrefresh()]);
	}

	onMount(() => {
		void load();
		return onResourceInvalidated('servers.ingress', () => void reload());
	});

	const users = $derived<TelegramUser[]>(status.users ?? config?.users ?? []);
	const scenario = $derived(config?.scenario || 'dual');
	const expectsMt = $derived(scenario === 'dual' || scenario === 'direct_fake_tls');
	const expectsWeb = $derived(scenario === 'dual' || scenario === 'cdn_http');
	const isConfigured = $derived(
		Boolean(
			config?.enabled ||
				status.running ||
				config?.direct_host?.trim() ||
				config?.public_hostname?.trim() ||
				config?.endpoints?.some((e) => e.hostname?.trim()),
		),
	);

	const egressOptions = $derived(egressChoices(egressEntries));
	const shortEgress = $derived(shortEgressSummary(config, egressOptions));
	const egressDown = $derived(egressUnavailable(config, egressOptions));

	const overall = $derived(overallState(config, status, expectsMt, expectsWeb));
	// В восстановлении бэкенд гасит все флаги «онлайн», а процессы после сбоя
	// отката могут работать: не «Остановлен», а «Нужно восстановление».
	const recovery = $derived(Boolean(status.recovery_required));
	const reason = $derived(recovery ? '' : partialReason(overall, config, status, expectsMt, expectsWeb));
	const badge = $derived<{ state: 'ok' | 'off' | 'warn' | 'err'; text: string }>(
		recovery
			? { state: 'err', text: m.servers_tg_recovery_title() }
			: overall === 'running'
				? { state: 'ok', text: EXTERNAL_ACCESS_LABELS.statusRunning }
				: overall === 'partial'
					? { state: 'warn', text: EXTERNAL_ACCESS_LABELS.statusPartial }
					: { state: 'off', text: EXTERNAL_ACCESS_LABELS.statusStopped },
	);
	const wanState = $derived(directWanState(config?.scenario, config?.direct_host, config?.direct_port));
	const webCount = $derived(
		status.web_proxies?.length ?? (config?.endpoints ?? []).filter((e) => e.enabled && e.hostname?.trim()).length,
	);

	const fingerprint = $derived(
		computeConfigFingerprint({
			xrayConfig: null,
			xrayStatus: null,
			xrayTuning: null,
			tgConfig: config,
			tgStatus: status,
			dispatcherConfig: null,
		}),
	);

	// Быстрая проверка: итог в строке «Проверка», подробности — в окне.
	let checking = $state(false);
	let report = $state<VerificationReport | null>(null);
	let checkError = $state.raw<unknown>(null);

	$effect(() => {
		const shared = $lastServerVerification.tgwebproxy;
		if (!shared) return;
		const cur = untrack(() => report);
		const next = pickFresherVerificationReport(shared, cur);
		if (next && next !== cur) {
			report = next;
			checkError = null;
		}
	});

	async function runCheck(): Promise<void> {
		checking = true;
		checkError = null;
		try {
			const res = await api.verifyWizard('tgwebproxy');
			report = res;
			recordServerVerification('tgwebproxy', res);
		} catch (e) {
			checkError = e;
		} finally {
			checking = false;
		}
	}

	const checkFailure = $derived(checkError ? failure(checkError) : null);
	const checkText = $derived.by(() => {
		if (checking) return m.servers_tg_check_running();
		if (checkFailure) return m.servers_tg_check_error({ error: checkFailure.reason });
		if (!report) return m.servers_tg_check_never();
		let time = '';
		try {
			time = new Date(report.checked_at).toLocaleTimeString(formatLocale(), { hour: '2-digit', minute: '2-digit' });
		} catch {
			// Время не разобралось — итог без него.
		}
		if (report.overall_status === 'ok') return m.servers_tg_check_ok({ time });
		if (report.overall_status === 'warning') return m.servers_tg_check_warning({ time });
		return m.servers_tg_check_failed({ time });
	});
	const checkWarn = $derived(
		!checking && !checkFailure && (report?.overall_status === 'warning' || report?.overall_status === 'blocked'),
	);

	let acting = $state(false);
	async function action(kind: 'start' | 'stop' | 'restart'): Promise<void> {
		acting = true;
		try {
			await api.tgWebProxyAction(kind);
			notifications.success(
				kind === 'restart' ? m.servers_tg_restarted() : kind === 'start' ? m.servers_tg_started() : m.servers_tg_stopped(),
			);
			await changed();
		} catch (e) {
			notifyActionFailure(kind === 'restart' ? m.servers_tg_restart_error() : m.servers_tg_power_error(), tgError(e));
		} finally {
			acting = false;
		}
	}

	// Окна.
	let wizardOpen = $state(false);
	let settingsOpen = $state(false);
	let egressOpen = $state(false);

	// Список выходов перечитывается при каждом открытии: туннель мог упасть после загрузки.
	function openEgress(): void {
		egressOpen = true;
		void load();
	}
	let resetOpen = $state(false);
	let checkOpen = $state(false);
	/** Окно имени: user — переименовать, null — создать. */
	let nameTarget = $state<{ user: TelegramUser | null } | null>(null);
	let deleteTarget = $state<TelegramUser | null>(null);
	let deleting = $state(false);
	let reveal = $state<TgProxyRevealModal>();

	async function confirmDelete(): Promise<void> {
		const target = deleteTarget;
		if (!target || deleting) return;
		deleting = true;
		try {
			await api.tgWebProxyAction('delete_user', { user_id: target.id });
			deleteTarget = null;
			notifications.success(m.servers_tg_user_deleted({ name: target.remark }));
			await changed();
			// Окно ссылок показывает оставшегося, когда список уже без удалённого.
			await tick();
			await reveal?.afterUserDeleted(target.id);
		} catch (e) {
			notifyDeleteFailure(target.remark, tgError(e));
		} finally {
			deleting = false;
		}
	}

	function retry(): void {
		void onrefresh();
		void load();
	}

	let retrying = $state(false);

	/** Повтор стартовой сверки журнала; не помогла — причина приходит в статусе. */
	async function retryRecovery(): Promise<void> {
		if (retrying) return;
		retrying = true;
		try {
			await api.retryTgWebProxyRecovery();
			notifications.success(m.servers_tg_recovery_retry_done());
			await changed();
		} catch {
			notifications.error(m.servers_tg_recovery_retry_failed());
			await onrefresh();
		} finally {
			retrying = false;
		}
	}

	/** Сброс прошёл: прежняя проверка и раскрытые ссылки больше не актуальны. */
	async function afterReset(): Promise<void> {
		report = null;
		checkError = null;
		clearServerVerification('tgwebproxy');
		reveal?.reset();
		await changed();
	}
</script>

{#if recovery}
	<!-- Независимо от «настроен»: в стартовом восстановлении конфиг пустой. -->
	<div class="kv-plate">
		<b>{m.servers_tg_recovery_title()}</b>
		<span>{status.last_startup_error || m.servers_tg_recovery_desc()}</span>
		<div class="kv-actions">
			<Button variant="primary" size="sm" loading={retrying} onclick={retryRecovery}>
				{m.servers_tg_recovery_retry()}
			</Button>
			<button type="button" class="kv-link kv-link-danger" disabled={retrying} onclick={() => (resetOpen = true)}>
				{m.server_reset_confirm_button()}
			</button>
		</div>
	</div>
{/if}

{#if !status.installed}
	<div class="kv-plate">
		<b>{m.servers_tg_not_installed_title()}</b>
		<span>{m.servers_tg_not_installed_desc()}</span>
		<div class="kv-links"><button type="button" class="kv-link" onclick={retry}>{m.common_retry()}</button></div>
	</div>
{:else if !config}
	{#if loadError}
		<LoadError title={m.servers_tg_load_error()} error={loadError} onretry={load} />
	{:else}
		<div class="kv-section" role="status" aria-label={m.servers_tg_loading()}>
			<div class="skeleton" style="height: 1.25rem; width: 35%; margin-bottom: 14px;"></div>
			{#each [60, 45, 55] as w (w)}
				<div class="skeleton" style="height: 0.875rem; width: {w}%; margin-bottom: 10px;"></div>
			{/each}
			<div class="skeleton" style="height: 6rem; width: 100%; margin-top: 16px;"></div>
		</div>
	{/if}
{:else if !isConfigured}
	<div class="kv-plate">
		<b>{m.servers_tg_unconfigured_title()}</b>
		<span>{m.servers_tg_unconfigured_desc()}</span>
		<div class="kv-actions">
			<Button variant="primary" size="sm" onclick={() => (wizardOpen = true)}>{m.servers_tg_setup_connection()}</Button>
			<button type="button" class="kv-link" onclick={() => (settingsOpen = true)}>{m.servers_tg_manual_settings()}</button>
		</div>
	</div>
{:else}
	<section class="kv-section">
		<h2 class="kv-title tg-head">
			{m.servers_tg_section_title()}
			<Badge state={badge.state}>{badge.text}</Badge>
			{#if reason}<span class="kv-muted">{reason}</span>{/if}
		</h2>
		{#if expectsMt}
			<div class="kv-row">
				<span class="kv-label">
					{EXTERNAL_ACCESS_LABELS.telegramMtproto}
					<FieldHint
						text={m.servers_tg_method_mtproto_desc()}
						ariaLabel={m.ui_field_help_aria({ label: EXTERNAL_ACCESS_LABELS.telegramMtproto })}
					/>
				</span>
				<span class="kv-value">
					{status.direct_online ? m.servers_tg_row_available() : m.servers_tg_row_unavailable()} ·
					<span class="kv-mono">
						{config.direct_host ? `${config.direct_host}:${config.direct_port || 8443}` : m.servers_tg_method_no_address()}
					</span>
					{#if status.direct_wan_error}
						<Badge state="err">{m.servers_tg_direct_wan_error({ error: status.direct_wan_error })}</Badge>
					{:else if config.enabled && wanState === 'no_host'}
						<span class="kv-muted">{m.servers_tg_direct_wan_no_host({ port: config.direct_port || 8443 })}</span>
					{/if}
				</span>
			</div>
		{/if}
		{#if expectsWeb}
			<div class="kv-row">
				<span class="kv-label">
					{EXTERNAL_ACCESS_LABELS.telegramWeb}
					<FieldHint
						text={m.servers_tg_method_web_desc()}
						ariaLabel={m.ui_field_help_aria({ label: EXTERNAL_ACCESS_LABELS.telegramWeb })}
					/>
				</span>
				<span class="kv-value">
					{status.webproxy_online ? m.servers_tg_row_available() : m.servers_tg_row_unavailable()} ·
					{m.servers_tg_row_web_count({ n: webCount })}
				</span>
			</div>
		{/if}
		<div class="kv-row">
			<span class="kv-label">{m.servers_tg_row_egress()}</span>
			<span class="kv-value">
				{shortEgress}
				{#if egressDown}<Badge state="warn">{m.servers_tg_tunnel_unavailable()}</Badge>{/if}
			</span>
		</div>
		<div class="kv-row">
			<span class="kv-label">{m.servers_tg_row_check()}</span>
			<span class="kv-value">
				{#if checkWarn}<Badge state="warn">{checkText}</Badge>{:else}{checkText}{/if}
				<button type="button" class="kv-link" onclick={() => (checkOpen = true)}>{m.servers_tg_details()}</button>
				{#if checkFailure?.details}
					<details class="check-raw">
						<summary>{m.failure_details()}</summary>
						{checkFailure.details}
					</details>
				{/if}
			</span>
		</div>
		<div class="kv-links">
			<button type="button" class="kv-link" onclick={() => (settingsOpen = true)}>{m.servers_tg_settings_btn()}</button>
			<button type="button" class="kv-link" disabled={checking} onclick={runCheck}>{m.common_check()}</button>
			<button type="button" class="kv-link" onclick={openEgress}>{m.servers_tg_link_egress()}</button>
			<button type="button" class="kv-link" disabled={acting} onclick={() => action(overall === 'stopped' ? 'start' : 'stop')}>
				{overall === 'stopped' ? m.common_start() : m.common_stop()}
			</button>
			<button type="button" class="kv-link" disabled={acting} onclick={() => action('restart')}>{m.common_restart()}</button>
			<button type="button" class="kv-link kv-link-danger" disabled={acting} onclick={() => (resetOpen = true)}>
				{m.server_reset_confirm_button()}
			</button>
		</div>

		<TgUsersTable
			{users}
			onadd={() => (nameTarget = { user: null })}
			onreveal={(u) => void reveal?.show(undefined, undefined, u.id)}
			onrename={(u) => (nameTarget = { user: u })}
			ondelete={(u) => (deleteTarget = u)}
			onchanged={() => void changed()}
		/>
	</section>
{/if}

{#if settingsOpen}
	<TgSettingsEditor
		{status}
		onopenwizard={() => (wizardOpen = true)}
		onclose={() => (settingsOpen = false)}
		onsaved={(linksUnchanged) => void (linksUnchanged ? onrefresh() : changed())}
	/>
{/if}

{#if egressOpen && config}
	<TgProxyEgressModal
		{config}
		{egressOptions}
		currentEgressUnavailable={egressDown}
		onclose={() => (egressOpen = false)}
		onsaved={() => void changed()}
	/>
{/if}

{#if nameTarget}
	<TgUserNameEditor
		user={nameTarget.user}
		usersCount={users.length}
		onclose={() => (nameTarget = null)}
		onsaved={() => void changed()}
	/>
{/if}

{#if deleteTarget}
	<ConfirmModal
		open
		title={m.tg_user_delete_confirm_title()}
		message={m.tg_user_delete_confirm_body({ name: deleteTarget.remark })}
		secondary={users.length <= 1 ? m.tg_user_delete_confirm_last_note() : undefined}
		confirmLabel={m.tg_user_delete_confirm_action()}
		variant="danger"
		busy={deleting}
		onConfirm={confirmDelete}
		onClose={() => !deleting && (deleteTarget = null)}
	/>
{/if}

{#if resetOpen}
	<TgProxyResetModal onclose={() => (resetOpen = false)} ondone={afterReset} />
{/if}

{#if checkOpen}
	<Modal
		open
		title={m.servers_tg_check_title()}
		description={m.servers_tg_check_desc()}
		variant="editor"
		width="min(80vw, 760px)"
		onclose={() => (checkOpen = false)}
	>
		<ConnectionChecks kind="tgwebproxy" currentFingerprint={fingerprint} />
		{#snippet actions()}
			<Button variant="ghost" onclick={() => (checkOpen = false)}>{m.common_close()}</Button>
		{/snippet}
	</Modal>
{/if}

<!-- Всегда смонтировано: кэш раскрытий переживает закрытие окна (лимит бэкенда — раз в 5 с). -->
<TgProxyRevealModal
	bind:this={reveal}
	{users}
	{config}
	{expectsMt}
	{expectsWeb}
	deleteBusy={deleting}
	ondeleteuser={(u) => (deleteTarget = u)}
	onsecretchanged={async () => {
		// Кэш раскрытий окно уже обновило свежим ответом — не сбрасываем.
		await Promise.all([reload(), onrefresh()]);
	}}
/>

<ExternalAccessWizard
	bind:open={wizardOpen}
	initialKind="tgwebproxy"
	onclose={() => {
		wizardOpen = false;
		void changed();
	}}
	onapplied={() => void changed()}
	onsettled={() => void changed()}
/>

<style>
	.tg-head {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 10px;
		margin-bottom: 8px;
	}

	.check-raw {
		flex-basis: 100%;
		font-size: 12px;
		overflow-wrap: anywhere;
		color: var(--color-text-muted);
	}

	.check-raw summary {
		cursor: pointer;
	}
</style>
