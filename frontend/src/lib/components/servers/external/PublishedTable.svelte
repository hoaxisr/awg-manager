<script lang="ts">
	// Таблица «Опубликовано в интернете»: точки входа VLESS и адреса Telegram
	// одной таблицей. Статусы и разведка KeenDNS приходят со страницы; конфиги
	// VLESS (с Reality и тюнингом — для окна точки входа) и Telegram таблица
	// читает сама и перечитывает по servers.ingress. Недоступный сервис —
	// плашка с причиной, строки другого остаются.
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { m } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { notifyDeleteFailure } from '$lib/utils/failure';
	import { onResourceInvalidated } from '$lib/stores/storeRegistry';
	import { lastServerVerification } from '$lib/stores/serverVerification';
	import { LoadError } from '$lib/components/layout';
	import { Button, ConfirmModal, RowMenuItem } from '$lib/components/ui';
	import TunnelTable from '$lib/components/tunnels/table/TunnelTable.svelte';
	import type { RowTone, TunnelColumn, TunnelRowView } from '$lib/components/tunnels/table/types';
	import type { TgWebProxyConfig, TgWebProxyStatus, XHTTPTuning, XrayConfig, XrayStatus } from '$lib/types';
	import type { XrayRealityState } from '$lib/types/xray';
	import type { KeenDNSDiscovery } from '$lib/types/serverWizard';
	import VlessEndpointEditor from '../vless/VlessEndpointEditor.svelte';
	import TgSettingsEditor from '../telegram/TgSettingsEditor.svelte';
	import { removeVlessEndpoint, VLESS_REALITY_KEY, type VlessEndpointTarget } from '../vless/vlessData';
	import { buildPublishedRows, type PublishedRow, type PublishedState } from './publishedRows';

	interface Props {
		xrayStatus: XrayStatus | null;
		/** Причина неудачного чтения статуса VLESS; пусто — ошибки нет. */
		xrayError: unknown;
		tgStatus: TgWebProxyStatus | null;
		tgError: unknown;
		keendnsDiscovery: KeenDNSDiscovery | null;
		/** «Добавить» — мастер внешнего доступа. */
		onadd: () => void;
		/** Мастер из настроек Telegram. */
		onopenwizard: () => void;
		onrefreshxray: () => void | Promise<void>;
		onrefreshtg: () => void | Promise<void>;
	}

	let { xrayStatus, xrayError, tgStatus, tgError, keendnsDiscovery, onadd, onopenwizard, onrefreshxray, onrefreshtg }: Props =
		$props();


	let xrayConfig = $state<XrayConfig | null>(null);
	let xrayConfigError = $state.raw<unknown>(null);
	let tuning = $state<XHTTPTuning | null>(null);
	let reality = $state<XrayRealityState | null>(null);
	let realityError = $state.raw<unknown>(null);
	let tgConfig = $state<TgWebProxyConfig | null>(null);
	let tgConfigError = $state.raw<unknown>(null);
	// Ответ устаревшего чтения не перетирает более свежий.
	let xraySeq = 0;
	let tgSeq = 0;

	// Сбой перечитывания оставляет прежние данные; причина видна, только если данных нет.
	async function loadXray(): Promise<void> {
		const my = ++xraySeq;
		let rErr: unknown = null;
		try {
			const [c, t, r] = await Promise.all([
				api.getXrayServerConfig(),
				api.getXrayTuning().catch(() => tuning),
				api.getXrayReality(false).catch((e) => {
					rErr = e;
					return reality;
				}),
			]);
			if (my !== xraySeq) return;
			xrayConfig = c;
			tuning = t;
			reality = r;
			realityError = rErr;
			xrayConfigError = null;
		} catch (e) {
			if (my === xraySeq) xrayConfigError = e;
		}
	}

	async function loadTg(): Promise<void> {
		const my = ++tgSeq;
		try {
			const c = await api.getTgWebProxyConfig();
			if (my !== tgSeq) return;
			tgConfig = c;
			tgConfigError = null;
		} catch (e) {
			if (my === tgSeq) tgConfigError = e;
		}
	}

	onMount(() => {
		void loadXray();
		void loadTg();
		return onResourceInvalidated('servers.ingress', () => {
			void loadXray();
			void loadTg();
		});
	});

	const published = $derived(
		buildPublishedRows({ xrayStatus, xrayConfig, reality, tgStatus, tgConfig, verification: $lastServerVerification }),
	);

	interface Problem {
		key: string;
		title: string;
		/** Сервиса нет — почему. */
		reason?: string;
		/** Данные не прочитаны: чем кончился запрос и как его повторить. */
		error?: unknown;
		retry?: () => unknown;
	}

	// Почему сервиса нет в таблице: не установлен или его данные не прочитаны.
	const problems = $derived.by<Problem[]>(() => {
		const out: Problem[] = [];
		if (xrayError) out.push({ key: 'xray', title: m.servers_ext_published_vless_load_error(), error: xrayError, retry: onrefreshxray });
		else if (xrayStatus && !xrayStatus.installed)
			out.push({
				key: 'xray',
				title: m.servers_vless_not_installed_title(),
				reason: xrayStatus.unavailable_reason || xrayStatus.error || m.servers_vless_not_installed_desc(),
			});
		else if (xrayConfigError && !xrayConfig)
			out.push({ key: 'xray', title: m.servers_ext_published_vless_load_error(), error: xrayConfigError, retry: loadXray });
		else if (realityError && !reality && xrayConfig)
			out.push({ key: 'reality', title: m.servers_ext_published_reality_load_error(), error: realityError, retry: loadXray });
		if (tgError) out.push({ key: 'tg', title: m.servers_ext_published_tg_load_error(), error: tgError, retry: onrefreshtg });
		else if (tgStatus && !tgStatus.installed)
			out.push({ key: 'tg', title: m.servers_tg_not_installed_title(), reason: m.servers_tg_not_installed_desc() });
		else if (tgConfigError && !tgConfig)
			out.push({ key: 'tg', title: m.servers_ext_published_tg_load_error(), error: tgConfigError, retry: loadTg });
		return out;
	});

	// Данные ещё в пути: статус или конфиг сервиса не пришли и ошибки нет.
	const loading = $derived(
		(!xrayStatus && !xrayError) ||
			(!tgStatus && !tgError) ||
			(Boolean(xrayStatus?.installed) && !xrayConfig && !xrayConfigError) ||
			(Boolean(tgStatus?.installed) && !tgConfig && !tgConfigError),
	);

	const STATE: Record<PublishedState, { tone: RowTone; label: () => string }> = {
		ok: { tone: 'success', label: () => m.servers_ext_published_state_ok() },
		off: { tone: 'muted', label: () => m.servers_ext_published_state_off() },
		warn: { tone: 'warning', label: () => m.servers_ext_published_state_warn() },
	};

	function checkCell(c: PublishedRow['check']): { text: string; tone: RowTone } | string {
		if (c === 'ok') return { text: m.servers_ext_published_check_ok(), tone: 'success' };
		if (c === 'warning') return { text: m.servers_ext_published_check_warning(), tone: 'warning' };
		if (c === 'blocked') return { text: m.servers_ext_published_check_blocked(), tone: 'danger' };
		return '';
	}

	const columns = $derived<TunnelColumn[]>([
		{ id: 'text', key: 'service', label: m.servers_ext_published_col_service() },
		{ id: 'text', key: 'method', label: m.servers_ext_published_col_method(), phone: true },
		{ id: 'state', label: m.tunnels_col_state() },
		{ id: 'text', key: 'check', label: m.servers_ext_published_col_check() },
	]);

	const byKey = $derived(new Map(published.map((r) => [r.key, r])));

	const rows = $derived<TunnelRowView[]>(
		published.map((r) => ({
			key: r.key,
			name: r.address ?? m.servers_xray_address_unknown(),
			copy: r.address ?? undefined,
			onopen: () => edit(r),
			state: { label: STATE[r.state].label(), tone: STATE[r.state].tone },
			cells: {
				service: r.service === 'vless' ? 'VLESS' : 'Telegram',
				method: r.method,
				check: checkCell(r.check),
			},
		})),
	);

	// Окна.
	let vlessTarget = $state<VlessEndpointTarget | null>(null);
	let tgOpen = $state(false);
	let confirmRow = $state<PublishedRow | null>(null);
	let deleting = $state(false);

	const vlessContext = $derived(
		xrayConfig
			? { config: xrayConfig, endpoints: xrayConfig.endpoints ?? [], tuning, keendnsDiscovery, realityState: reality }
			: null,
	);

	function edit(r: PublishedRow): void {
		if (r.target.kind === 'vless') vlessTarget = r.target.endpoint;
		else tgOpen = true;
	}

	function vlessChanged(): void {
		void loadXray();
		void onrefreshxray();
	}

	function endpointKey(r: PublishedRow): string {
		return r.target.kind === 'vless' && r.target.endpoint.kind === 'endpoint'
			? r.target.endpoint.endpoint.id
			: VLESS_REALITY_KEY;
	}

	/** Имя точки входа — как в таблице VLESS. */
	function endpointName(r: PublishedRow): string {
		if (r.target.kind === 'vless' && r.target.endpoint.kind === 'endpoint') {
			const ep = r.target.endpoint.endpoint;
			return ep.name || ep.public_domain;
		}
		return r.address ?? endpointKey(r);
	}

	async function remove(): Promise<void> {
		const r = confirmRow;
		if (!r || deleting) return;
		const key = endpointKey(r);
		deleting = true;
		try {
			await removeVlessEndpoint(key);
			notifications.success(
				key === VLESS_REALITY_KEY ? m.servers_xray_reality_deleted() : m.servers_xray_route_deleted({ name: endpointName(r) }),
			);
			confirmRow = null;
			vlessChanged();
		} catch (e) {
			notifyDeleteFailure(key === VLESS_REALITY_KEY ? 'Reality TLS' : endpointName(r), e);
		} finally {
			deleting = false;
		}
	}
</script>

<section class="kv-section">
	<div class="kv-sub-head">
		<h2 class="kv-title">{m.servers_ext_published_title()}</h2>
		<div class="kv-sub-tools">
			<Button size="sm" onclick={onadd}>{m.common_add()}</Button>
		</div>
	</div>
	<p class="kv-desc">{m.servers_ext_published_desc()}</p>

	{#each problems as p (p.key)}
		{#if p.retry}
			<LoadError title={p.title} error={p.error} onretry={p.retry} />
		{:else}
			<div class="kv-plate">
				<b>{p.title}</b>
				<span>{p.reason}</span>
			</div>
		{/if}
	{/each}

	{#if rows.length > 0}
		<TunnelTable
			ariaLabel={m.servers_ext_published_title()}
			nameLabel={m.servers_ext_published_col_address()}
			{columns}
			{rows}
		>
			{#snippet menu(row, close)}
				{@const r = byKey.get(row.key)}
				{#if r}
					<RowMenuItem {close} onclick={() => goto(r.service === 'vless' ? '/servers/vless' : '/servers/telegram')}>
						{m.servers_ext_published_open_service()}
					</RowMenuItem>
					<RowMenuItem {close} onclick={() => edit(r)}>{m.common_edit()}</RowMenuItem>
					{#if r.deletable}
						<RowMenuItem {close} danger onclick={() => (confirmRow = r)}>{m.common_delete()}</RowMenuItem>
					{/if}
				{/if}
			{/snippet}
		</TunnelTable>
	{:else if loading}
		<div role="status" aria-label={m.servers_ext_published_title()}>
			<div class="skeleton" style="height: 6rem; width: 100%; margin-top: 12px;"></div>
		</div>
	{:else if problems.length === 0}
		<div class="kv-plate">{m.servers_ext_published_empty()}</div>
	{/if}
</section>

{#if vlessTarget && vlessContext}
	<VlessEndpointEditor
		target={vlessTarget}
		context={vlessContext}
		onclose={() => (vlessTarget = null)}
		onsaved={vlessChanged}
	/>
{/if}

{#if tgOpen && tgStatus}
	<TgSettingsEditor
		status={tgStatus}
		{onopenwizard}
		onclose={() => (tgOpen = false)}
		onsaved={() => {
			void onrefreshtg();
			void loadTg();
		}}
	/>
{/if}

{#if confirmRow}
	<ConfirmModal
		open
		title={m.servers_vless_endpoint_delete_title()}
		message={endpointKey(confirmRow) === VLESS_REALITY_KEY
			? m.servers_xray_reality_delete_confirm()
			: m.servers_xray_route_delete_confirm({ name: endpointName(confirmRow) })}
		confirmLabel={m.common_delete()}
		variant="danger"
		busy={deleting}
		onConfirm={remove}
		onClose={() => !deleting && (confirmRow = null)}
	/>
{/if}
