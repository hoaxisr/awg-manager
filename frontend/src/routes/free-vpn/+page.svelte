<script lang="ts">
	import { page } from '$app/stores';
	import { AlertTriangle, RefreshCcw } from 'lucide-svelte';
	import { api } from '$lib/api/client';
	import { m } from '$lib/i18n';
	import { PageContainer, PageHeader } from '$lib/components/layout';
	import { Button, Card, Tabs } from '$lib/components/ui';
	import type { Tab } from '$lib/components/ui/tabs-model';
	import RichText from '$lib/components/ui/RichText.svelte';
	import { notifications } from '$lib/stores/notifications';
	import type { WarpConfig, WarpRouteRef } from '$lib/types/warpscout';
	import WarpAccountChip from '$lib/components/warpscout/WarpAccountChip.svelte';
	import WarpAwgPopover from '$lib/components/warpscout/WarpAwgPopover.svelte';
	import WarpRoutePicker from '$lib/components/warpscout/WarpRoutePicker.svelte';
	import WarpScannerCard from '$lib/components/warpscout/WarpScannerCard.svelte';
	import WarpAutopilotCard from '$lib/components/warpscout/WarpAutopilotCard.svelte';
	import ProtonCard from '$lib/components/warpscout/ProtonCard.svelte';
	import { createFreeVpnState } from '$lib/components/warpscout/freeVpnState.svelte';
	import {
		isValidContentPadding,
		isValidDomainListInput,
		routeDisplayLabel,
		sanitizeConfig,
		sectionEqual,
		syncDraft,
		warpErrorMessage,
		withSection,
	} from '$lib/components/warpscout/warpscoutUi';
	import type { ConfigSection } from '$lib/components/warpscout/warpscoutUi';

	type TabId = 'search' | 'autopilot' | 'proton';
	const TAB_IDS: readonly TabId[] = ['search', 'autopilot', 'proton'];

	const st = createFreeVpnState();

	// Черновик конфигурации для нынешних карточек: профили автопилота и
	// параметры AWG. У каждой части своё «Сохранить»; часть без локальных
	// правок следует за сервером.
	let draft = $state<WarpConfig>({
		profileMode: 'single',
		autoRename: true,
		profiles: [],
		awg: { signatureProfile: 'quic_initial', jc: 4, jmin: 40, jmax: 70 },
	});
	st.onConfig = (prev, next, force) => {
		draft = syncDraft(draft, prev, next, force);
	};

	$effect(() => st.start());

	const ws = $derived(st.ws);
	const profilesDirty = $derived(!!ws && !sectionEqual(draft, ws.config, 'profiles'));
	const awgDirty = $derived(!!ws && !sectionEqual(draft, ws.config, 'awg'));

	// Каждое «Сохранить» отправляет серверную конфигурацию плюс только свою
	// часть: несохранённые правки соседней части на сервер не уходят.
	async function saveSection(section: ConfigSection, okMessage: string): Promise<boolean> {
		if (!ws) return false;
		if (section === 'awg') {
			if (!isValidContentPadding(draft.awg.contentPadding)) {
				notifications.error(m.warpscout_awg3_padding_invalid());
				return false;
			}
			if (
				draft.awg.signatureProfile !== 'custom' &&
				draft.awg.signatureProfile !== 'none' &&
				draft.awg.signatureHostPreset === 'custom' &&
				!isValidDomainListInput(draft.awg.signatureDomain)
			) {
				notifications.error(m.warpscout_awg_domain_invalid());
				return false;
			}
		}
		const payload = withSection(ws.config, sanitizeConfig(draft), section);
		if (section === 'profiles') {
			const missing = payload.profiles.find((p) => !p.targetId);
			if (missing) {
				notifications.error(
					m.warpscout_profile_missing_target({ name: missing.name || m.warpscout_unnamed() }),
				);
				return false;
			}
		}
		const patch: Partial<WarpConfig> =
			section === 'awg'
				? { awg: payload.awg }
				: {
						autoRename: payload.autoRename,
						profileMode: payload.profileMode,
						activeProfileId: payload.activeProfileId,
						profiles: payload.profiles,
					};
		const ok = await st.saveConfig(patch);
		if (ok) notifications.success(okMessage);
		return ok;
	}

	function resetSection(section: ConfigSection): void {
		if (ws) draft = withSection(draft, ws.config, section);
	}

	// Маршрут сканера сохраняется сразу, одним щелчком.
	async function selectScanRoute(ifname: string): Promise<void> {
		const name = ifname.trim();
		const label = name ? routeDisplayLabel(routes, defaultWan, name) : m.warpscout_route_main_wan();
		if (await st.saveConfig({ scanInterface: name || undefined })) {
			notifications.success(m.warpscout_route_saved({ label }));
		}
	}

	async function resetProfileStats(profileId: string): Promise<void> {
		try {
			await api.warpscoutResetStats(profileId);
			notifications.success(m.warpscout_stats_reset_ok());
			await st.reload();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		}
	}

	async function clearSwapHistory(): Promise<void> {
		try {
			await api.warpscoutClearHistory();
			notifications.success(m.warpscout_history_cleared_ok());
			await st.reload();
		} catch (e) {
			notifications.error(warpErrorMessage(e));
		}
	}

	const routes = $derived<WarpRouteRef[]>(ws?.routes ?? []);
	const defaultWan = $derived(ws?.defaultWan ?? '');
	const scanIface = $derived((ws?.config.scanInterface ?? '').trim());
	const routeSummary = $derived(routeDisplayLabel(routes, defaultWan, scanIface));

	const history = $derived((ws?.history ?? []).slice(0, 30));
	const account = $derived(ws?.account ?? null);
	const usedIpv4 = $derived(ws?.usedIpv4 ?? []);

	const fromUrl = $page.url.searchParams.get('tab');
	let activeTab = $state<TabId>(TAB_IDS.find((t) => t === fromUrl) ?? 'search');
	const scanHitsCount = $derived(ws?.scan?.hits?.length ?? 0);
	const activeProfilesCount = $derived((ws?.config?.profiles ?? []).filter((p) => p.enabled).length);
	const tabs = $derived<Tab[]>([
		{ id: 'search', label: m.freevpn_tab_search(), badge: scanHitsCount || undefined },
		{ id: 'autopilot', label: m.freevpn_tab_autopilot(), badge: activeProfilesCount || undefined },
		{ id: 'proton', label: 'ProtonVPN' },
	]);
</script>

<svelte:head>
	<title>{m.nav_item_freevpn()} - AWG Manager</title>
</svelte:head>

<PageContainer width="full">
	<PageHeader title={m.nav_item_freevpn()} description={m.freevpn_page_desc()} />

	{#if ws}
		{#if !ws.engine.available}
			<div class="banner warn">
				<AlertTriangle size={15} />
				<div>
					<b>{m.warpscout_err_engine_missing()}</b>
					<div class="muted">
						<RichText
							text={m.warpscout_engine_expected_at({
								path: ws.engine.path || '/opt/sbin/awgm-warpscout',
							})}
						/>
					</div>
				</div>
			</div>
		{/if}
		{#if st.loadError}
			<div class="banner err">
				<AlertTriangle size={15} />
				<span>{m.warpscout_conn_lost({ err: st.loadError })}</span>
			</div>
		{/if}
		{#if ws.accountUnreadable}
			<div class="banner err">
				<AlertTriangle size={15} />
				<span>{m.warpscout_acct_unreadable()}</span>
			</div>
		{/if}
	{/if}

	<Tabs {tabs} active={activeTab} onchange={(id) => (activeTab = id as TabId)} urlParam="tab" defaultTab="search" />

	<div class="free-vpn">
		{#if st.loadError && !ws}
			<Card padding="sm">
				<div class="error-box">
					<AlertTriangle size={16} />
					<span>{m.warpscout_load_failed({ err: st.loadError })}</span>
					<Button size="sm" onclick={() => st.reload()}>
						{#snippet iconBefore()}<RefreshCcw size={14} />{/snippet}
						{m.common_retry()}
					</Button>
				</div>
			</Card>
		{:else if !ws}
			<Card padding="sm"><p class="note">{m.common_loading()}</p></Card>
		{:else if activeTab === 'search'}
			<!-- Шапка: слева учётная запись и обфускация AWG, справа — маршрут сканера -->
			<div class="top-bar">
				<div class="chips-left">
					<WarpAccountChip
						{account}
						targets={st.targets}
						{usedIpv4}
						accountKeyInUseBy={ws.accountKeyInUseBy ?? ''}
						accountKeyCheckError={ws.accountKeyCheckError ?? ''}
						onchanged={() => st.reload()}
					/>
					<WarpAwgPopover
						bind:awg={draft.awg}
						obfuscationSources={ws.obfuscationSources ?? []}
						dirty={awgDirty}
						saving={st.saving}
						findJunk={ws.findJunk ?? null}
						engineAvailable={ws.engine.available}
						hasAccount={!!account}
						scanRunning={ws.scan.running}
						scanInterface={scanIface}
						supportsAsc3={ws.supportsAsc3 ?? false}
						supportsKernelAwg31={ws.supportsKernelAwg31 ?? false}
						onsave={() => saveSection('awg', m.warpscout_awg_saved())}
						onreset={() => resetSection('awg')}
						onfindjunkchanged={() => st.reload()}
						onfindjunkapplied={async (awg) => {
							notifications.success(m.warpscout_findjunk_applied_ok());
							await st.applyAwg(awg);
						}}
					/>
				</div>

				<div class="chips-right">
					<WarpRoutePicker {routes} {defaultWan} selected={scanIface} onselect={selectScanRoute} />
				</div>
			</div>

			<WarpScannerCard
				scan={ws.scan}
				engineAvailable={ws.engine.available}
				hasAccount={!!account}
				accountAddressV4={account?.addressV4 ?? ''}
				targets={st.targets}
				{usedIpv4}
				{routes}
				obfuscationSources={ws.obfuscationSources ?? []}
				globalAwg={ws.config.awg}
				scanInterface={scanIface}
				{routeSummary}
				autoRename={ws.config.autoRename !== false}
				autopilotLocked={profilesDirty}
				findJunkRunning={ws.findJunk?.running ?? false}
				onchanged={() => st.reload()}
				ontargetschanged={() => st.reloadTargets()}
			/>
		{:else if activeTab === 'autopilot'}
			<WarpAutopilotCard
				bind:config={draft}
				targets={st.targets}
				watch={ws.watch ?? []}
				stats={ws.stats ?? []}
				{history}
				savedProfilesCount={ws.config.profiles.length}
				dirty={profilesDirty}
				saving={st.saving}
				onsave={async () => {
					await saveSection('profiles', m.warpscout_autopilot_saved());
				}}
				onreset={() => resetSection('profiles')}
				onresetstats={resetProfileStats}
				onclearhistory={clearSwapHistory}
			/>
		{:else}
			<ProtonCard
				account={ws.proton ?? null}
				unreadable={ws.protonUnreadable ?? false}
				targets={st.targets}
				{routeSummary}
				onchanged={() => st.reload()}
				ontargetschanged={() => st.reloadTargets()}
			/>
		{/if}
	</div>
</PageContainer>

<style>
	.free-vpn {
		display: flex;
		flex-direction: column;
		gap: 0.75rem;
		margin-top: 0.55rem;
	}
	.free-vpn :global(.pop-hint) {
		margin: 0;
		font-size: 0.72rem;
		line-height: 1.38;
		color: var(--color-text-muted);
	}
	.top-bar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 0.5rem 0.75rem;
		flex-wrap: wrap;
	}
	.chips-left {
		display: flex;
		align-items: center;
		gap: 0.45rem;
		flex-wrap: wrap;
		min-width: 0;
		max-width: 100%;
	}
	.chips-right {
		display: flex;
		align-items: center;
		margin-left: auto;
		min-width: 0;
		max-width: 100%;
	}
	.banner {
		display: flex;
		align-items: flex-start;
		gap: 0.55rem;
		margin-bottom: 0.6rem;
		padding: 0.55rem 0.8rem;
		border-radius: var(--radius-sm);
		font-size: 0.78rem;
		color: var(--color-text-primary);
	}
	.banner.warn {
		background: var(--color-warning-tint);
		border: 1px solid var(--color-warning-border);
	}
	.banner.err {
		background: var(--color-error-tint);
		border: 1px solid var(--color-error-border);
	}
	.error-box {
		display: flex;
		align-items: center;
		gap: 0.6rem;
		color: var(--color-error);
		font-size: 0.8125rem;
		flex-wrap: wrap;
	}
	.note {
		margin: 0;
		font-size: 0.78rem;
		color: var(--color-text-secondary);
	}
	.muted {
		color: var(--color-text-muted);
	}

	@media (max-width: 768px) {
		.free-vpn {
			padding-bottom: 3.75rem;
		}
	}

	@media (max-width: 720px) {
		.chips-right {
			width: 100%;
			margin-left: 0;
		}
		/* Чип маршрута на узком экране занимает всю строку. */
		.chips-right :global(.pop-anchor),
		.chips-right :global(.status-chip) {
			width: 100%;
		}
		.chips-right :global(.chev) {
			margin-left: auto;
		}
	}
</style>
