<!-- Вкладка «Основное» карточки туннеля. -->
<script lang="ts">
	import { Network, Server, Tag } from 'lucide-svelte';
	import { SettingsSectionLabel } from '$lib/components/settings';
	import { Toggle } from '$lib/components/ui';
	import type { Tunnel } from '$lib/api/tunnels';
	import { keepaliveHint } from '$lib/utils/keepalive';
	import type { TunnelForm, TunnelFormErrors } from './model';
	import { m } from '$lib/i18n';

	interface Props {
		tunnel: Tunnel;
		form: TunnelForm;
		errors: TunnelFormErrors;
		onsubmit: () => void;
	}

	let { tunnel, form = $bindable(), errors, onsubmit }: Props = $props();

	const keepaliveApplied = $derived(keepaliveHint(tunnel.backend, form.persistentKeepalive));
</script>

{#snippet error(field: string)}
	{#if errors[field]}<p class="field-hint is-error">{errors[field]}</p>{/if}
{/snippet}

<form class="tab-form" onsubmit={(e) => { e.preventDefault(); onsubmit(); }}>
	<section class="card tunnel-section">
		<SettingsSectionLabel label={m.tunnel_detail_section_name()} icon={Tag} tone="slate" header />
		<div class="flex flex-col gap-1.5">
			<label class="field-label" for="name">{m.tunnel_edit_name_label()}</label>
			<input type="text" id="name" class="field-input" class:is-error={!!errors.name} bind:value={form.name} />
			{@render error('name')}
		</div>
	</section>

	<section class="card tunnel-section">
		<SettingsSectionLabel label={m.tunnel_detail_section_interface()} icon={Network} tone="teal" header />
		<div class="flex flex-col gap-1.5 row">
			<label class="field-label" for="private-key">{m.tunnel_card_private_key()}</label>
			<input type="password" id="private-key" autocomplete="new-password" class="field-input" class:is-error={!!errors.privateKey} bind:value={form.privateKey} />
			{@render error('privateKey')}
			<p class="field-hint">{m.tunnel_card_private_key_hint()}</p>
		</div>
		{#if tunnel.publicKey}
			<div class="flex flex-col gap-1.5 row">
				<span class="field-label">{m.tunnel_card_our_key()}</span>
				<code class="pubkey-value">{tunnel.publicKey}</code>
			</div>
		{/if}
		<div class="inline-fields">
			<div class="flex flex-col gap-1.5 grow">
				<label class="field-label" for="address-v4">{m.tunnel_detail_ipv4_address()}</label>
				<input type="text" id="address-v4" class="field-input" class:is-error={!!errors.ipv4} bind:value={form.ipv4} placeholder="10.0.0.2/32" />
				{@render error('ipv4')}
			</div>
			<div class="flex flex-col gap-1.5 narrow">
				<label class="field-label" for="mtu">MTU</label>
				<input type="number" id="mtu" class="field-input" class:is-error={!!errors.mtu} bind:value={form.mtu} />
				{@render error('mtu')}
			</div>
		</div>
		<div class="flex flex-col gap-1.5 gap-top">
			<label class="field-label" for="address-v6">{m.tunnel_detail_ipv6_address()}</label>
			<input type="text" id="address-v6" class="field-input" class:is-error={!!errors.ipv6} bind:value={form.ipv6} placeholder={m.tunnel_detail_ipv6_placeholder()} />
			{@render error('ipv6')}
		</div>
		<div class="flex flex-col gap-1.5 gap-top">
			<label class="field-label" for="dns">DNS</label>
			<input type="text" id="dns" class="field-input" class:is-error={!!errors.dns} bind:value={form.dns} placeholder="1.1.1.1, 8.8.8.8" />
			{@render error('dns')}
		</div>
	</section>

	<section class="card tunnel-section">
		<SettingsSectionLabel label={m.tunnel_detail_section_peer()} icon={Server} tone="indigo" header />
		<div class="flex flex-col gap-1.5 row">
			<span class="field-label">{m.tunnel_detail_public_key()}</span>
			<code class="pubkey-value">{tunnel.peer.publicKey}</code>
		</div>
		<div class="flex flex-col gap-1.5 row">
			<label class="field-label" for="endpoint">Endpoint</label>
			<input type="text" id="endpoint" class="field-input" class:is-error={!!errors.endpoint} placeholder={m.tunnel_detail_endpoint_placeholder()} bind:value={form.endpoint} />
			{@render error('endpoint')}
		</div>
		<div class="inline-fields">
			<div class="flex flex-col gap-1.5 grow">
				<label class="field-label" for="allowedIPs">AllowedIPs</label>
				<input type="text" id="allowedIPs" class="field-input" class:is-error={!!errors.allowedIPs} bind:value={form.allowedIPs} />
				{@render error('allowedIPs')}
			</div>
			<div class="flex flex-col gap-1.5 narrow">
				<label class="field-label" for="persistentKeepalive">Keepalive</label>
				<input type="text" id="persistentKeepalive" class="field-input" class:is-error={!!errors.persistentKeepalive} bind:value={form.persistentKeepalive} />
				{@render error('persistentKeepalive')}
			</div>
		</div>
		{#if keepaliveApplied !== null}
			<p class="field-hint">{m.tunnel_detail_keepalive_applied({ seconds: keepaliveApplied })}</p>
		{:else if form.persistentKeepalive.trim() === ''}
			<p class="field-hint">{m.tunnel_card_keepalive_off()}</p>
		{/if}
		<div class="flex flex-col gap-1.5 gap-top">
			<label class="field-label" for="psk">{m.tunnel_card_psk()}</label>
			<input type="password" id="psk" autocomplete="new-password" class="field-input" class:is-error={!!errors.presharedKey} bind:value={form.presharedKey} disabled={form.pskRemove} />
			{@render error('presharedKey')}
			<p class="field-hint">{m.tunnel_card_psk_hint()}</p>
			<Toggle
				checked={form.pskRemove}
				onchange={(on) => {
					form.pskRemove = on;
					if (on) form.presharedKey = '';
				}}
				label={m.tunnel_card_psk_remove()}
				spinner="none"
			/>
		</div>
	</section>
</form>

<style>
	/* Inline fields row (e.g. Address + MTU, AllowedIPs + Keepalive) */
	.inline-fields {
		display: flex;
		gap: 12px;
		align-items: flex-start;
	}

	.grow {
		flex: 1;
		min-width: 0;
	}

	.narrow {
		width: 120px;
	}

	.tunnel-section {
		background: var(--color-settings-surface-bg);
	}

	.row {
		margin-bottom: 12px;
	}

	.gap-top {
		margin-top: 12px;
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
			width: 100%;
		}
	}
</style>
