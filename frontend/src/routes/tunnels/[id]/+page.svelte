<script lang="ts">
	import { page } from '$app/stores';
	import { m } from '$lib/i18n';
	import { beforeNavigate, goto } from '$app/navigation';
	import { onMount, untrack } from 'svelte';
	import { tunnels } from '$lib/stores/legacyTunnels';
	import { notifications } from '$lib/stores/notifications';
	import { api } from '$lib/api/client';
	import type { AWGTunnel, SystemInfo, TunnelObfuscator } from '$lib/types';
	import type { EditTunnel } from '$lib/schemas/tunnel';
	import { PageContainer, LoadError, LoadingSpinner } from '$lib/components/layout';
	import { BackLink, ConfirmModal, Tabs } from '$lib/components/ui';
	import { AWGAdvancedParams, ObfuscatorParams, ReplaceTunnelConfigModal } from '$lib/components/tunnels';
	import TunnelEditHeader from '$lib/components/tunnels/TunnelEditHeader.svelte';
	import TunnelBasicForm from '$lib/components/tunnels/edit/TunnelBasicForm.svelte';
	import TunnelRoutingForm from '$lib/components/tunnels/edit/TunnelRoutingForm.svelte';
	import TunnelStatusPanel from '$lib/components/tunnels/edit/TunnelStatusPanel.svelte';
	import { SettingsSectionLabel } from '$lib/components/settings';
	import { awgParamHints } from '$lib/utils/awgParamHints';
	import { awgProxyOutdated, backendLabel, supportsAwg3, supportsAwg31OnNativeWG } from '$lib/utils/backendAvailability';
	import { notifyFailure } from '$lib/utils/failure';
	import { errorTab, formFromTunnel, joinAddress, payloadFromForm, splitAddress, tunnelFormErrors } from '$lib/utils/tunnelForm';
	import { tunnelState } from '$lib/utils/legacyTunnelState';
	import { isTunnelOn } from '$lib/utils/tunnelStatus';
	import { Shuffle } from 'lucide-svelte';

	const tunnelId = $derived($page.params.id ?? '');
	const hints = $derived(awgParamHints());
	const connectivity = tunnels.connectivityMap;

	let tunnel = $state<AWGTunnel | null>(null);
	let systemInfo = $state<SystemInfo | null>(null);
	let loadError = $state<unknown>(null);
	let saving = $state<'save' | 'restart' | null>(null);
	let replaceModalOpen = $state(false);

	// ─── Форма ───────────────────────────────────────────────────
	/** Поля, какими они пришли с туннелем: от них считаются правки. */
	let base = $state<EditTunnel | null>(null);
	let form = $state<EditTunnel | null>(null);
	let ipv4Address = $state('');
	let ipv6Address = $state('');
	// Параметры обфускатора живут отдельным состоянием: общая editTunnelSchema —
	// плоская форма WireGuard, обфускатор в неё не вписывается.
	let obf = $state<TunnelObfuscator | null>(null);
	/** Сохранить уже пробовали: с этого момента ошибки видны у полей. */
	let attempted = $state(false);

	const current = $derived(form && { ...form, address: joinAddress(ipv4Address, ipv6Address) });
	const errors = $derived(attempted && current && base ? tunnelFormErrors(current, base, obf !== null) : {});
	const obfError = $derived(
		attempted && obf && !/^\[?[^\s\]]+\]?:\d{1,5}$/.test(obf.target.trim()) ? m.validation_endpoint_host_port() : '',
	);
	// Пустой ключ бэкенд молча пропускает (оставляет прежний), а «Сохранено»
	// выглядело бы как успех правки (F119 6.5).
	const obfKeyError = $derived(attempted && obf && !obf.key.trim() ? m.tunnel_detail_need_key() : '');
	const dirty = $derived(
		!!tunnel && !!current && !!base &&
			JSON.stringify(payloadFromForm(current, tunnel, obf)) !==
				JSON.stringify(payloadFromForm(base, tunnel, tunnel.obfuscator ?? null)),
	);

	function fillForm(t: AWGTunnel): void {
		base = formFromTunnel(t);
		form = { ...base };
		({ v4: ipv4Address, v6: ipv6Address } = splitAddress(base.address));
		obf = t.obfuscator ? { ...t.obfuscator } : null;
		attempted = false;
	}

	// ─── Вкладки ─────────────────────────────────────────────────
	type TunnelDetailTab = 'basic' | 'obfuscation' | 'obfuscator' | 'routing';
	let activeTab = $state<TunnelDetailTab>('basic');
	// У обфусцированного туннеля обычный WireGuard без AWG-параметров: вкладка
	// «Маскировка» уступает место «Обфускатору».
	const detailTabs = $derived([
		{ id: 'basic', label: m.tunnel_detail_tab_basic() },
		...(obf ? [{ id: 'obfuscator', label: m.tunnel_detail_tab_obfuscator() }] : [{ id: 'obfuscation', label: m.tunnel_detail_tab_obfuscation() }]),
		{ id: 'routing', label: m.tunnel_detail_tab_routing() },
	]);

	// ─── Что умеет система ───────────────────────────────────────
	// AWG 3.0 идёт от версии kernel-модуля, AWG 3.1 на NativeWG — от версии
	// awg_proxy.ko: у бэкендов разные модули и разные версии.
	// Модуль в ядре старее того, что принёс IPK: awg_proxy не перезагружается,
	// пока у него есть живые слоты, поэтому при поднятом туннеле апгрейд ждёт
	// перезагрузки роутера — и до неё AWG 3.1 недоступен без видимой причины.
	// С 5.02.A.11 ASC прошивки сам несёт все параметры 3.x: awg_proxy
	// NativeWG-туннелю не нужен, и его версия ничего не решает.
	const nativeASC3 = $derived(tunnel?.backend === 'nativewg' && !!systemInfo?.supportsWireguardASC3);
	const proxyOutdated = $derived(
		tunnel?.backend === 'nativewg' &&
			!nativeASC3 &&
			awgProxyOutdated(systemInfo?.awgProxyVersion, systemInfo?.awgProxyExpectedVersion),
	);
	const awg3Available = $derived(
		tunnel?.backend === 'nativewg'
			? nativeASC3 ||
					supportsAwg31OnNativeWG(systemInfo?.awgProxyVersion, systemInfo?.awgProxyExpectedVersion)
			: supportsAwg3(systemInfo?.kernelModuleLoadedVersion),
	);

	// ─── Живая строка из общего списка: состояние, трафик, защита ─
	const allTunnels = $derived($tunnels.data?.tunnels ?? []);
	const row = $derived(allTunnels.find((t) => t.id === tunnelId));
	const running = $derived(isTunnelOn(row?.status ?? tunnel?.state ?? ''));
	const locked = $derived(!!row?.locked);
	// Список не загрузился — состояние из самой карточки, без итога проверки связи.
	const liveState = $derived(
		row
			? tunnelState(row, $connectivity.get(row.id))
			: tunnel &&
					tunnelState({
						status: tunnel.state ?? 'stopped',
						enabled: tunnel.enabled,
						backend: tunnel.backend,
						connectivityCheck: tunnel.connectivityCheck,
						lastHandshake: tunnel.stateInfo?.lastHandshake,
					}),
	);

	/** Уход уже разрешён: больше не спрашивать. */
	let leaving = false;

	async function loadTunnel(): Promise<void> {
		const id = tunnelId;
		loadError = null;
		tunnel = null;
		try {
			const t = await api.getTunnel(id);
			// Пока ждали, открыли карточку другого туннеля.
			if (id !== tunnelId) return;
			fillForm(t);
			tunnel = t;
			// Набор вкладок зависит от obf: пришедшая из URL вкладка могла исчезнуть.
			if (!detailTabs.some((tab) => tab.id === activeTab)) activeTab = 'basic';
		} catch (e) {
			if (id === tunnelId) loadError = e;
		}
	}

	$effect(() => {
		void tunnelId;
		// Карточка другого туннеля — уход прежней состоялся, о её правках снова спрашиваем.
		leaving = false;
		untrack(() => void loadTunnel());
	});

	/** Туннель включили или выключили: от stateInfo зависит, правится ли адрес. Форму не трогаем. */
	async function refreshState(id: string): Promise<void> {
		try {
			const t = await api.getTunnel(id);
			if (tunnel?.id === id) {
				tunnel.state = t.state;
				tunnel.stateInfo = t.stateInfo;
			}
		} catch {
			// Останется прежнее; о неудаче самой операции уже сказало уведомление.
		}
	}

	let seen: { id: string; status: string } | null = null;
	$effect(() => {
		if (!row) return;
		const { id, status } = row;
		if (seen?.id === id && seen.status !== status) untrack(() => void refreshState(id));
		seen = { id, status };
	});

	onMount(() => {
		// Без сведений о системе карточка работает: скрыты лишь поля AWG 3.x.
		api.getSystemInfo().then((info) => (systemInfo = info)).catch(() => null);
	});

	// ─── Уход со страницы ────────────────────────────────────────
	/** Куда шли, когда спросили про несохранённые правки. */
	let leaveTo = $state<(() => void) | null>(null);

	beforeNavigate((nav) => {
		if (leaving || !dirty) return;
		// Вкладка браузера закрывается: свой вопрос здесь невозможен, спросит браузер.
		if (nav.willUnload) return nav.cancel();
		// Переключение вкладок карточки меняет только параметры адреса.
		if (!nav.to || nav.to.url.pathname === $page.url.pathname) return;
		const { url } = nav.to;
		const delta = nav.type === 'popstate' ? nav.delta : undefined;
		nav.cancel();
		leaveTo = () => (delta ? history.go(delta) : void goto(url));
	});

	function leave(): void {
		const go = leaveTo;
		leaveTo = null;
		leaving = true;
		go?.();
	}

	function toList(): void {
		leaving = true;
		void goto('/tunnels');
	}

	// ─── Действия ────────────────────────────────────────────────
	async function handleExport(): Promise<void> {
		if (!tunnel) return;
		const { name } = tunnel;
		try {
			const blob = await api.exportTunnel(tunnelId);
			const { downloadBlob } = await import('$lib/utils/download');
			downloadBlob(blob, name + '.conf');
		} catch (e) {
			notifyFailure((reason) => m.tunnel_detail_download_failed({ name, reason }), e);
		}
	}

	/** Форма верна; иначе показывает первую ошибку у её поля. */
	function valid(): boolean {
		attempted = true;
		if (obfError || obfKeyError) activeTab = 'obfuscator';
		else if (Object.keys(errors).length > 0) activeTab = errorTab(errors);
		else return true;
		notifications.error(m.tunnel_edit_fix_errors());
		return false;
	}

	async function save(restart: boolean): Promise<void> {
		if (!tunnel || !current || saving || locked || !valid()) return;
		const { name } = current;
		saving = restart ? 'restart' : 'save';
		try {
			const saved = await tunnels.update(tunnelId, payloadFromForm(current, tunnel, obf));
			saved.warnings?.forEach((w) => notifications.warning(w));
			if (restart) {
				try {
					await tunnels.restart(tunnelId);
				} catch (e) {
					notifyFailure((reason) => m.tunnel_saved_not_restarted({ name, reason }), e);
					return toList();
				}
				notifications.success(m.tunnel_detail_saved_restarted());
			} else {
				notifications.success(m.tunnel_detail_saved());
				if (saved.needsRestart) notifications.warning(m.tunnel_detail_saved_needs_restart());
			}
			toList();
		} catch (e) {
			notifyFailure((reason) => m.tunnel_save_failed({ name, reason }), e);
		} finally {
			saving = null;
		}
	}

	function handleKeydown(e: KeyboardEvent): void {
		if ((e.ctrlKey || e.metaKey) && e.key === 's') {
			e.preventDefault();
			void save(false);
		}
	}
</script>

<svelte:window onkeydown={handleKeydown} />

<svelte:head>
	<title>{tunnel?.name || m.tunnel_detail_title_fallback()} - AWG Manager</title>
</svelte:head>

{#if loadError}
	<PageContainer width="wide">
		<div class="load-failed">
			<div><BackLink href="/tunnels" /></div>
			<LoadError title={m.tunnel_detail_load_failed()} error={loadError} onretry={loadTunnel} />
		</div>
	</PageContainer>
{:else if !tunnel || !form}
	<PageContainer width="narrow">
		<div class="flex flex-col items-center gap-4 p-12">
			<LoadingSpinner size="lg" message={m.tunnels_loading()} />
		</div>
	</PageContainer>
{:else}
	<PageContainer width="wide">
		<TunnelEditHeader
			tunnelName={tunnel.name}
			{running}
			{locked}
			warpAutopilot={tunnel.warpAutopilot}
			{saving}
			onReplace={() => (replaceModalOpen = true)}
			onExport={handleExport}
			onSave={() => void save(false)}
			onSaveAndRestart={() => void save(true)}
		/>

		{#if row}
			<TunnelStatusPanel tunnel={row} ondeleted={toList} />
		{:else if $tunnels.error && !$tunnels.data}
			<div class="status-failed">
				<LoadError title={m.tunnel_status_load_failed()} error={$tunnels.error} onretry={() => tunnels.refetch()} />
			</div>
		{/if}

		<Tabs
			tabs={detailTabs}
			active={activeTab}
			onchange={(id) => (activeTab = id as TunnelDetailTab)}
			urlParam="tab"
			defaultTab="basic"
		/>

		<div class="tab-content">
			{#if activeTab === 'basic'}
				<TunnelBasicForm
					{tunnel}
					bind:form
					bind:ipv4Address
					bind:ipv6Address
					{errors}
					obfTarget={obf?.target}
					onsubmit={() => void save(false)}
				/>
			{:else if activeTab === 'obfuscation'}
				<div class="tab-form">
					{#if proxyOutdated}
						<p class="module-warn">
							{m.tunnel_detail_proxy_outdated({ loaded: systemInfo?.awgProxyVersion ?? '', expected: systemInfo?.awgProxyExpectedVersion ?? '' })}
						</p>
					{/if}
					<AWGAdvancedParams
						bind:form
						{errors}
						{hints}
						awg3={awg3Available}
						awg3Limited={tunnel.backend === 'nativewg' && !nativeASC3}
					/>
				</div>
			{:else if activeTab === 'obfuscator' && obf}
				<div class="tab-form">
					<section class="card obf-section">
						<SettingsSectionLabel label={m.tunnel_detail_section_obfuscator()} icon={Shuffle} tone="indigo" header />
						<div class="obf-fields">
							<ObfuscatorParams bind:obfuscator={obf} error={obfError} keyError={obfKeyError} />
						</div>
					</section>
				</div>
			{:else if activeTab === 'routing'}
				<TunnelRoutingForm bind:tunnel {allTunnels} isOS5={!!systemInfo?.isOS5} {locked} />
			{/if}
		</div>
	</PageContainer>

	<ReplaceTunnelConfigModal
		bind:open={replaceModalOpen}
		tunnelId={tunnel.id}
		tunnelName={tunnel.name}
		{running}
		liveState={liveState!}
		backendLabel={backendLabel(tunnel.backend || 'kernel')}
		ndmsName={tunnel.interfaceName ?? tunnel.id}
		onclose={() => (replaceModalOpen = false)}
		onreplaced={() => {
			replaceModalOpen = false;
			void loadTunnel();
		}}
	/>
{/if}

<ConfirmModal
	open={leaveTo !== null}
	title={m.tunnel_unsaved_title()}
	message={m.editor_discard_message()}
	confirmLabel={m.tunnel_unsaved_confirm()}
	cancelLabel={m.routing_page_stay()}
	onConfirm={leave}
	onClose={() => (leaveTo = null)}
/>

<style>
	.load-failed {
		display: flex;
		flex-direction: column;
		gap: 16px;
	}

	.status-failed {
		margin-bottom: 20px;
	}

	.module-warn {
		margin: 0 0 1rem;
		padding: 0.7rem 0.9rem;
		font-size: 0.85rem;
		color: var(--warning);
		background: color-mix(in srgb, var(--warning) 8%, transparent);
		border: 1px solid color-mix(in srgb, var(--warning) 30%, transparent);
		border-radius: 8px;
	}

	.obf-section {
		background: var(--color-settings-surface-bg);
	}

	.obf-fields {
		display: flex;
		flex-direction: column;
		gap: 14px;
	}
</style>
