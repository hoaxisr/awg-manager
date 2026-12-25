<script lang="ts">
	import { onMount } from 'svelte';
	import { m, uiText, type UiText } from '$lib/i18n';
	import { ModuleDown, PageContainer, PageHeader } from '$lib/components/layout';
	import { Button, Card } from '$lib/components/ui';
	import { onResourceInvalidated } from '$lib/stores/storeRegistry';
	import {
		getConfig,
		getEngines,
		getLimits,
		getState,
		getStatus,
		postAction,
		putConfig,
		resetTelegram,
		revealUser,
		TELEGRAM_CONFIG_RESOURCE,
		TELEGRAM_STATUS_RESOURCE,
		type ActionRequest,
		type ConfigPatch,
		type EnginesResponse,
		type LimitsResponse,
		type ModuleDownState,
		type RevealResponse,
		type TelegramConfig,
		type TelegramState,
		type TelegramStatus,
		type WebProxyEndpoint,
	} from '$lib/modules/telegram';
	import ConfigForm from '$lib/modules/telegram/ConfigForm.svelte';
	import UsersPanel from '$lib/modules/telegram/UsersPanel.svelte';
	import {
		apiErrorText,
		engineErrorText,
		moduleDown,
		presetLabel,
		scenarioLabel,
		transportStateLabel,
		upstreamStatusLabel,
		yesNo,
	} from '$lib/modules/telegram/logic';

	let moduleStatus = $state<TelegramStatus | null>(null);
	let tgState = $state<TelegramState | null>(null);
	let config = $state<TelegramConfig | null>(null);
	let engines = $state<EnginesResponse>({});
	let limits = $state<LimitsResponse | null>(null);

	let loaded = $state(false);
	let pending = $state(true);
	let down = $state<ModuleDownState | null>(null);
	let loadError = $state('');
	let dataError = $state('');
	// Номер последнего load(): ответ более раннего вызова отбрасывается.
	let loadSeq = 0;

	let actionPending = $state<string | null>(null);
	let actionError = $state('');
	let actionNotice = $state<UiText>('');

	let configSaving = $state(false);
	let configError = $state('');
	let configNotice = $state<UiText>('');
	let resetVersion = $state(0);

	let reveal = $state<RevealResponse | null>(null);
	let revealingId = $state<string | null>(null);
	let revealError = $state('');

	let resetPending = $state(false);
	let resetConfirm = $state(false);
	let resetError = $state('');
	let resetNotice = $state('');

	let runtime = $derived(tgState?.status ?? null);
	let users = $derived(config?.users ?? runtime?.users ?? []);
	let engine = $derived(engines.mtproto ?? null);
	let busy = $derived(actionPending !== null);
	let startBlocked = $derived(!loaded || busy || engine === null || !engine.available);
	let stopBlocked = $derived(!loaded || busy);
	let scenarioHasWeb = $derived(runtime?.scenario !== 'direct_fake_tls');
	let endpointsSummary = $derived(
		(config?.endpoints ?? [])
			.map((ep: WebProxyEndpoint) => `${ep.hostname || ep.id}${ep.preset ? ` (${presetLabel(ep.preset)})` : ''}`)
			.join(', '),
	);

	function statusErrorText(e: unknown): string {
		if (e instanceof Error && e.message.trim() !== '') return apiErrorText(e, e.message);
		return m.m_telegram_engine_load_details_error();
	}

	async function loadDetails(seq: number) {
		const [stateRes, configRes, enginesRes, limitsRes] = await Promise.allSettled([
			getState(),
			getConfig(),
			getEngines(),
			getLimits(),
		]);
		if (seq !== loadSeq) return;
		const errors: string[] = [];
		if (stateRes.status === 'fulfilled') tgState = stateRes.value;
		else errors.push(apiErrorText(stateRes.reason, m.m_telegram_engine_load_details_error()));
		if (configRes.status === 'fulfilled') config = configRes.value;
		else errors.push(apiErrorText(configRes.reason, m.m_telegram_engine_load_details_error()));
		if (enginesRes.status === 'fulfilled') engines = enginesRes.value;
		else {
			engines = {};
			errors.push(apiErrorText(enginesRes.reason, m.m_telegram_engine_load_details_error()));
		}
		if (limitsRes.status === 'fulfilled') limits = limitsRes.value;
		else errors.push(apiErrorText(limitsRes.reason, m.m_telegram_engine_load_details_error()));
		dataError = errors.length > 0 ? errors[0] : '';
	}

	async function load() {
		const seq = ++loadSeq;
		pending = true;
		loadError = '';
		dataError = '';
		try {
			const r = await getStatus();
			if (seq !== loadSeq) return;
			down = null;
			moduleStatus = r;
			loaded = true;
			void loadDetails(seq);
		} catch (e) {
			if (seq !== loadSeq) return;
			const nextDown = moduleDown(e);
			if (!loaded && nextDown !== null) {
				down = nextDown;
				loadError = '';
			} else {
				down = null;
				loadError = statusErrorText(e);
			}
		} finally {
			if (seq === loadSeq) pending = false;
		}
	}

	onMount(() => {
		void load();
		const offStatus = onResourceInvalidated(TELEGRAM_STATUS_RESOURCE, () => void load());
		const offConfig = onResourceInvalidated(TELEGRAM_CONFIG_RESOURCE, () => void load());
		return () => {
			offStatus();
			offConfig();
		};
	});

	function actionKey(req: ActionRequest): string {
		return req.userId ? `${req.action}:${req.userId}` : req.action;
	}

	async function runAction(req: ActionRequest): Promise<boolean> {
		if (actionPending !== null) return false;
		actionPending = actionKey(req);
		actionError = '';
		actionNotice = '';
		// Раскрытые ссылки и секреты сбрасываются перед любым изменением состояния.
		reveal = null;
		revealError = '';
		try {
			await postAction(req);
			actionNotice = () => m.m_telegram_engine_action_done();
			await load();
			return true;
		} catch (e) {
			actionError = apiErrorText(e, m.m_telegram_engine_action_error());
			return false;
		} finally {
			actionPending = null;
		}
	}

	function startAction(action: string) {
		void runAction({ action });
	}

	async function saveConfig(patch: ConfigPatch): Promise<boolean> {
		if (configSaving) return false;
		configSaving = true;
		configError = '';
		configNotice = '';
		reveal = null;
		revealError = '';
		try {
			const next = await putConfig(patch);
			config = next;
			configNotice = () => m.m_telegram_engine_config_saved();
			await load();
			return true;
		} catch (e) {
			configError = apiErrorText(e, m.m_telegram_engine_config_error());
			return false;
		} finally {
			configSaving = false;
		}
	}

	async function handleReveal(userId: string) {
		if (revealingId !== null) return;
		revealingId = userId;
		revealError = '';
		reveal = null;
		try {
			reveal = await revealUser(userId);
		} catch (e) {
			revealError = apiErrorText(e, m.m_telegram_engine_reveal_error());
		} finally {
			revealingId = null;
		}
	}

	function hideReveal() {
		reveal = null;
		revealError = '';
	}

	async function doReset() {
		if (resetPending) return;
		resetPending = true;
		resetError = '';
		resetNotice = '';
		reveal = null;
		revealError = '';
		try {
			const result = await resetTelegram();
			resetConfirm = false;
			resetNotice = result.reset ? m.m_telegram_engine_reset_done() : m.m_telegram_engine_reset_failed();
			if (result.warnings.length > 0) {
				resetNotice = `${resetNotice} ${result.warnings.join('; ')}`;
			}
			if (result.reset) resetVersion += 1;
			await load();
		} catch (e) {
			resetError = apiErrorText(e, m.m_telegram_engine_reset_error());
		} finally {
			resetPending = false;
		}
	}
</script>

<svelte:head>
	<title>{m.m_telegram_title()}</title>
</svelte:head>

<PageContainer width="narrow">
	<PageHeader title={m.m_telegram_title()} />

	{#if down}
		<ModuleDown kind={down.kind} title={m.m_telegram_title()} state={down.state} onretry={load} />
	{:else}
		<Card>
			<div class="flex flex-col gap-3">
				{#if !loaded && !loadError}
					<p role="status">{m.m_telegram_loading()}</p>
				{/if}
				{#if loadError}
					<p class="text-error" role="alert">{loadError}</p>
				{/if}
				{#if dataError}
					<p class="text-error">{dataError}</p>
				{/if}
				{#if moduleStatus}
					<dl>
						<dt>{m.m_telegram_status_module()}</dt>
						<dd>{moduleStatus.module}</dd>
						<dt>{m.m_telegram_status_ready()}</dt>
						<dd>{moduleStatus.ready ? m.m_telegram_ready_yes() : m.m_telegram_ready_no()}</dd>
					</dl>
				{/if}

				{#if runtime}
					<div class="flex flex-col gap-2">
						<h2 class="text-lg font-semibold">{m.m_telegram_engine_status_title()}</h2>
						<dl class="grid gap-1 sm:grid-cols-2">
							<dt>{m.m_telegram_engine_status_running()}</dt>
							<dd>{yesNo(runtime.running)}</dd>
							<dt>{m.m_telegram_engine_status_scenario()}</dt>
							<dd>{scenarioLabel(runtime.scenario)}</dd>
							<dt>{m.m_telegram_engine_status_direct_online()}</dt>
							<dd>{yesNo(runtime.directOnline)}</dd>
							<dt>{m.m_telegram_engine_status_raw_online()}</dt>
							<dd>{yesNo(runtime.rawOnline)}</dd>
							<dt>{m.m_telegram_engine_status_web_online()}</dt>
							<dd>{yesNo(runtime.webProxyOnline)}</dd>
							<dt>{m.m_telegram_engine_status_backend_online()}</dt>
							<dd>{yesNo(runtime.backendOnline)}</dd>
							<dt>{m.m_telegram_engine_status_upstream()}</dt>
							<dd>{upstreamStatusLabel(runtime.upstreamStatus)}</dd>
							<dt>{m.m_telegram_engine_status_connected()}</dt>
							<dd>{runtime.stats.mtproto.connectedCount}</dd>
							<dt>{m.m_telegram_engine_status_tproxy_sessions()}</dt>
							<dd>{runtime.stats.tproxy.sessionsLive}</dd>
						</dl>
						{#if runtime.directWanError}
							<section class="flex flex-col gap-1 rounded border p-3" role="alert">
								<h3 class="font-medium">{m.m_telegram_engine_wan_title()}</h3>
								<p class="text-sm">{m.m_telegram_engine_wan_loopback_only()}</p>
								<p class="text-sm">
									{m.m_telegram_engine_wan_reason()}: {runtime.directWanError}
								</p>
							</section>
						{/if}
					</div>
				{/if}

				{#if tgState}
					<div class="flex flex-col gap-1">
						<h2 class="text-lg font-semibold">{m.m_telegram_engine_transport_title()}</h2>
						<dl class="grid gap-1 sm:grid-cols-2">
							<dt>{m.m_telegram_engine_transport_web()}</dt>
							<dd>{transportStateLabel(tgState.transport.webTproxy)}</dd>
							<dt>{m.m_telegram_engine_transport_direct()}</dt>
							<dd>{transportStateLabel(tgState.transport.directMtproto)}</dd>
							<dt>{m.m_telegram_engine_transport_raw()}</dt>
							<dd>{transportStateLabel(tgState.transport.rawMtproto)}</dd>
							<dt>{m.m_telegram_engine_status_tproxy_generation()}</dt>
							<dd>{tgState.tproxyGeneration}</dd>
						</dl>
						{#if tgState.listeners.length > 0}
							<ul class="text-sm">
								{#each tgState.listeners as listener, i (i)}
									<li>
										{listener.id}: {listener.listen}
										{#if listener.admin}
											· {listener.admin}
										{/if}
									</li>
								{/each}
							</ul>
						{/if}
						{#if tgState.runtimeError}
							<p class="text-error">{tgState.runtimeError}</p>
						{/if}
					</div>
				{/if}

				{#if limits?.lowRam}
					<p class="text-sm">{m.m_telegram_engine_low_ram()}: {limits.totalRamMb} MB</p>
				{/if}
				{#if config && config.endpoints.length > 0}
					<p class="text-sm opacity-70">
						{m.m_telegram_engine_endpoints_summary()}: {config.endpoints.length} — {endpointsSummary}
					</p>
				{/if}

				{#if actionError}
					<p class="text-error" role="alert">{actionError}</p>
				{/if}
				{#if actionNotice}
					<p role="status">{uiText(actionNotice)}</p>
				{/if}

				<div class="flex flex-wrap gap-2">
					<Button
						type="button"
						loading={actionPending === 'start'}
						disabled={startBlocked}
						onclick={() => startAction('start')}
					>
						{m.m_telegram_engine_action_start()}
					</Button>
					<Button
						type="button"
						loading={actionPending === 'stop'}
						disabled={stopBlocked}
						onclick={() => startAction('stop')}
					>
						{m.m_telegram_engine_action_stop()}
					</Button>
					<Button
						type="button"
						loading={actionPending === 'restart'}
						disabled={startBlocked}
						onclick={() => startAction('restart')}
					>
						{m.m_telegram_engine_action_restart()}
					</Button>
					{#if config?.enabled && scenarioHasWeb}
						<Button
							type="button"
							loading={actionPending === 'restart_web'}
							disabled={stopBlocked}
							onclick={() => startAction('restart_web')}
						>
							{m.m_telegram_engine_action_restart_web()}
						</Button>
					{/if}
					{#if loaded}
						<Button
							type="button"
							loading={actionPending === 'check_upstreams'}
							disabled={stopBlocked}
							onclick={() => startAction('check_upstreams')}
						>
							{m.m_telegram_engine_action_check_upstreams()}
						</Button>
					{/if}
				</div>

				<form
					onsubmit={(e) => {
						e.preventDefault();
						void load();
					}}
				>
					<Button type="submit" loading={pending} disabled={pending}>
						{m.m_telegram_refresh()}
					</Button>
				</form>
			</div>
		</Card>

		<Card>
			<div class="flex flex-col gap-2">
				<h2 class="text-lg font-semibold">{m.m_telegram_engine_engine_title()}</h2>
				{#if engine === null}
					<p class="text-sm opacity-70">{m.m_telegram_engine_engine_missing()}</p>
				{:else}
					<dl class="grid gap-1 sm:grid-cols-2">
						<dt>{m.m_telegram_engine_engine_available()}</dt>
						<dd>{yesNo(engine.available)}</dd>
						<dt>{m.m_telegram_engine_engine_running()}</dt>
						<dd>{yesNo(engine.running)}</dd>
						<dt>{m.m_telegram_engine_engine_busy()}</dt>
						<dd>{yesNo(engine.busy)}</dd>
						<dt>{m.m_telegram_engine_engine_saved()}</dt>
						<dd>{yesNo(engine.saved)}</dd>
						<dt>{m.m_telegram_engine_engine_enabled()}</dt>
						<dd>{yesNo(engine.enabled)}</dd>
						{#if engine.info?.direct}
							<dt>{m.m_telegram_engine_engine_direct()}</dt>
							<dd>{engine.info.direct}</dd>
						{/if}
						{#if engine.info?.raw}
							<dt>{m.m_telegram_engine_engine_raw()}</dt>
							<dd>{engine.info.raw}</dd>
						{/if}
					</dl>
					{#if engine.error}
						<p class="text-error">{engineErrorText(engine.error)}</p>
					{/if}
				{/if}
				{#if engine?.available === false}
					<p class="text-error">{m.m_telegram_engine_engine_unavailable()}</p>
				{/if}
				<p class="text-sm opacity-70">{m.m_telegram_engine_engine_readonly_note()}</p>
			</div>
		</Card>

		<ConfigForm
			{config}
			saving={configSaving}
			error={configError}
			notice={uiText(configNotice)}
			{resetVersion}
			onSave={saveConfig}
		/>

		{#if revealError}
			<Card>
				<p class="text-error" role="alert">{revealError}</p>
			</Card>
		{/if}

		{#if reveal}
			<Card>
				<div class="flex flex-col gap-2">
					<div class="flex flex-wrap items-center justify-between gap-2">
						<h2 class="text-lg font-semibold">
							{m.m_telegram_engine_reveal_title()}: {reveal.userRemark || reveal.userId}
						</h2>
						<Button type="button" onclick={hideReveal}>{m.m_telegram_engine_reveal_hide()}</Button>
					</div>
					<p class="text-sm">{m.m_telegram_engine_reveal_warning()}</p>
					{#if reveal.tgUrl}
						<p class="break-all text-sm">tg: <code>{reveal.tgUrl}</code></p>
					{/if}
					{#if reveal.tmeUrl}
						<p class="break-all text-sm">t.me: <code>{reveal.tmeUrl}</code></p>
					{/if}
					{#if reveal.mtproxyUrl}
						<p class="break-all text-sm">MTProxy: <code>{reveal.mtproxyUrl}</code></p>
					{/if}
					{#if reveal.mtproxySecret}
						<p class="break-all text-sm">
							{m.m_telegram_engine_reveal_mtproxy_secret()}: <code>{reveal.mtproxySecret}</code>
						</p>
					{/if}
					{#if reveal.bridgeUrl}
						<p class="break-all text-sm">bridge: <code>{reveal.bridgeUrl}</code></p>
					{/if}
					{#each reveal.webProxies as proxy (proxy.id)}
						<div class="flex flex-col gap-1 rounded border p-2 text-sm">
							<span class="font-medium">{proxy.hostname || proxy.id}</span>
							{#if proxy.tgUrl}
								<span class="break-all">tg: <code>{proxy.tgUrl}</code></span>
							{/if}
							{#if proxy.tmeUrl}
								<span class="break-all">t.me: <code>{proxy.tmeUrl}</code></span>
							{/if}
							{#if proxy.bridgeUrl}
								<span class="break-all">bridge: <code>{proxy.bridgeUrl}</code></span>
							{/if}
						</div>
					{/each}
				</div>
			</Card>
		{/if}

		{#if config}
			<UsersPanel
				{users}
				{busy}
				{revealingId}
				legacyActive={runtime?.legacyActive ?? config.legacyActive}
				legacySecretMasked={runtime?.legacySecretMasked ?? config.legacySecretMasked}
				legacyExpiresAt={runtime?.legacyExpiresAt ?? config.legacyExpiresAt ?? ''}
				onAction={runAction}
				onReveal={(id) => void handleReveal(id)}
			/>
		{/if}

		<Card>
			<div class="flex flex-col gap-2">
				<h2 class="text-lg font-semibold">{m.m_telegram_engine_reset_title()}</h2>
				<p class="text-sm">{m.m_telegram_engine_reset_description()}</p>
				{#if resetError}
					<p class="text-error" role="alert">{resetError}</p>
				{/if}
				{#if resetNotice}
					<p role="status">{resetNotice}</p>
				{/if}
				{#if !resetConfirm}
					<Button type="button" disabled={!loaded || resetPending} onclick={() => (resetConfirm = true)}>
						{m.m_telegram_engine_reset_button()}
					</Button>
				{:else}
					<div class="flex flex-wrap items-center gap-2" role="group">
						<span>{m.m_telegram_engine_reset_confirm_text()}</span>
						<Button type="button" loading={resetPending} disabled={resetPending} onclick={doReset}>
							{m.m_telegram_engine_reset_confirm()}
						</Button>
						<Button type="button" disabled={resetPending} onclick={() => (resetConfirm = false)}>
							{m.m_telegram_engine_cancel()}
						</Button>
					</div>
				{/if}
			</div>
		</Card>
	{/if}
</PageContainer>
