<!-- Вкладка «Основное» карточки туннеля. -->
<script lang="ts">
	import { Network, Server, Tag } from 'lucide-svelte';
	import { SettingsSectionLabel } from '$lib/components/settings';
	import type { EditTunnel } from '$lib/schemas/tunnel';
	import type { AWGTunnel } from '$lib/types';
	import { keepaliveHint, keepaliveIsZeroed } from '$lib/utils/keepalive';
	import type { TunnelFormErrors } from '$lib/utils/tunnelForm';
	import { m } from '$lib/i18n';

	interface Props {
		tunnel: AWGTunnel;
		form: EditTunnel;
		/** Адрес в форме — два поля, хранится одной строкой. */
		ipv4Address: string;
		ipv6Address: string;
		errors: TunnelFormErrors;
		/** Сервер обфускатора; есть — endpoint показываем, но не правим. */
		obfTarget?: string;
		onsubmit: () => void;
	}

	let {
		tunnel,
		form = $bindable(),
		ipv4Address = $bindable(),
		ipv6Address = $bindable(),
		errors,
		obfTarget,
		onsubmit,
	}: Props = $props();

	// Address editable: NativeWG always (NDMS SyncAddressMTU); kernel — only before OpkgTun/process exist
	const addressDisabled = $derived.by(() => {
		if (tunnel.backend === 'nativewg' || tunnel.state === 'not_created') return false;
		const info = tunnel.stateInfo;
		return !(info && !info.opkgTunExists && !info.processRunning);
	});

	const keepaliveApplied = $derived(keepaliveHint(tunnel.backend, form.persistentKeepalive));
</script>

<form class="tab-form" onsubmit={(e) => { e.preventDefault(); onsubmit(); }}>
	<section class="card tunnel-section">
		<SettingsSectionLabel label={m.tunnel_detail_section_name()} icon={Tag} tone="slate" header />
		<div class="flex flex-col gap-1.5">
			<label class="field-label" for="name">{m.tunnel_edit_name_label()}</label>
			<input
				type="text"
				id="name"
				class="field-input"
				class:is-error={!!errors.name}
				bind:value={form.name}
			/>
			{#if errors.name}<p class="field-hint is-error">{errors.name}</p>{/if}
		</div>
	</section>

	<section class="card tunnel-section">
		<SettingsSectionLabel label={m.tunnel_detail_section_interface()} icon={Network} tone="teal" header />
		<div class="inline-fields">
			<div class="flex flex-col gap-1.5" style="flex:1">
				<label class="field-label" for="address-v4">{m.tunnel_detail_ipv4_address()}</label>
				<input type="text" id="address-v4" class="field-input" class:is-error={!!errors.address} bind:value={ipv4Address} disabled={addressDisabled} placeholder="10.0.0.2/32" />
			</div>
			<div class="flex flex-col gap-1.5" style="width:120px">
				<label class="field-label" for="mtu">MTU</label>
				<input type="number" id="mtu" class="field-input" class:is-error={!!errors.mtu} bind:value={form.mtu} />
				{#if errors.mtu}<p class="field-hint is-error">{errors.mtu}</p>{/if}
			</div>
		</div>
		<div class="flex flex-col gap-1.5" style="margin-top:12px">
			<label class="field-label" for="address-v6">{m.tunnel_detail_ipv6_address()}</label>
			<input type="text" id="address-v6" class="field-input" bind:value={ipv6Address} disabled={addressDisabled} placeholder={m.tunnel_detail_ipv6_placeholder()} />
		</div>
		{#if addressDisabled && tunnel.backend !== 'nativewg'}
			<p class="field-hint">{m.tunnel_detail_address_locked_kernel()}</p>
		{/if}
		{#if errors.address}<p class="field-hint is-error">{errors.address}</p>{/if}
		<div class="flex flex-col gap-1.5" style="margin-top:12px">
			<label class="field-label" for="dns">DNS</label>
			<input type="text" id="dns" class="field-input" class:is-error={!!errors.dns} bind:value={form.dns} placeholder="1.1.1.1, 8.8.8.8" />
			{#if errors.dns}<p class="field-hint is-error">{errors.dns}</p>{/if}
			<p class="field-hint">{m.tunnel_detail_dns_hint()}</p>
		</div>
	</section>

	<section class="card tunnel-section">
		<SettingsSectionLabel label={m.tunnel_detail_section_peer()} icon={Server} tone="indigo" header />
		<div class="flex flex-col gap-1.5 pubkey-row">
			<span class="field-label">{m.tunnel_detail_public_key()}</span>
			<code class="pubkey-value">{tunnel.peer.publicKey}</code>
		</div>
		<div class="flex flex-col gap-1.5" style="margin-bottom:12px">
			<label class="field-label" for="endpoint">Endpoint</label>
			{#if obfTarget !== undefined}
				<input type="text" id="endpoint" class="field-input" value={obfTarget} disabled />
				<p class="field-hint">{m.tunnel_detail_endpoint_obf_hint()}</p>
			{:else}
				<input type="text" id="endpoint" class="field-input" class:is-error={!!errors.endpoint} placeholder={m.tunnel_detail_endpoint_placeholder()} bind:value={form.endpoint} />
				{#if errors.endpoint}<p class="field-hint is-error">{errors.endpoint}</p>{/if}
			{/if}
		</div>
		<div class="inline-fields">
			<div class="flex flex-col gap-1.5" style="flex:1">
				<label class="field-label" for="allowedIPs">AllowedIPs</label>
				<input type="text" id="allowedIPs" class="field-input" class:is-error={!!errors.allowedIPs} bind:value={form.allowedIPs} />
				{#if errors.allowedIPs}<p class="field-hint is-error">{errors.allowedIPs}</p>{/if}
			</div>
			<div class="flex flex-col gap-1.5" style="width:120px">
				<label class="field-label" for="persistentKeepalive">Keepalive</label>
				<input type="text" inputmode="text" id="persistentKeepalive" class="field-input" class:is-error={!!errors.persistentKeepalive} bind:value={form.persistentKeepalive} />
				{#if errors.persistentKeepalive}<p class="field-hint is-error">{errors.persistentKeepalive}</p>{/if}
			</div>
		</div>
		{#if keepaliveApplied !== null}
			<p class="field-hint">{m.tunnel_detail_keepalive_applied({ seconds: keepaliveApplied })}</p>
		{:else if keepaliveIsZeroed(form.persistentKeepalive)}
			<p class="field-hint">{m.tunnel_detail_keepalive_zero()}</p>
		{/if}
	</section>
</form>

<style>
	/* Inline fields row (e.g. Address + MTU, AllowedIPs + Keepalive) */
	.inline-fields {
		display: flex;
		gap: 12px;
		align-items: flex-start;
	}

	.tunnel-section {
		background: var(--color-settings-surface-bg);
	}

	.pubkey-row {
		margin-bottom: 16px;
	}

	.pubkey-value {
		font-family: var(--font-mono);
		font-size: 12px;
		color: var(--color-text-muted);
		word-break: break-all;
		padding: 6px 10px;
		background: var(--color-bg-tertiary);
		border-radius: var(--radius-sm);
	}

	@media (max-width: 600px) {
		.inline-fields {
			flex-direction: column;
		}

		.inline-fields > div {
			width: 100% !important;
		}
	}
</style>
