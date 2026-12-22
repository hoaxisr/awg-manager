<script lang="ts">
	// Окно настроек Telegram-прокси (широкое): слева «Подключение», домены
	// веб-подключения и «Вышестоящие серверы», справа «Безопасность» и
	// «Диагностика» — группы вместо прежних вкладок. Конфиг читается при
	// открытии; черновик — с этого момента. Бэкенд принимает часть настроек и
	// не трогает остальное, поэтому «Сохранить» шлёт одним запросом только
	// изменённые группы. Действия безопасности выполняются сразу.
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { m, formatLocale, uiText, type UiText } from '$lib/i18n';
	import { api } from '$lib/api/client';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { LoadError } from '$lib/components/layout';
	import { Button, ConfirmModal, EditorShell, Input } from '$lib/components/ui';
	import type { TgWebProxyConfig, TgWebProxyStatus, TelegramUpstream, WebProxyEndpoint } from '$lib/types';
	import type { KeenDNSDiscovery } from '$lib/types/serverWizard';
	import TelegramUpstreamsEditor from '../TelegramUpstreamsEditor.svelte';
	import { directWanState, isCloudKeenDNSHost, isValidMtprotoDirectPort } from '../external-access/externalAccessModel';
	import {
		buildEditableUpstreams,
		cleanUpstreams,
		editableEndpoints,
		egressChoices,
		egressEntriesFrom,
		fallbackEgressEntries,
		getPresetMeta,
		primaryDirectDevice,
		upstreamsDraftError,
		type EgressEntry,
		tgError,
		tgErrorText,
	} from '../telegram-proxy/tgProxyModel';
	import TgDiagnostics from './TgDiagnostics.svelte';
	import TgEndpointsFields from './TgEndpointsFields.svelte';

	interface Props {
		/** Живой статус: строки безопасности и диагностики, не черновик. */
		status: TgWebProxyStatus;
		onclose: () => void;
		/**
		 * Настройки или ключи изменились — владелец перечитывает данные.
		 * linksUnchanged — выданные ссылки и секреты прежние (очистка кэша
		 * сканеров): раскрытые ссылки можно не забывать.
		 */
		onsaved: (linksUnchanged?: boolean) => void;
		/** Нет — ссылки на мастер в окне нет. */
		onopenwizard?: () => void;
	}

	let { status, onclose, onsaved, onopenwizard }: Props = $props();

	interface Draft {
		host: string;
		port: string;
		tls: string;
		endpoints: WebProxyEndpoint[];
		upstreams: TelegramUpstream[];
	}

	let config = $state<TgWebProxyConfig | null>(null);
	let loadError = $state.raw<unknown>(null);
	let egressEntries = $state<EgressEntry[]>([{ value: 'direct', name: '', available: true }]);
	let keendns = $state<KeenDNSDiscovery | null>(null);
	// Снимок на момент открытия (строкой — для сравнения групп) и черновик.
	let saved = $state.raw<Draft | null>(null);
	let draft = $state<Draft | null>(null);

	function fromConfig(c: TgWebProxyConfig): Draft {
		return {
			host: c.direct_host ?? '',
			port: c.direct_port ? String(c.direct_port) : '',
			tls: c.tls_domain ?? '',
			endpoints: editableEndpoints(c),
			upstreams: buildEditableUpstreams(c),
		};
	}

	async function load(): Promise<void> {
		loadError = null;
		try {
			const [c, caps] = await Promise.all([
				api.getTgWebProxyConfig(),
				api.getWizardCapabilities('tgwebproxy').catch(() => null),
			]);
			config = c;
			egressEntries = caps
				? egressEntriesFrom(caps.egress_options ?? [], c.upstream_device)
				: fallbackEgressEntries(c.upstream_device);
			keendns = caps?.keendns ?? null;
			saved = fromConfig(c);
			draft = structuredClone(saved);
		} catch (e) {
			loadError = tgError(e);
		}
	}

	onMount(load);

	const egressOptions = $derived(egressChoices(egressEntries));

	const changed = $derived.by(() => {
		if (!draft || !saved) return { connection: false, endpoints: false, upstreams: false, host: false, port: false, tls: false };
		const host = draft.host.trim() !== saved.host;
		const port = draft.port.trim() !== saved.port;
		const tls = draft.tls.trim() !== saved.tls;
		return {
			host,
			port,
			tls,
			connection: host || port || tls,
			endpoints: JSON.stringify(draft.endpoints) !== JSON.stringify(saved.endpoints),
			upstreams: JSON.stringify(draft.upstreams) !== JSON.stringify(saved.upstreams),
		};
	});
	const dirty = $derived(changed.connection || changed.endpoints || changed.upstreams);

	// Подсказки адреса: KeenDNS третьего уровня и белый IP из разведки мастера.
	const keenDomain = $derived(keendns?.enabled && keendns.domain ? keendns.domain.trim() : '');
	const keenDirect = $derived(Boolean(keendns?.enabled && keendns.mode === 'direct'));
	const whiteIp = $derived(keendns?.wan_ip && !keendns.wan_ip_private ? keendns.wan_ip.trim() : '');
	const cloudHost = $derived(
		Boolean(draft && config?.scenario !== 'cdn_http' && isCloudKeenDNSHost(draft.host, keenDomain, keenDirect)),
	);
	const wanState = $derived(
		draft ? directWanState(config?.scenario, draft.host, Number(draft.port.trim()) || undefined) : 'unused',
	);
	const portShown = $derived(Number(draft?.port.trim()) || 8443);

	let busy = $state(false);
	let portError = $state<UiText>('');
	let tlsError = $state<UiText>('');
	let upstreamError = $state<UiText>('');
	let saveError = $state<UiText>('');
	let shell = $state<{ requestClose: (then?: () => void) => void } | null>(null);

	async function save(): Promise<void> {
		if (busy) return;
		portError = tlsError = upstreamError = saveError = '';
		if (!draft || !dirty) {
			onclose();
			return;
		}
		const patch: Partial<TgWebProxyConfig> = {};
		if (changed.host) patch.direct_host = draft.host.trim();
		if (changed.port) {
			// Сохранённый прежде порт сохранению не мешает (его не шлём), новый обязан быть допустимым.
			const n = Number(draft.port.trim());
			if (!isValidMtprotoDirectPort(n)) portError = () => m.servers_ext_wiz_s3_direct_port_invalid();
			else patch.direct_port = n;
		}
		if (changed.tls) {
			// Пустой TLS-домен бэкенд молча пропускает — не делаем вид, что сохранили.
			if (!draft.tls.trim()) tlsError = () => m.servers_tg_tls_domain_required();
			else patch.tls_domain = draft.tls.trim();
		}
		if (changed.endpoints && draft.endpoints.length > 0) {
			patch.endpoints = draft.endpoints.map((ep) => {
				const meta = getPresetMeta(ep.preset);
				return { ...ep, preset: meta.id, is_cdn: meta.is_cdn, carrier_mode: ep.carrier_mode || meta.carrier_mode };
			});
			const first = patch.endpoints[0];
			patch.network_preset = first.preset;
			patch.carrier_mode = first.carrier_mode;
		}
		if (changed.upstreams) {
			const invalid = upstreamsDraftError(draft.upstreams);
			if (invalid) {
				upstreamError = invalid;
			} else {
				const clean = cleanUpstreams(draft.upstreams);
				patch.upstreams = clean;
				patch.upstream_device = primaryDirectDevice(clean);
			}
		}
		if (portError || tlsError || upstreamError) return;
		busy = true;
		try {
			await api.updateTgWebProxyConfig(patch);
			notifications.success(m.servers_tg_settings_saved());
			onsaved();
			onclose();
		} catch (e) {
			const error = tgErrorText(e, m.servers_tg_settings_save_error());
			saveError = () => m.servers_tg_save_failed({ error });
		} finally {
			busy = false;
		}
	}

	// Безопасность: действие — после подтверждения, сразу, окно остаётся.
	type SecurityAction = 'rotate_secret' | 'revoke_legacy' | 'clear_scanner_cache';
	let confirm = $state<SecurityAction | null>(null);
	let acting = $state(false);

	const SECURITY: Record<
		SecurityAction,
		{ title: () => string; message: () => string; secondary?: () => string; label: () => string; ok: () => string; fail: () => string }
	> = {
		rotate_secret: {
			title: () => m.servers_tg_rotate_title(),
			message: () => m.servers_tg_rotate_body(),
			secondary: () => `${m.servers_tg_rotate_grace_label()} ${m.servers_tg_rotate_grace_text()}`,
			label: () => m.servers_tg_rotate_confirm(),
			ok: () => m.servers_tg_rotate_success(),
			fail: () => m.servers_tg_rotate_error(),
		},
		revoke_legacy: {
			title: () => m.servers_tg_revoke_title(),
			message: () => m.servers_tg_revoke_body(),
			secondary: () => m.servers_tg_revoke_note(),
			label: () => m.servers_tg_revoke_confirm(),
			ok: () => m.servers_tg_revoke_success(),
			fail: () => m.servers_tg_revoke_error(),
		},
		clear_scanner_cache: {
			title: () => m.servers_tg_clear_cache_title(),
			message: () => m.servers_tg_clear_cache_body(),
			label: () => m.servers_tg_clear_cache_confirm(),
			ok: () => m.servers_tg_clear_cache_success(),
			fail: () => m.servers_tg_clear_cache_error(),
		},
	};

	async function runSecurity(): Promise<void> {
		const action = confirm;
		if (!action || acting) return;
		acting = true;
		try {
			await api.tgWebProxyAction(action);
			notifications.success(SECURITY[action].ok());
			confirm = null;
			// Кэш сканеров не трогает ссылки и секреты: раскрытое остаётся годным.
			onsaved(action === 'clear_scanner_cache');
		} catch (e) {
			notifyActionFailure(SECURITY[action].fail(), tgError(e));
		} finally {
			acting = false;
		}
	}

	function formatDate(iso?: string): string {
		if (!iso) return '';
		const d = new Date(iso);
		if (Number.isNaN(d.getTime())) return iso;
		return d.toLocaleString(formatLocale(), { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' });
	}
</script>

<EditorShell
	bind:this={shell}
	title={m.servers_tg_settings_title()}
	description={m.servers_tg_settings_desc()}
	{dirty}
	locked={busy || acting || confirm !== null}
	{onclose}
	aside={right}
>
	{#if loadError}
		<LoadError title={m.servers_tg_load_error()} error={loadError} onretry={load} />
	{:else if !draft}
		<div role="status" aria-label={m.servers_tg_loading()}>
			{#each [70, 55, 60] as w (w)}
				<div class="skeleton" style="height: 2.25rem; width: {w}%; margin-bottom: 14px;"></div>
			{/each}
		</div>
	{:else}
		<h3 class="editor-group-title">{m.servers_tg_group_connection()}</h3>
		<Input
			label={m.servers_tg_direct_host_label()}
			help={m.servers_tg_direct_host_hint()}
			placeholder="router.example.com"
			spellcheck={false}
			disabled={busy}
			fullWidth
			bind:value={draft.host}
		/>
		{#if keenDomain || whiteIp}
			<div class="kv-links tg-fill">
				{#if keenDomain}
					<button type="button" class="kv-link" disabled={busy} onclick={() => draft && (draft.host = keenDomain)}>
						{m.servers_ext_wiz_s3_tg_3rd_domain_pill({ domain: keenDomain })}{keenDirect ? '' : ` ${m.servers_ext_wiz_s3_tg_cloud_suffix()}`}
					</button>
				{/if}
				{#if whiteIp}
					<button type="button" class="kv-link" disabled={busy} onclick={() => draft && (draft.host = whiteIp)}>
						{m.servers_ext_wiz_s3_tg_white_ip_pill({ ip: whiteIp })}
					</button>
				{/if}
			</div>
		{/if}
		{#if cloudHost}
			<p class="field-callout-warn">{m.servers_tg_direct_host_cloud_warn({ domain: draft.host.trim() })}</p>
		{/if}
		<div class="tg-grid">
			<Input
				label={m.servers_tg_direct_port_label()}
				type="number"
				min="1024"
				max="65535"
				placeholder="8443"
				error={uiText(portError) || undefined}
				disabled={busy}
				fullWidth
				bind:value={draft.port}
			/>
			<Input
				label={m.servers_tg_tls_domain_label()}
				help={m.servers_tg_tls_domain_help()}
				placeholder="www.google.com"
				spellcheck={false}
				error={uiText(tlsError) || undefined}
				disabled={busy}
				fullWidth
				bind:value={draft.tls}
			/>
		</div>
		{#if wanState === 'bad_port'}
			<p class="field-callout-warn" role="alert">
				{m.servers_ext_wiz_s3_direct_port_invalid()}
				{m.servers_tg_direct_wan_bad_port()}
			</p>
		{:else if wanState === 'opens'}
			<p class="kv-muted">{m.servers_tg_direct_wan_opens({ port: portShown })}</p>
		{:else if wanState === 'no_host'}
			<p class="kv-muted">{m.servers_tg_direct_wan_no_host({ port: portShown })}</p>
		{/if}

		{#if config}
			<TgEndpointsFields bind:endpoints={draft.endpoints} {config} disabled={busy} />
		{/if}

		<h3 class="editor-group-title">{m.servers_tg_group_upstreams()}</h3>
		<TelegramUpstreamsEditor bind:upstreams={draft.upstreams} {egressOptions} disabled={busy} />
		{#if upstreamError}
			<p class="field-callout-warn">{uiText(upstreamError)}</p>
		{/if}

		<div class="kv-links">
			<!-- Уход из окна — с тем же вопросом о правках, что и «Отмена». -->
			{#if onopenwizard}
				<button type="button" class="kv-link" disabled={busy} onclick={() => shell?.requestClose(onopenwizard)}>
					{m.servers_tg_settings_open_wizard()}
				</button>
			{/if}
			<button
				type="button"
				class="kv-link"
				disabled={busy}
				onclick={() => shell?.requestClose(() => goto('/servers/external?focus=dispatcher'))}
			>
				{m.servers_tg_settings_dispatcher()}
			</button>
		</div>

		{#if saveError}
			<p class="field-callout-warn" role="alert">{uiText(saveError)}</p>
		{/if}
	{/if}

	{#snippet actions(cancel)}
		<Button variant="primary" onclick={save} loading={busy}>{m.common_save()}</Button>
		<Button variant="ghost" disabled={busy} onclick={cancel}>{m.common_cancel()}</Button>
	{/snippet}
</EditorShell>

{#snippet right()}
	<h3 class="editor-group-title">{m.servers_tg_group_security()}</h3>
	<div>
		<div class="kv-row">
			<span class="kv-label">{m.servers_tg_label_secret()}</span>
			<span class="kv-value kv-mono">{status.secret_masked || '••••••••'}</span>
		</div>
	</div>
	{#if status.legacy_active}
		<p class="field-callout-warn">
			<b>{m.servers_tg_grace_title()}.</b>
			{m.servers_tg_grace_desc_before()} {formatDate(status.legacy_expires_at)}.
		</p>
	{/if}
	<div class="kv-links">
		<button type="button" class="kv-link" disabled={acting || busy} onclick={() => (confirm = 'rotate_secret')}>
			{m.servers_tg_rotate_btn()}
		</button>
		{#if status.legacy_active}
			<button type="button" class="kv-link kv-link-danger" disabled={acting || busy} onclick={() => (confirm = 'revoke_legacy')}>
				{m.servers_tg_revoke_now()}
			</button>
		{/if}
		<button type="button" class="kv-link" disabled={acting || busy} onclick={() => (confirm = 'clear_scanner_cache')}>
			{m.servers_tg_clear_cache_btn()}
		</button>
	</div>

	<TgDiagnostics {status} {config} {egressOptions} />
{/snippet}

{#if confirm}
	{@const c = SECURITY[confirm]}
	<ConfirmModal
		open
		title={c.title()}
		message={c.message()}
		secondary={c.secondary?.()}
		confirmLabel={c.label()}
		variant={confirm === 'revoke_legacy' ? 'danger' : 'primary'}
		busy={acting}
		onConfirm={runSecurity}
		onClose={() => !acting && (confirm = null)}
	/>
{/if}

<style>
	.tg-grid {
		display: grid;
		grid-template-columns: minmax(0, 1fr) minmax(0, 2fr);
		gap: 12px;
	}
	.tg-fill {
		margin-top: -8px;
	}
	@media (max-width: 760px) {
		.tg-grid {
			grid-template-columns: minmax(0, 1fr);
		}
	}
</style>
