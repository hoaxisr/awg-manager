<script lang="ts">
	// Раздел «KeenDNS»: доменное имя и режим — из разведки мастера (её делает
	// страница, один раз за открытие), и «Облако Keenetic через туннель»:
	// переключатель, туннель и состояние. Облако раздел читает сам и
	// перечитывает по подсказке keendnsCloud.
	import { onMount } from 'svelte';
	import { m } from '$lib/i18n';
	import { api, type KeenDnsCloudData } from '$lib/api/client';
	import { LoadError } from '$lib/components/layout';
	import { Badge, Dropdown, FieldHint, Toggle } from '$lib/components/ui';
	import { onResourceInvalidated } from '$lib/stores/storeRegistry';
	import { notifications } from '$lib/stores/notifications';
	import { notifyActionFailure } from '$lib/utils/failure';
	import { formatTime } from '$lib/utils/format';
	import type { KeenDNSDiscovery } from '$lib/types/serverWizard';

	interface Props {
		/** Разведка KeenDNS; null — ещё не пришла или не удалась (тогда error). */
		discovery: KeenDNSDiscovery | null;
		/** Причина неудачной разведки; пусто — ошибки нет. */
		error: unknown;
		/** Повторить разведку. */
		onretry: () => unknown;
	}

	let { discovery, error, onretry }: Props = $props();

	const configured = $derived(
		Boolean(discovery?.domain) && discovery?.state !== 'unconfigured' && discovery?.state !== 'unsupported',
	);
	const modeText = $derived(
		discovery?.mode === 'direct'
			? m.servers_ext_keendns_mode_direct()
			: discovery?.mode === 'cloud'
				? m.servers_ext_keendns_mode_cloud()
				: m.servers_ext_keendns_mode_unknown(),
	);

	// Облако через туннель — поведение прежней вкладки «Инструментов».
	let cloud = $state<KeenDnsCloudData | null>(null);
	let cloudError = $state.raw<unknown>(null);
	let saving = $state(false);
	let iface = $state('');

	async function load(): Promise<void> {
		try {
			cloud = await api.keenDnsCloud();
			iface = cloud.interface || iface;
			cloudError = null;
		} catch (e) {
			cloudError = e;
		}
	}

	async function save(enabled: boolean, next: string): Promise<void> {
		if (enabled && !next) {
			notifications.warning(m.keendns_cloud_pick_first());
			return;
		}
		saving = true;
		try {
			cloud = await api.keenDnsCloudSave(enabled, next);
			iface = cloud.interface || next;
			if (enabled) notifications.info(m.keendns_cloud_reconnect_hint());
		} catch (e) {
			notifyActionFailure(m.keendns_cloud_save_failed(), e);
			await load();
		} finally {
			saving = false;
		}
	}

	const options = $derived.by(() => {
		const list = (cloud?.candidates ?? []).map((c) => ({
			value: c.iface,
			label: c.label,
			description: c.up ? c.iface : `${c.iface} · ${m.keendns_cloud_iface_down()}`,
		}));
		// Выход sing-box/AWGM Route пропадает из списка, пока движок стоит.
		if (iface && !list.some((o) => o.value === iface)) {
			list.push({ value: iface, label: iface, description: m.keendns_cloud_iface_down() });
		}
		return list;
	});

	const cloudState = $derived.by<{ state: 'ok' | 'warn' | 'off'; text: string }>(() => {
		const s = cloud?.status;
		if (!cloud?.enabled || !s?.enabled) return { state: 'off', text: m.keendns_cloud_state_off() };
		return s.active
			? { state: 'ok', text: m.keendns_cloud_state_active() }
			: { state: 'warn', text: m.keendns_cloud_state_fallback() };
	});

	onMount(() => {
		void load();
		return onResourceInvalidated('keendnsCloud', () => void load());
	});
</script>

<section class="kv-section">
	<h2 class="kv-title">KeenDNS</h2>
	<p class="kv-desc">{m.servers_ext_keendns_desc()}</p>

	{#if discovery}
		<div class="kv-row">
			<span class="kv-label">{m.servers_ext_keendns_domain()}</span>
			<span class="kv-value">
				{#if configured}
					<b class="kv-mono">{discovery.domain}</b>
					{#if discovery.cert_ok}
						<Badge state="ok">{m.servers_ext_keendns_cert_ok()}</Badge>
					{:else if discovery.state === 'cert_pending'}
						<Badge state="warn">{m.servers_ext_keendns_cert_pending()}</Badge>
					{/if}
				{:else}
					{m.servers_ext_keendns_unconfigured()}
				{/if}
			</span>
		</div>
		{#if configured}
			<div class="kv-row">
				<span class="kv-label">{m.servers_ext_keendns_mode()}</span>
				<span class="kv-value">{modeText}</span>
			</div>
		{/if}
		{#if discovery.error_detail}
			<div class="kv-row">
				<span class="kv-label">{m.common_error()}</span>
				<span class="kv-value kd-error">{discovery.error_detail}</span>
			</div>
		{/if}
	{:else if error}
		<LoadError title={m.servers_ext_keendns_load_error()} {error} {onretry} />
	{:else}
		<div role="status" aria-label={m.servers_ext_keendns_domain()}>
			{#each [45, 30] as w (w)}
				<div class="skeleton" style="height: 0.875rem; width: {w}%; margin: 10px 0;"></div>
			{/each}
		</div>
	{/if}

	<div class="kv-row">
		<span class="kv-label">
			{m.keendns_cloud_title()}
			<FieldHint text={m.keendns_cloud_hint()} ariaLabel={m.ui_field_help_aria({ label: m.keendns_cloud_title() })} />
		</span>
		<span class="kv-value kd-cloud">
			<Toggle
				size="sm"
				spinner="overlay"
				checked={cloud?.enabled ?? false}
				loading={saving}
				disabled={!cloud}
				controlled
				ariaLabel={m.keendns_cloud_title()}
				onchange={(on) => void save(on, iface)}
			/>
			{#if cloud}<Badge state={cloudState.state}>{cloudState.text}</Badge>{/if}
		</span>
	</div>
	{#if cloudError && !cloud}
		<LoadError title={m.servers_ext_keendns_cloud_load_error()} error={cloudError} onretry={load} />
	{:else}
		<div class="kv-row">
			<span class="kv-label">{m.keendns_cloud_iface_label()}</span>
			<span class="kv-value kd-iface">
				<Dropdown
					placeholder={m.keendns_cloud_iface_placeholder()}
					value={iface}
					{options}
					disabled={saving || !cloud}
					fullWidth
					onchange={(v) => {
						if (cloud?.enabled) void save(true, v);
						else iface = v;
					}}
				/>
			</span>
		</div>
		{#if cloud?.status.enabled}
			<div class="kv-row">
				<span class="kv-label">{m.keendns_cloud_addresses()}</span>
				<span class="kv-value">{cloud.status.addresses}</span>
			</div>
			{#if cloud.status.updatedAt}
				<div class="kv-row">
					<span class="kv-label">{m.keendns_cloud_updated()}</span>
					<span class="kv-value">{formatTime(new Date(cloud.status.updatedAt * 1000).toISOString())}</span>
				</div>
			{/if}
		{/if}
		{#if cloud?.status.error}
			<div class="kv-row">
				<span class="kv-label">{m.keendns_cloud_error()}</span>
				<span class="kv-value kd-error">{cloud.status.error}</span>
			</div>
		{/if}
		{#if cloud}<p class="kv-desc">{m.keendns_cloud_fallback_note()}</p>{/if}
	{/if}
</section>

<style>
	.kd-error {
		color: var(--color-error);
		overflow-wrap: anywhere;
	}
	.kd-cloud {
		flex-wrap: nowrap;
	}
	.kd-iface {
		max-width: 360px;
	}
</style>
